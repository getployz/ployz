//! `volume rm`: delete every copy of a Managed Volume no running Service mounts and no
//! Mirror copies, under the Environment's Deploy lease on each Server, so a Deploy can't
//! mount it between the check and the delete.

use std::collections::BTreeSet;
use std::time::Duration;

use clap::ArgMatches;
use ployz_client::deploy::VolumeSnapshot;
use ployz_client::deploy::lease::{LeaseAsk, Leases};
use ployz_core::{
    DeploymentLogId, DockerVolumeStorageObservation, Hint, MachineId, MirrorAsk, ObservedVolume,
    RpcErrorCode, VolumeCopy,
};
use serde_json::json;

use super::located::{Environment, Located, Reach, named};
use crate::cli::Rerun;
use crate::handlers::{Error, leaf_matches, runtime};
use crate::ui::{Answer, Done, Gaps};

const LEASE_TTL: Duration = Duration::from_secs(60);
const LEASE_PATIENCE: Duration = Duration::from_secs(90);

/// One copy `volume rm` deletes, by the copy a Server listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Copy {
    pub(super) observed: ObservedVolume,
    pub(super) server: String,
}

/// The copies a listing shows of one Volume, and the Servers whose listing of it is
/// incomplete, where a copy may stay.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Copies {
    pub(super) delete: Vec<Copy>,
    pub(super) unread: Vec<MachineId>,
}

/// The copies of `volume` that `snapshot` lists. A copy in Docker storage is refused:
/// Docker deletes its data for good, and Ployz puts only Managed copies in the Trash.
pub(super) fn copies(
    volume: &Located,
    snapshot: &VolumeSnapshot,
    server: impl Fn(MachineId) -> String,
) -> Result<Copies, Error> {
    let name = &volume.name;
    let named: Vec<_> = (snapshot.observations().iter())
        .filter(|copy| copy.id.name == volume.docker)
        .collect();
    if let Some(docker) = named.iter().find(|copy| {
        !matches!(
            copy.storage,
            DockerVolumeStorageObservation::Provisioned { .. }
        )
    }) {
        return Err(Error::conflict(format!(
            "{name} on {} is a Docker volume, not a Managed one, so deleting it would lose its data for good. Ployz deletes only Managed volumes. Nothing changed.",
            server(docker.id.machine_id)
        )));
    }
    let delete = (named.iter())
        .map(|copy| Copy {
            observed: snapshot.observed(copy.id.clone()),
            server: server(copy.id.machine_id),
        })
        .collect();
    let unread: BTreeSet<MachineId> = (snapshot.machine_failures().iter())
        .map(|failure| failure.machine_id)
        .chain(snapshot.omissions().iter().copied())
        .chain(
            (snapshot.named_failures().iter())
                .filter(|failure| failure.id.name == volume.docker)
                .map(|failure| failure.id.machine_id),
        )
        .collect();
    Ok(Copies {
        delete,
        unread: unread.into_iter().collect(),
    })
}

/// Why `volume rm` keeps the Volume before it asks: a running Service still mounts it, or
/// a Mirror still copies it.
pub(super) fn refusal(volume: &Located, mirrors: &[String]) -> Result<(), Error> {
    let name = &volume.name;
    if let Some(first) = volume.mounts.first() {
        return Err(Error::conflict(format!(
            "{} still mounts {name}. Remove it and deploy first. Nothing changed.",
            volume.services()
        ))
        .hint(Hint::Next(format!("ployz service rm {}", first.service))));
    }
    if let [server, ..] = mirrors {
        return Err(Error::conflict(format!(
            "{name} has a Mirror on {}. Remove it first. Nothing changed.",
            mirrors.join(", ")
        ))
        .hint(Hint::Next(format!(
            "ployz volume mirror rm {name}-{server}"
        ))));
    }
    Ok(())
}

impl Environment {
    fn server(&self, id: MachineId) -> String {
        (self.live.machines.iter())
            .find(|machine| machine.machine.id == id)
            .map_or_else(
                || id.to_string(),
                |machine| machine.machine.name.to_string(),
            )
    }

    /// The Servers that hold a Mirror of `volume`: the writer's own list, else every
    /// Server's copy. A Server whose copy is unknown may hold one, so it refuses.
    async fn mirrors(&self, volume: &Located) -> Result<Vec<String>, Error> {
        let (servers, writer) =
            crate::volume::mirror::seen_on(self.client.clone(), &volume.docker).await?;
        let name = &volume.name;
        if let Some((writer, server)) = writer {
            let listed = servers
                .ask(&writer, &volume.docker, MirrorAsk::List)
                .await
                .map_err(|error| {
                    error.context(format!(
                        "{server} didn't list {name}'s Mirrors, so it can't be deleted yet. Nothing changed."
                    ))
                })?;
            return Ok((crate::volume::mirror::mirrors(listed).iter())
                .map(|mirror| self.server(mirror.to))
                .collect());
        }
        if let Some(unknown) = servers.seen.iter().find(|seen| seen.copy.is_err()) {
            return Err(Error::coded(
                RpcErrorCode::Unavailable,
                format!(
                    "{} didn't say whether it holds a Mirror of {name}, so it can't be deleted yet. Nothing changed.",
                    unknown.name
                ),
            ));
        }
        Ok((servers.seen.iter())
            .filter(|seen| matches!(seen.copy, Ok(Some(VolumeCopy::Slot { .. }))))
            .map(|seen| seen.name.clone())
            .collect())
    }

