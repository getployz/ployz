//! The serving input ployzd hands `ployzd dns`: `{run_dir}/dns.json`.
//!
//! The daemon replaces the whole file atomically and never edits it in place. The
//! helper reads only this file and its own command line, never Docker, Waypost or
//! the data directory, so it keeps answering from the last publication while the
//! daemon is stopped.

use std::{
    collections::BTreeMap,
    fs, io,
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
};

use ployz_core::{
    ClusterName, ContainerObservation, MachineId, MachineSubnet, Namespace, ProxyRoutes,
    QualifiedService, ServiceId,
};
use serde::{Deserialize, Serialize};

use super::{PORT, forward::FileStamp};
use crate::{
    filesystem::atomic_write,
    machine::{LocalMachineBody, LocalMachineRecord},
};

const FILE_NAME: &str = "dns.json";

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

/// `dns.json` in one run directory.
#[derive(Clone, Debug)]
pub(super) struct PublicationFile {
    path: PathBuf,
}

impl PublicationFile {
    pub(super) fn in_run_dir(run_dir: &Path) -> Self {
        Self {
            path: run_dir.join(FILE_NAME),
        }
    }

    #[cfg(test)]
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Replace the file with `publication` in one rename.
    pub(super) fn write(&self, publication: &Publication) -> io::Result<()> {
        let bytes = serde_json::to_vec(publication)?;
        atomic_write(&self.path, &bytes, 0o644)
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

    /// The published file, `None` when it is absent.
    pub(super) fn read(&self) -> io::Result<Option<Publication>> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}
