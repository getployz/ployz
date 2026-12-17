//! `ployz volume restore` without Ployz Cloud: the CLI sends the one `SetVolumeCopy` Cloud's
//! Restore sends, after the same checks. Every member Server reports its copy first, since a
//! copy on one that didn't could become a second writer. The source's own Machine then admits
//! the step against the copy it holds, under its switch lock (DESIGN.md bet 6). Nothing is
//! recorded: the next Deploy reads the new writer off the Servers.

use crate::cluster::{Call, Deadline};
use crate::ui::Next;
use std::time::{Duration, Instant};

use chrono::DateTime;
use clap::ArgMatches;
use ployz_core::{
    CopyRefusal, DockerVolumeName, ExpectedCopy, Hint, MachineId, MachineName, MachineTarget,
    Namespace, SetVolumeCopyRefused, SetVolumeCopyRequest, Snapshot, VolumeCopy, VolumeGen,
    WantedCopy, WriterEpoch, op,
};
use ployz_store::{EnvironmentSummary, NamespacesQuery, VolumeId, VolumeName};
use serde::Serialize;

use super::super::store;
use super::super::{Error, leaf_matches};
use crate::connect::TARGET_RPC_TIMEOUT;

/// How long a Restore waits out a Machine that answers `busy`, as Cloud's does.
const BUSY_PATIENCE: Duration = Duration::from_secs(60);
/// How long between two sends to a Machine that answered `busy`.
const BUSY_POLL: Duration = Duration::from_secs(5);
#[cfg(test)]
pub(crate) use crate::volume::restore::Unseen;
pub(crate) use crate::volume::restore::{Seen, answered, copies};

#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "one plan per command; the restore carries the request it sends"
)]
pub(super) enum Planned {
    Restore {
        machine: MachineId,
        request: SetVolumeCopyRequest,
        /// The newest snapshot of a slot restored: writes after it are lost. A root holds
        /// every write, so restoring it loses none.
        lost_after: Option<Snapshot>,
    },
    AlreadyWriter,
}

/// Cloud's `planRestore`: the source must hold the only copy and a snapshot to restore. A slot
/// becomes the writer in an epoch above every one the Servers show; a read-only root keeps its
/// own.
pub(super) fn plan(
    volume: &VolumeName,
    docker: &DockerVolumeName,
    from: &MachineName,
    seen: &[Seen],
) -> Result<Planned, Error> {
    answered(volume, seen)?;
    let copies: Vec<(&Seen, &VolumeCopy)> = seen
        .iter()
        .filter_map(|seen| Some((seen, seen.copy.as_ref().ok()?.as_ref()?)))
        .collect();
    let named = seen
        .iter()
        .filter(|seen| seen.name == from.as_str())
        .collect();
    let source = match ployz_core::NameMatches::from_matches(named) {
        ployz_core::NameMatches::One(source) => source,
        ployz_core::NameMatches::None => {
            return Err(
                Error::not_found(format!("{from} is not a Server of this Cluster"))
                    .hint(Hint::valid(seen.iter().map(|seen| seen.name.clone()))),
            );
        }
        several @ ployz_core::NameMatches::Ambiguous { .. } => {
            return Err(crate::volume::mirror::ambiguous(
                from.as_str(),
                several.iter().map(|seen| seen.id),
            ));
        }
    };
    let Some(copy) = source.copy.as_ref().ok().and_then(Option::as_ref) else {
        return Err(Error::not_found(format!(
            "{from} holds no copy of {volume}"
        )));
    };
    let others: Vec<&str> = copies
        .iter()
        .filter(|(seen, _)| seen.id != source.id)
        .map(|(seen, _)| seen.name.as_str())
        .collect();
    if !others.is_empty() {
        // Removing a Server can't stop it writing while isolated, and copies carry no age, so
        // no copy is named to drop or to promote.
        let a_copy = match others.as_slice() {
            [_] => "a copy",
            _ => "copies",
        };
        return Err(Error::conflict(format!(
            "{volume} also has {a_copy} on {}; Restore needs {from}'s copy to be the only one, so keep every copy and {}",
            others.join(", "),
            crate::volume_recovery::way_back(volume.as_str())
        )));
    }
    // Only once no other copy exists: a rerun after a lost answer finds its own restore.
    if matches!(
        copy,
        VolumeCopy::Root {
            readonly: false,
            ..
        }
    ) {
        return Ok(Planned::AlreadyWriter);
    }
    let Some(newest) = newest(copy) else {
        return Err(Error::conflict(format!(
            "{from}'s copy of {volume} holds no snapshot to restore"
        )));
    };
    let (expect, epoch, lost_after) = match copy {
        VolumeCopy::Root { epoch, .. } => (ExpectedCopy::Writer { epoch: *epoch }, *epoch, None),
        VolumeCopy::Slot { slot, .. } => {
            let above = copies
                .iter()
                .map(|(_, copy)| observed_epoch(copy))
                .max()
                .unwrap_or(0);
            (
                ExpectedCopy::Mirror {
                    newest: newest.guid,
                    slot: *slot,
                    role: None,
                    written_here: None,
                },
                WriterEpoch::new(above.saturating_add(1)),
                Some(newest.clone()),
            )
        }
    };
    Ok(Planned::Restore {
        machine: source.id,
        request: SetVolumeCopyRequest {
            name: docker.clone(),
            expect,
            want: WantedCopy::Writer {
                at: newest.guid,
                epoch,
                start: None,
            },
            r#gen: VolumeGen::default(),
        },
        lost_after,
    })
}

