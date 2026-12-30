//! A Volume as a command names it in an Environment, read off the Servers: what runs
//! there mounts it, and the Server that writes it holds its data. No record of Volumes
//! exists apart from those two.

use clap::ArgMatches;
use ployz_client::patch::Observed;
use ployz_core::{
    ClusterBackups, DockerVolumeName, DockerVolumeStorageObservation, Hint, MachineId, Namespace,
    PartialResult, ProvisionedVolumeMaximumBytes, RawVolumeSource, RpcError, ServiceMode,
    ServiceName, VolumeInventory, VolumeName, VolumeOrigin,
};
use serde::Serialize;

use crate::connect::Client;
use crate::handlers::{Error, backup, leaf_matches, place, route};

/// The Environment `--project` and `--env` name, as its Servers run it.
pub(in crate::handlers) struct Environment {
    pub(in crate::handlers) client: Client,
    pub(in crate::handlers) live: Observed,
    pub(in crate::handlers) namespace: Namespace,
    /// The Docker Volumes each Server that answered holds.
    pub(in crate::handlers) held: PartialResult<VolumeInventory, RpcError>,
}

/// How a command reaches the Servers: a read takes any access, a change full access.
#[derive(Clone, Copy)]
pub(in crate::handlers) enum Reach {
    Read,
    Change,
}

/// One Volume of an Environment.
#[derive(Clone, Debug, Serialize)]
pub(in crate::handlers) struct Located {
    pub(in crate::handlers) name: VolumeName,
    /// Its name on the Server that holds it.
    pub(in crate::handlers) docker: DockerVolumeName,
    /// Each running Service that mounts it, as a Managed Volume or a Docker one.
    pub(in crate::handlers) mounts: Vec<Mount>,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::handlers) struct Mount {
    pub(in crate::handlers) service: ServiceName,
    /// The size limit the Service's deployed spec declares; none for a Docker Volume.
    pub(in crate::handlers) maximum_bytes: Option<ProvisionedVolumeMaximumBytes>,
    #[serde(skip)]
    pub(in crate::handlers) origin: Option<VolumeOrigin>,
    #[serde(skip)]
    pub(in crate::handlers) global: bool,
}

impl Environment {
    pub(in crate::handlers) async fn open(root: &ArgMatches, reach: Reach) -> Result<Self, Error> {
        let client = reached(root, reach).await?;
        Self::among(root, client, &[]).await
    }

    pub(in crate::handlers) async fn open_with_backups(
        root: &ArgMatches,
        verb: &str,
    ) -> Result<(Self, ClusterBackups), Error> {
        let mut client = reached(root, Reach::Change).await?;
        let listed = backup::standing(&mut client, verb).await?;
        let known: Vec<Namespace> = (listed.backed_up.iter())
            .map(|backed_up| backed_up.of.namespace.clone())
            .collect();
        Ok((Self::among(root, client, &known).await?, listed))
    }

    async fn among(
        root: &ArgMatches,
        mut client: Client,
        known: &[Namespace],
    ) -> Result<Self, Error> {
        let (live, held) = read(&mut client).await?;
        // An Environment whose last Service was removed lives on in the Volumes it left.
        let holding: Vec<Namespace> = (held.successes.iter())
            .flat_map(|success| &success.value.volumes)
            .filter_map(|volume| Namespace::of_volume(&volume.id.name))
            .collect();
        let scope = crate::scope::Scope::flags(leaf_matches(root))?.at();
        let namespace = place::resolve(&scope, live.namespaces().chain(&holding).chain(known))?;
        Ok(Self {
            client,
            live,
            namespace,
            held,
        })
    }

    /// Read what the Servers run and hold again, as a step under a Deploy lease does.
    pub(in crate::handlers) async fn reread(&mut self) -> Result<(), Error> {
        (self.live, self.held) = read(&mut self.client).await?;
        Ok(())
    }

