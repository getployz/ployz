//! Volume helpers shared by `volume snapshot` and `volume mirror`.
//! D3 deletes `SetVolumeCopy`; standalone manual failover/restore uses explicit operator
//! `zfs rename` recovery or `--backup` restore.

use clap::ArgMatches;
use ployz_core::{DockerVolumeName, MachineName, Namespace};
use ployz_store::{EnvironmentSummary, NamespacesQuery, VolumeId, VolumeName};

use super::super::Error;
use super::super::store;
pub(crate) use crate::volume::restore::copies;
#[cfg(test)]
pub(crate) use crate::volume::restore::{Seen, Unseen};

/// The Namespace Volume `volume` was deployed under, and its Docker Volume name there.
///
/// # Errors
/// Refuses `not_found` when its Environment has no deployed Namespace, and returns the
/// Store's error when it can't be read.
pub(super) fn docker_volume(
    store: &store::Store<'_>,
    volume: &VolumeName,
    volume_id: &VolumeId,
    environment: &EnvironmentSummary,
) -> Result<(Namespace, DockerVolumeName), Error> {
    let namespace = store
        .read(&NamespacesQuery {})?
        .namespaces
        .into_iter()
        .find(|owned| owned.project == environment.project && owned.environment == environment.name)
        .map(|owned| owned.namespace)
        .ok_or_else(|| {
            Error::not_found(format!(
                "{}/{} has no deployed Namespace, so no Server holds {volume}",
                environment.project, environment.name
            ))
        })?;
    let docker = ployz_store::docker_volume(&namespace, volume_id.as_str())?;
    Ok((namespace, docker))
}

/// `ployz volume restore VOLUME --from SERVER` on D3 (no `SetVolumeCopy`).
pub(super) fn standalone(
    _root: &ArgMatches,
    _out: crate::ui::Answer,
    _store: &store::Store<'_>,
    volume: &VolumeName,
    _volume_id: &VolumeId,
    _environment: &EnvironmentSummary,
    from: &MachineName,
) -> Result<crate::ui::Done, Error> {
    Err(Error::usage(format!(
        "D3 has no SetVolumeCopy restore; to recover {volume} on {from}, ensure no other Server writes it and rename its ZFS dataset into <pool>/ployz/ manually, or restore from a backup with --backup."
    )))
}
