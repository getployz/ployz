//! The serving input ployzd hands `ployzd dns`: `{run_dir}/dns.json`, and the
//! helper's own copy of the last one it admitted: `{run_dir}/dns/served.json`.
//!
//! The daemon replaces the input atomically and never edits it in place; only the
//! helper writes its copy, and it does so before serving or reporting a generation.
//! The helper reads only these files and its own command line, never Docker,
//! Waypost or the data directory, so it keeps answering from the last publication
//! while the daemon is stopped, and a stale input cannot take it back to answers a
//! newer generation withdrew.

use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Read as _},
    net::{Ipv4Addr, SocketAddrV4},
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
};

use ployz_core::{
    ClusterName, ContainerObservation, MachineId, MachineSubnet, Namespace, ProxyRoutes,
    QualifiedService, ServiceId, authority::Member,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{PORT, forward::FileStamp};
use crate::{
    filesystem::atomic_write,
    machine::{LocalMachineBody, LocalMachineRecord},
};

const FILE_NAME: &str = "dns.json";
/// The only directory the helper's unit lets it write.
const KEPT_DIR: &str = "dns";
const KEPT_NAME: &str = "served.json";
/// A larger file is refused unread.
const MAX_BYTES: u64 = 64 << 20;

/// The installation one helper serves: the unit names it on the command line, and
/// the helper loads only publications made for it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub machine: MachineId,
    pub subnet: MachineSubnet,
}

impl Binding {
    /// The binding of a participating Machine, `None` in every other phase.
    #[must_use]
    pub fn of(record: &LocalMachineRecord) -> Option<Self> {
        let LocalMachineBody::Participating { machine, .. } = record.body() else {
            return None;
        };
        Some(Self {
            machine: machine.id,
            subnet: machine.subnet,
        })
    }

    /// The Machine gateway, which containers use as their resolver.
    #[must_use]
    pub fn listen(self) -> SocketAddrV4 {
        SocketAddrV4::new(self.subnet.gateway().0, PORT)
    }
}

/// Every answer the helper may give, keyed by each DNS form. A row the publisher
/// left out does not exist: a narrower publication withdraws it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Table {
    pub(super) services: BTreeMap<QualifiedService, Vec<Ipv4Addr>>,
    /// Only signed copies: a Service ID is whatever its creator chose.
    pub(super) service_ids: BTreeMap<ServiceId, Vec<Ipv4Addr>>,
    pub(super) machines: BTreeMap<MachineId, BTreeMap<QualifiedService, Vec<Ipv4Addr>>>,
    /// The Namespace of each container address that belongs to exactly one.
    pub(super) callers: BTreeMap<Ipv4Addr, Namespace>,
    pub(super) cluster: Option<ClusterName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sources: Option<Sources>,
}

/// The exact bindings and routed copies on which a warm start can wait.
/// This can only postpone a replacement. It supplies no routes or acknowledgements.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Sources {
    scope: [u8; 32],
    owners: BTreeMap<MachineId, [u8; 32]>,
}

impl Sources {
    pub(super) fn of(record: &LocalMachineRecord, routes: &ProxyRoutes) -> io::Result<Self> {
        let members: Vec<_> = record.assignments().iter().map(Member::from).collect();
        let ingress = record.machine().is_some_and(|own| own.accepts_ingress);
        let scope = Sha256::digest(serde_json::to_vec(&(members, ingress))?).into();
        let mut owners = BTreeMap::new();
        for copy in routes.values().flatten() {
            let row = copy.as_observation();
            let hash = owners.entry(row.machine_id).or_insert_with(Sha256::new);
            hash.update(row.container_id.as_str());
            hash.update(copy.address().0.octets());
        }
        let owners = owners
            .into_iter()
            .map(|(id, hash)| (id, hash.finalize().into()))
            .collect();
        Ok(Self { scope, owners })
    }

    pub(super) fn waiting(
        &self,
        next: &Self,
        missing: &std::collections::BTreeSet<MachineId>,
    ) -> bool {
        self.scope == next.scope
            && self.owners.keys().any(|id| missing.contains(id))
            && self
                .owners
                .iter()
                .all(|(id, hash)| missing.contains(id) || next.owners.get(id) == Some(hash))
    }
}