    /// The Volume `name`, with what runs here that mounts it.
    pub(in crate::handlers) fn volume(&self, name: &VolumeName) -> Located {
        let logical =
            DockerVolumeName::parse(name.as_str()).expect("a Volume name is a Docker Volume name");
        let docker = self.namespace.volume_name(&logical);
        let mut mounts: Vec<Mount> = Vec::new();
        for (_, service, specs) in self.live.base(&self.namespace).services() {
            for volume in specs
                .iter()
                .flat_map(|spec| spec.volume_graph().mounted_volumes())
            {
                let maximum_bytes = match volume.source.kind() {
                    RawVolumeSource::Provisioned { maximum_bytes, .. } => Some(*maximum_bytes),
                    RawVolumeSource::Bind { .. }
                    | RawVolumeSource::External { .. }
                    | RawVolumeSource::Ordinary { .. }
                    | RawVolumeSource::Tmpfs { .. } => None,
                };
                if volume.source.docker_volume_name() != Some(&docker)
                    || mounts.iter().any(|mount| mount.service == *service)
                {
                    continue;
                }
                mounts.push(Mount {
                    service: service.clone(),
                    maximum_bytes,
                    origin: VolumeOrigin::expected(volume.source.birth(), &docker).ok(),
                    global: specs
                        .iter()
                        .any(|spec| matches!(spec.mode, ServiceMode::Global)),
                });
            }
        }
        Located {
            name: name.clone(),
            docker,
            mounts,
        }
    }

    /// Every Managed Volume a running Service here mounts, and every one a Server that
    /// answered holds under this Environment, by name. Docker Volumes aren't Ployz's to
    /// list.
    pub(in crate::handlers) fn volumes(&self) -> Vec<Located> {
        let prefix = format!("{}_", self.namespace);
        let mut names: std::collections::BTreeSet<VolumeName> = std::collections::BTreeSet::new();
        for (_, _, specs) in self.live.base(&self.namespace).services() {
            for volume in specs
                .iter()
                .flat_map(|spec| spec.volume_graph().mounted_provisioned_volumes())
            {
                if let Some(name) = volume
                    .source
                    .docker_volume_name()
                    .and_then(|docker| logical(&prefix, docker))
                {
                    names.insert(name);
                }
            }
        }
        for success in &self.held.successes {
            for volume in &success.value.volumes {
                if !matches!(
                    volume.storage,
                    DockerVolumeStorageObservation::Provisioned { .. }
                ) {
                    continue;
                }
                if let Some(name) = logical(&prefix, &volume.id.name) {
                    names.insert(name);
                }
            }
        }
        names.iter().map(|name| self.volume(name)).collect()
    }

    /// The Server that writes `volume`, by ID and name.
    pub(in crate::handlers) async fn writer(
        &self,
        volume: &Located,
    ) -> Result<(MachineId, String), Error> {
        let (_, home) = crate::volume::mirror::seen_on(self.client.clone(), &volume.docker).await?;
        home.ok_or_else(|| {
            Error::not_found(format!(
                "No Server holds {} in {} right now.",
                volume.name, self.namespace
            ))
            .hint(Hint::Inspect("ployz volume ls".into()))
        })
    }
}

async fn reached(root: &ArgMatches, reach: Reach) -> Result<Client, Error> {
    let leaf = leaf_matches(root);
    let context = leaf
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str);
    match reach {
        Reach::Read => route::connect(leaf, context).await,
        Reach::Change => route::connect_full(leaf, context).await,
    }
}

/// What the Servers run, and the Docker Volumes each that answered holds.
async fn read(
    client: &mut Client,
) -> Result<(Observed, PartialResult<VolumeInventory, RpcError>), Error> {
    let live = ployz_client::patch::read_live(client).await?;
    let held = client.list_volumes(&live.machines).await;
    Ok((live, held))
}

/// The Volume name `docker` carries under `prefix`, its Namespace's.
fn logical(prefix: &str, docker: &DockerVolumeName) -> Option<VolumeName> {
    VolumeName::parse(docker.as_str().strip_prefix(prefix)?).ok()
}

impl Located {
    /// The largest size a running Service's spec declares: a Deploy of that spec refuses
    /// a copy smaller than it.
    pub(in crate::handlers) fn declared(&self) -> Option<ProvisionedVolumeMaximumBytes> {
        self.mounts
            .iter()
            .filter_map(|mount| mount.maximum_bytes)
            .max()
    }

    pub(in crate::handlers) fn services(&self) -> String {
        let names: Vec<&str> = self
            .mounts
            .iter()
            .map(|mount| mount.service.as_str())
            .collect();
        names.join(", ")
    }
}

/// The Volume `volume` names, parsed as a command takes it.
pub(in crate::handlers) fn named(matches: &ArgMatches, id: &str) -> Result<VolumeName, Error> {
    parsed(&crate::handlers::required(matches, id)?)
}

pub(in crate::handlers) fn parsed(typed: &str) -> Result<VolumeName, Error> {
    VolumeName::parse(typed).map_err(|_| {
        Error::usage(format!(
            "{typed} isn't a Volume name. Use lowercase letters, digits and '-', as `ployz volume ls` shows them."
        ))
    })
}