    /// Check `volume` and pick its copies, from what the Servers say now.
    async fn checked(&self, volume: &Located) -> Result<Copies, Error> {
        refusal(volume, &self.mirrors(volume).await?)?;
        let snapshot = VolumeSnapshot::from_partial(self.held.clone())?;
        copies(volume, &snapshot, |id| self.server(id))
    }
}

/// Where `volume rm` deleted the Volume, and the Servers that may still hold a copy.
struct Removed {
    deleted: Vec<String>,
    /// Whether any Server keeps the data until a person deletes it.
    waits: bool,
    unread: Vec<MachineId>,
}

pub(in crate::handlers) fn remove(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let matches = leaf_matches(root);
    let name = named(matches, "volume")?;
    let (removed, machines) = runtime()?.block_on(async {
        let mut environment = Environment::open(root, Reach::Change).await?;
        let asked = environment.checked(&environment.volume(&name)).await?;
        if asked.delete.is_empty() {
            return Err(Error::not_found(format!(
                "No Server holds {name} in {}.",
                environment.namespace
            ))
            .hint(Hint::Inspect("ployz volume ls".into())));
        }
        let on = servers(&asked.delete);
        if !matches.get_flag("yes") {
            crate::ui::confirm(
                &format!("Delete {name} on {on}? Its data goes to the Trash."),
                |why| {
                    Error::coded(
                        RpcErrorCode::ConfirmationRequired,
                        format!("Deleting a Volume needs your yes, and {why}. Nothing changed."),
                    )
                    .hint(Rerun::again(root).switch("yes"))
                },
                "Nothing changed.",
            )?;
        }
        let machines: BTreeSet<MachineId> = (environment.live.machines.iter())
            .map(|machine| machine.machine.id)
            .collect();
        let ask = LeaseAsk {
            environment: environment.namespace.clone(),
            holder_run: DeploymentLogId::parse(uuid::Uuid::new_v4().simple().to_string())
                .expect("a UUID is a run ID"),
            ttl: LEASE_TTL,
            patience: LEASE_PATIENCE,
        };
        let mut leases = Leases::acquire(&environment.client, &ask, &machines)
            .await
            .map_err(|error| {
                Error::caused(
                    RpcErrorCode::Unavailable,
                    "Another Deploy still holds this Environment on a Server. Nothing changed.",
                    error,
                )
            })?;
        let removed = delete_leased(&mut environment, &name, &asked, &mut leases).await;
        leases.release(&environment.client).await;
        Ok::<_, Error>((removed?, environment.live.machines))
    })?;
    let Removed {
        deleted,
        waits,
        unread,
    } = removed;
    // A Server that may still hold a copy makes the answer partial, as any fan-out's is.
    let gaps = Gaps::from_parts(Vec::new(), unread).observed(&machines);
    let on = deleted.join(", ");
    Ok(out.fanout(
        "removed",
        &json!({ "volume": name, "servers": deleted, "waits": waits }),
        &gaps,
        || {
            let until = if waits {
                "until you delete it"
            } else {
                "for 7 days"
            };
            crate::ui::stream(format_args!(
                "Deleted {name} on {on}. Its data stays in the Trash {until}."
            ));
        },
    )?)
}

/// Under the leases, read again, refuse unless the copies are those the person confirmed,
/// and delete each on its own Server's lease.
async fn delete_leased(
    environment: &mut Environment,
    name: &ployz_core::VolumeName,
    asked: &Copies,
    leases: &mut Leases,
) -> Result<Removed, Error> {
    environment.reread().await?;
    let now = environment.checked(&environment.volume(name)).await?;
    if now.delete.is_empty() {
        return Err(Error::not_found(format!(
            "No Server holds {name} any more. Nothing changed."
        )));
    }
    if now.delete != asked.delete {
        return Err(Error::conflict(format!(
            "{name} changed since you confirmed: it's now on {}. Run this again. Nothing changed.",
            servers(&now.delete)
        )));
    }
    let mut deleted = Vec::new();
    let mut waits = false;
    let mut unread = now.unread.clone();
    for copy in &now.delete {
        // Each delete can wait on its Server; renewing first keeps every lease live.
        leases.renew(&environment.client).await;
        // A Server this run holds no lease on, or lost it to another run, isn't fenced.
        let Some(lease) = leases.lease(&copy.observed.id.machine_id) else {
            unread.push(copy.observed.id.machine_id);
            continue;
        };
        let removed = environment
            .client
            .remove_volume_on(&copy.observed, false, Some(lease))
            .await
            .map_err(|error| {
                let done = if deleted.is_empty() {
                    "Nothing was deleted".to_owned()
                } else {
                    format!("Deleted it on {}", deleted.join(", "))
                };
                Error::from(error)
                    .context(format!("{} refused to delete {name}. {done}.", copy.server))
            })?;
        waits |= removed.waits;
        deleted.push(copy.server.clone());
    }
    if deleted.is_empty() {
        return Err(Error::coded(
            RpcErrorCode::Unavailable,
            format!(
                "No Server holding {name} answered, so nothing was deleted. Run this again once {} is back.",
                (unread.iter())
                    .map(|id| environment.server(*id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    Ok(Removed {
        deleted,
        waits,
        unread,
    })
}

fn servers(copies: &[Copy]) -> String {
    let names: Vec<&str> = copies.iter().map(|copy| copy.server.as_str()).collect();
    names.join(", ")
}

#[cfg(test)]
#[path = "removal_tests.rs"]
mod tests;
