//! What a Linux host is and what stops Ployz on it. `ployz server add` reads it before it
//! downloads anything, and `ployzd install` before it changes anything, so both refuse the same
//! host with the same words.

mod assess;
mod command;
mod docker;
mod facts;
pub mod os_release;
mod zfs_route;

#[cfg(test)]
mod test_support;

use std::io;

pub use assess::{
    PoolPlace, ZFS_SMOKE_BYTES, assess, device_blocker, disk_blocker, docker_blockers, docker_fix,
    docker_refusal, listing, root_room_blocker,
};
pub use command::command_exists;
pub use docker::{
    DISTRO_BUILDX_DEB, DISTRO_BUILDX_RPM, DISTRO_DOCKER_DEB, DISTRO_DOCKER_RPM, at_least, dockerd,
    installed, read_docker, removal_takes,
};
pub use facts::{
    HostPaths, filesystem_space, read_disks, read_facts, read_memory_total, read_root_filesystem,
    read_secure_boot_variable, read_virtualization, read_zpool_present,
};
pub use zfs_route::{RouteStop, ZfsRoute, choose};

/// Why a host fact couldn't be read, or a refusal worded for the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A host command ran and failed, or a read failed with a message for the user.
    #[error("{stage}: {message}")]
    Command { stage: String, message: String },
    /// Declined to go on at `stage`, worded for the user.
    #[error("{stage}: {message}")]
    Refused { stage: String, message: String },
    /// A host command could not be started at all.
    #[error("start host command")]
    Spawn {
        #[source]
        source: io::Error,
    },
    #[error("{stage}")]
    Io {
        stage: &'static str,
        #[source]
        source: io::Error,
    },
}

/// The probe of this host: what it is, and what Ployz can do on it.
///
/// # Errors
///
/// Fails where a fact the installer depends on can't be read.
pub fn probe(paths: &HostPaths) -> Result<ployz_core::probe_document::ProbeDocument, Error> {
    let facts = read_facts(paths)?;
    let assessment = assess(&facts);
    Ok(ployz_core::probe_document::ProbeDocument { facts, assessment })
}
