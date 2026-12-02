//! Durable operator-local history. Independent computers and Cloud do not share
//! this lock and may still allocate overlapping subnets. No claims expire.
use ployz_core::{
    EnrollmentAssignment, EnrollmentSnapshot, MachineId, RegisterRequest, RpcErrorCode,
    WireGuardPublicKey,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
};

use crate::coded::Coded;

/// Failure to read or durably save operator-local enrollment history.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The history directory, lock, or assignment file could not be accessed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Saved history could not be decoded or encoded.
    #[error(transparent)]
    Serialization(#[from] serde_json::Error),
    /// The request conflicts with history or cannot be allocated.
    #[error(transparent)]
    Allocation(#[from] ployz_core::EnrollmentError),
    /// No observed durable Machine identity connects the enrollment scope.
    #[error("enrollment scope requires an observed Entry Machine")]
    MissingScope,
}

impl Coded for Error {
    fn code(&self) -> RpcErrorCode {
        match self {
            Error::Allocation(_) => RpcErrorCode::Conflict,
            Error::Io(_) | Error::Serialization(_) | Error::MissingScope => RpcErrorCode::Internal,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Scope {
    peers: Vec<(MachineId, WireGuardPublicKey)>,
    assignments: Vec<EnrollmentAssignment>,
}

/// Allocate and fsync history before returning, with no network operation under
/// the lock. Context names and addresses never identify a scope: observed durable
/// Machine identities connect aliases, including aliases using different peers.
/// Disjoint observations cannot establish that two entries share a Cluster.
///
/// # Errors
/// Returns storage failures, conflicting histories/requests, or pool exhaustion.
pub fn save_assignment(
    directory: &Path,
    request: &RegisterRequest,
    snapshot: &EnrollmentSnapshot,
) -> Result<EnrollmentAssignment, Error> {
    // ponytail: one operator-wide lock; use per-scope locks if local enrollment throughput matters.
    let _lock = locked(directory)?;
    let path = directory.join("assignments.json");
    let mut scopes = load_scopes(&path)?;
    if snapshot.machines.is_empty() {
        return Err(Error::MissingScope);
    }
    let mut merged = Scope::default();
    for scope in std::mem::take(&mut scopes) {
        if snapshot
            .machines
            .iter()
            .any(|machine| scope.peers.contains(&(machine.id, machine.public_key)))
        {
            merged.peers.extend(scope.peers);
            merged.assignments.extend(scope.assignments);
        } else {
            scopes.push(scope);
        }
    }
    let assignment = ployz_core::allocate_enrollment(request, snapshot, &merged.assignments)?;
    if !merged
        .assignments
        .iter()
        .any(|saved| saved.machine.id == assignment.machine.id)
    {
        merged.assignments.push(assignment.clone());
    }
    // Reset preserves Machine identity. A new scope owns its witness, while the
    // previous scope keeps its allocation history for occupancy and explicit retries.
    for scope in &mut scopes {
        scope.peers.retain(|(id, _)| *id != assignment.machine.id);
    }
    for machine in snapshot
        .machines
        .iter()
        .chain(std::iter::once(&assignment.machine))
    {
        let peer = (machine.id, machine.public_key);
        if !merged.peers.contains(&peer) {
            merged.peers.push(peer);
        }
    }
    scopes.push(merged);
    crate::atomic_file::replace(
        &path,
        &serde_json::to_vec(&scopes)?,
        crate::atomic_file::OWNER_ONLY,
    )
    .map_err(io::Error::from)?;
    Ok(assignment)
}

/// The Member that admits `joiner`: the one an earlier run picked while it still answers,
/// else `pick`, saved before any call so a rerun resumes where the first one stopped.
///
/// # Errors
/// Returns storage failures.
pub fn admitter(
    directory: &Path,
    joiner: MachineId,
    pick: MachineId,
    answers: impl Fn(MachineId) -> bool,
) -> Result<MachineId, Error> {
    let _lock = locked(directory)?;
    let path = directory.join("admitters.json");
    let mut admitters: Vec<(MachineId, MachineId)> = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    if let Some((_, saved)) = admitters.iter().find(|(id, _)| *id == joiner)
        && answers(*saved)
    {
        return Ok(*saved);
    }
    admitters.retain(|(id, _)| *id != joiner);
    admitters.push((joiner, pick));
    crate::atomic_file::replace(
        &path,
        &serde_json::to_vec(&admitters)?,
        crate::atomic_file::OWNER_ONLY,
    )
    .map_err(io::Error::from)?;
    Ok(pick)
}

fn locked(directory: &Path) -> Result<fs::File, Error> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join("lock"))?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).map_err(io::Error::from)?;
    Ok(lock)
}

fn load_scopes(path: &Path) -> Result<Vec<Scope>, Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}