pub(super) fn newest(copy: &VolumeCopy) -> Option<&Snapshot> {
    match copy {
        VolumeCopy::Root { newest, .. } | VolumeCopy::Slot { newest, .. } => newest.as_ref(),
    }
}

/// The highest epoch a copy shows: its root's, or the run that named its newest snapshot,
/// `w-<run>-<round>` or `f-<run>`, read as Cloud's `observedEpoch` reads it.
fn observed_epoch(copy: &VolumeCopy) -> u32 {
    let root = match copy {
        VolumeCopy::Root { epoch, .. } => epoch.get(),
        VolumeCopy::Slot { .. } => 0,
    };
    let named = newest(copy)
        .and_then(|newest| newest.name.epoch())
        .unwrap_or(0);
    root.max(named)
}

#[derive(Serialize)]
struct Restored<'a> {
    volume: &'a VolumeName,
    server: &'a MachineName,
    /// Unix seconds of the snapshot restored from; writes after it are lost.
    #[serde(skip_serializing_if = "Option::is_none")]
    lost_after_unix_seconds: Option<i64>,
    already_writer: bool,
}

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

/// `ployz volume restore VOLUME --from SERVER` on a Cluster with no Cloud.
pub(super) fn standalone(
    root: &ArgMatches,
    out: crate::ui::Answer,
    store: &store::Store<'_>,
    volume: &VolumeName,
    volume_id: &VolumeId,
    environment: &EnvironmentSummary,
    from: &MachineName,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let context = matches
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str);
    let (_, docker) = docker_volume(store, volume, volume_id, environment)?;
    let runtime = super::super::runtime()?;
    let planned = runtime.block_on(async {
        let client = super::super::route::connect(matches, context).await?;
        let view = client.runtime_rows().await?;
        let seen = copies(&client, &view, &docker, false).await;
        let docker = &docker;
        let client = &client;
        let planned = plan(volume, docker, from, &seen)?;
        if let Planned::Restore {
            machine, request, ..
        } = &planned
        {
            set(client, machine, request.clone(), from).await?;
        }
        Ok::<_, Error>(planned)
    })?;
    let lost_after = match &planned {
        Planned::Restore { lost_after, .. } => lost_after.clone(),
        Planned::AlreadyWriter => None,
    };
    let deploy = store::next(matches, &["deploy"]);
    let restored = Restored {
        volume,
        server: from,
        lost_after_unix_seconds: lost_after
            .as_ref()
            .map(|newest| newest.created_unix_seconds),
        already_writer: matches!(planned, Planned::AlreadyWriter),
    };
    let followed = Next::new(&restored, Some(deploy));
    out.reply(&followed, || {
        match (&planned, &lost_after) {
            (Planned::AlreadyWriter, _) => crate::ui::stream(format_args!(
                "{volume}'s writer is already on {from}; nothing to restore."
            )),
            (Planned::Restore { .. }, None) => {
                crate::ui::stream(format_args!("Restored {volume} on {from}."));
            }
            (Planned::Restore { .. }, Some(newest)) => crate::ui::stream(format_args!(
                "Restored {volume} on {from} from {}; writes after that time are lost.",
                DateTime::from_timestamp(newest.created_unix_seconds, 0).map_or_else(
                    || newest.created_unix_seconds.to_string(),
                    |time| time.format("%Y-%m-%d %H:%M:%S UTC").to_string()
                )
            )),
        }
        crate::ui::note("Deploy to start the Services that use it.");
        followed.say();
    })
    .map_err(Into::into)
}

/// Send `request`, resending while the Machine is `busy` and once at its floor when it
/// answers `stale`: an equal `gen` is admitted and raises no floor, so no Cloud run on this
/// Volume is fenced out by it.
async fn set(
    client: &crate::connect::Client,
    machine: &MachineId,
    mut request: SetVolumeCopyRequest,
    from: &MachineName,
) -> Result<(), Error> {
    let until = Instant::now() + BUSY_PATIENCE;
    let mut at_floor = false;
    loop {
        let error = match client
            .call_shared::<op::SetVolumeCopy>(
                request.clone(),
                Call::once()
                    .to(&MachineTarget::from(machine))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)
        {
            Ok(_) => return Ok(()),
            Err(error) => error,
        };
        let code = error.code.clone();
        match error.evidence::<SetVolumeCopyRefused>() {
            Some(SetVolumeCopyRefused {
                reason: CopyRefusal::Busy,
                ..
            }) if Instant::now() < until => tokio::time::sleep(BUSY_POLL).await,
            Some(SetVolumeCopyRefused {
                reason: CopyRefusal::Stale,
                floor: Some(floor),
                ..
            }) if !at_floor && request.r#gen < floor => {
                request.r#gen = floor;
                at_floor = true;
            }
            Some(_) => {
                return Err(Error::caused(
                    code,
                    format!("{from} refused to make its copy the writer"),
                    error,
                ));
            }
            // No refusal came back, so the Machine may have taken it: a rerun says so.
            None => {
                return Err(Error::caused(
                    code,
                    format!(
                        "Making {from}'s copy the writer did not finish; it may have happened anyway, and running this again reports which"
                    ),
                    error,
                ));
            }
        }
    }
}

#[cfg(test)]
#[path = "restore_tests.rs"]
mod tests;