impl Table {
    /// The answers for `routes`, which the caller already filtered to the copies it
    /// may route, and the caller index of every observed container.
    pub(super) fn of(
        observations: &[ContainerObservation],
        routes: &ProxyRoutes,
        cluster: Option<ClusterName>,
    ) -> Self {
        let mut table = Self {
            cluster,
            ..Self::default()
        };
        for serving in routes.values().flatten() {
            let observation = serving.as_observation();
            let address = serving.address().0;
            let identity = observation.identity();
            if observation.signed() {
                table
                    .service_ids
                    .entry(observation.service_id())
                    .or_default()
                    .push(address);
            }
            table
                .services
                .entry(identity.clone())
                .or_default()
                .push(address);
            table
                .machines
                .entry(observation.machine_id)
                .or_default()
                .entry(identity)
                .or_default()
                .push(address);
        }
        let mut namespaces = BTreeMap::<Ipv4Addr, Vec<&Namespace>>::new();
        for observation in observations {
            if let Some(address) = observation.address {
                namespaces
                    .entry(address.0)
                    .or_default()
                    .push(&observation.namespace);
            }
        }
        table.callers = namespaces
            .into_iter()
            .filter_map(|(address, namespaces)| match namespaces.as_slice() {
                [namespace] => Some((address, (*namespace).clone())),
                _ => None,
            })
            .collect();
        table
    }
}

/// One generation of answers for one installation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Publication {
    pub(super) binding: Binding,
    pub(super) generation: u64,
    pub(super) table: Table,
}

/// What the helper does with a publication it read.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Admission {
    Load,
    /// The generation it already serves.
    Current,
    Refused(Refused),
}

#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub(super) enum Refused {
    #[error("it was made for Machine {machine} on {subnet}")]
    OtherInstallation {
        machine: MachineId,
        subnet: MachineSubnet,
    },
    #[error("its generation {offered} is older than the served {served}")]
    Older { offered: u64, served: u64 },
}

impl Publication {
    /// Whether a helper bound to `bound` and serving generation `served` loads this.
    pub(super) fn admission(&self, bound: Binding, served: Option<u64>) -> Admission {
        if self.binding != bound {
            return Admission::Refused(Refused::OtherInstallation {
                machine: self.binding.machine,
                subnet: self.binding.subnet,
            });
        }
        match served {
            Some(served) if self.generation < served => Admission::Refused(Refused::Older {
                offered: self.generation,
                served,
            }),
            Some(served) if self.generation == served => Admission::Current,
            _ => Admission::Load,
        }
    }
}

/// One publication file: the daemon's `dns.json` or the helper's kept copy.
#[derive(Clone, Debug)]
pub(super) struct PublicationFile {
    path: PathBuf,
    mode: u32,
}

impl PublicationFile {
    pub(super) fn in_run_dir(run_dir: &Path) -> Self {
        Self {
            path: run_dir.join(FILE_NAME),
            mode: 0o644,
        }
    }

    /// The last publication the helper admitted, which it alone writes.
    pub(super) fn kept_in(run_dir: &Path) -> Self {
        Self {
            path: run_dir.join(KEPT_DIR).join(KEPT_NAME),
            mode: 0o600,
        }
    }

    /// The directory holding the file.
    pub(super) fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("/"))
    }

    /// Create the directory, readable only by its owner, when it is missing.
    pub(super) fn prepare_dir(&self) -> io::Result<()> {
        match DirBuilder::new().mode(0o700).create(self.dir()) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => Ok(()),
        }
    }

    #[cfg(test)]
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Replace the file with `publication` in one rename.
    pub(super) fn write(&self, publication: &Publication) -> io::Result<()> {
        let bytes = serde_json::to_vec(publication)?;
        atomic_write(&self.path, &bytes, self.mode)
    }

    pub(super) fn remove(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    pub(super) fn stamp(&self) -> Option<FileStamp> {
        FileStamp::of(&self.path)
    }

    /// The published file, `None` when it is absent. A symlink, a file another
    /// user owns or others can write, or one over [`MAX_BYTES`] is an error.
    pub(super) fn read(&self) -> io::Result<Option<Publication>> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(&self.path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o022 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} is not a file only this user can write",
                    self.path.display()
                ),
            ));
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is over {MAX_BYTES} bytes", self.path.display()),
            ));
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}
