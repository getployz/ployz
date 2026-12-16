//! An announcement identifies a complete, redacted inspection. The rows stay
//! on their owner until a reader asks for that exact result.
use std::{collections::BTreeSet, sync::Arc};

use ployz_core::{ContainerObservation, DockerVolume, Machine, authority::Member};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::docker::Scans;

pub type Stamp = [u8; 32];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Inspection {
    pub containers: Option<Stamp>,
    pub volumes: Option<Stamp>,
}

impl Inspection {
    pub(super) fn of(scans: &Scans) -> Self {
        Self {
            containers: scans.containers.as_deref().and_then(|v| stamp(v)),
            volumes: scans.volumes.as_deref().and_then(|v| stamp(v)),
        }
    }
}

fn stamp<T: Serialize>(rows: &[T]) -> Option<Stamp> {
    if rows.len() > 16_384 {
        return None;
    }
    let bytes = serde_json::to_vec(rows).ok()?;
    (bytes.len() <= ployz_core::MACHINE_RPC_MESSAGE_SIZE_LIMIT / 2)
        .then(|| Sha256::digest(bytes).into())
}

#[must_use]
pub fn matching<T: Serialize>(rows: Option<Arc<Vec<T>>>, expected: Stamp) -> Option<Arc<Vec<T>>> {
    rows.filter(|values| stamp(values) == Some(expected))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Generation {
    pub owner: Member,
    pub subscription: Option<u64>,
    pub stamp: Stamp,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Loaded<T> {
    pub generation: Generation,
    pub rows: Arc<Vec<T>>,
}

pub(super) fn containers(machine: &Machine, rows: &[ContainerObservation]) -> bool {
    let mut ids = BTreeSet::new();
    let mut addresses = BTreeSet::new();
    rows.iter().all(|row| {
        row.machine_id == machine.id
            && ids.insert(row.container_id)
            && row.address.is_none_or(|address| {
                machine.subnet.container_hosts().any(|ip| ip == address.0)
                    && addresses.insert(address.0)
            })
    })
}

pub(super) fn volumes(machine: &Machine, rows: &[DockerVolume]) -> bool {
    let mut names = BTreeSet::new();
    rows.iter().all(|row| {
        row.id.machine_id == machine.id
            && row.options.is_empty()
            && row.labels.is_empty()
            && names.insert(&row.id.name)
    })
}
