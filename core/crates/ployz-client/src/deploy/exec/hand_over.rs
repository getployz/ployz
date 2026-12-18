//! A Volume's Move from A to B. A's old copy stops, then A fences its Volume for B alone
//! (`ployz:fenced-for = B` and one `zfs rename ployz/<old> ployz-fenced/<old>`), then B pulls
//! the final point from the fenced copy and lands it (`zfs rename ployz-mirror/<old>/fs
//! ployz/<new>`). A fence names one destination, so a second Move to another Server is
//! refused before it pulls or lands anything.

use std::time::{Duration, Instant};

use ployz_core::deploy_steps::StepName;
use ployz_core::mirror::{VolumeMirror, VolumeMirrors};
use ployz_core::{
    ContainerObservation, DeployWarning, EnsureContainerRequest, ExecutionError, HandOver,
    MachineAction, MachineId, MirrorAsk, MirrorVolumeRequest, QualifiedService,
    ReplacementOperation, RpcError, ServiceName, SlotId, SnapshotGuid, SwitchError, VolumeOrigin,
};
use ployz_decide::move_budget::{Catch, catch};
use tokio_util::sync::CancellationToken;

use super::start::{Attempt, FailedStart, Row, SlotRun, Unstarted, start};
use super::stop_first::{compensate, stop_old_copy};
use super::{OperationFailure, Ran, Shared, machine_error};
use crate::deploy::machine_calls::MachineOperations;
use crate::deploy::progress::Progress;

const POLL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug)]
pub(super) enum CaughtUp {
    /// B's Mirror in `slot` is near enough that the final pull fits the downtime budget.
    Mirror { slot: SlotId, estimated: Duration },
    /// An earlier run of this Move already landed the Volume on B, so only its start is left.
    Landed,
}

impl CaughtUp {
    fn estimated(self) -> Duration {
        match self {
            Self::Mirror { estimated, .. } => estimated,
            Self::Landed => Duration::ZERO,
        }
    }
}

fn failed(service: &ServiceName, failure: String) -> ExecutionError {
    ExecutionError::Move {
        service: service.clone(),
        failure,
    }
}

fn call(error: RpcError) -> ExecutionError {
    machine_error(MachineAction::MoveVolume, error)
}

fn name_of(shared: &Shared<'_>, id: MachineId) -> String {
    shared.report.machine_name(&id)
}

/// Step 1: Catch up mirror pulls while the old copy still serves, until the move's estimate
/// fits its downtime budget.
pub(super) async fn catch_up<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    (operation, hand_over): (&ReplacementOperation, &HandOver),
    to_name: &str,
    cancellation: &CancellationToken,
) -> Result<CaughtUp, ExecutionError> {
    let service = &operation.spec.name;
    let step = progress.step(StepName::CatchingUp, Some(service));
    let to = operation.machine_id;
    let mirrors = match client
        .mirror_volume(
            &hand_over.from,
            MirrorVolumeRequest {
                name: hand_over.old_volume.clone(),
                ask: MirrorAsk::List,
                approval: None,
            },
        )
        .await
        .map_err(call)?
    {
        VolumeMirrors::Mirrors { mirrors, .. } => mirrors,
        VolumeMirrors::Started { .. }
        | VolumeMirrors::Stopped
        | VolumeMirrors::Fenced
        | VolumeMirrors::Landed => Vec::new(),
    };
    let Some(mirror) = mirrors.into_iter().find(|mirror| mirror.to == to) else {
        if landed(client, hand_over, to).await {
            step.done();
            return Ok(CaughtUp::Landed);
        }
        return Err(failed(
            service,
            format!(
                "{to_name} holds no mirror of {service}'s volume that a move can use, so it can't move there yet. Mirror the volume onto {to_name} with ployz volume mirror VOLUME --to {to_name}, then deploy again. If {to_name} holds an old copy, remove it first with ployz volume mirror rm VOLUME --on {to_name}."
            ),
        ));
    };
    if let Some(why) = &mirror.silent {
        return Err(failed(
            service,
            format!("{to_name} isn't answering, so {service} stays where it is: {why}"),
        ));
    }
    if mirror.newest.is_none() {
        let done = mirror.copying.and_then(|copying| {
            Some(copying.sent * 100 / copying.total.filter(|total| *total > 0)?)
        });
        return Err(failed(
            service,
            match done {
                Some(done) => format!(
                    "{to_name} is still copying · {done}%. Deploy again once its mirror holds a whole copy."
                ),
                None => format!(
                    "{to_name} is still copying. Deploy again once its mirror holds a whole copy."
                ),
            },
        ));
    }
    let budget = Duration::from_secs(u64::from(hand_over.max_downtime_secs));
    let mut pulls = Vec::new();
    loop {
        let (took, _) = pull(client, hand_over, (to, mirror.slot), cancellation)
            .await
            .map_err(|error| error.into_execution(service, to_name))?;
        pulls.push(took);
        match catch(&pulls, budget) {
            Catch::Pull => {}
            Catch::Go { estimated } => {
                step.done();
                return Ok(CaughtUp::Mirror {
                    slot: mirror.slot,
                    estimated,
                });
            }
            Catch::Refuse { estimated } => {
                return Err(failed(
                    service,
                    format!(
                        "{service} is writing too fast to move within its {} s downtime budget (estimated about {} s down). Raise the budget to move anyway, or move when {service} writes less.",
                        budget.as_secs(),
                        estimated.as_millis().div_ceil(1000).max(1)
                    ),
                ));
            }
        }
    }
}

/// Whether `to` already writes the Move's new Volume, as a landing an earlier run of this
/// Move cut short before the start leaves it. Its origin is checked when it starts.
async fn landed<C: MachineOperations>(client: &C, hand_over: &HandOver, to: MachineId) -> bool {
    matches!(
        client
            .mirror_volume(
                &to,
                MirrorVolumeRequest {
                    name: hand_over.new_volume.clone(),
                    ask: MirrorAsk::List,
                    approval: None,
                },
            )
            .await,
        Ok(VolumeMirrors::Mirrors { usage: Some(_), .. })
    )
}

enum Pulled {
    Call(RpcError),
    Failed(String),
    Gone,
    Cancelled,
}

impl Pulled {
    fn into_execution(self, service: &ServiceName, to_name: &str) -> ExecutionError {
        match self {
            Self::Call(error) => call(error),
            Self::Failed(why) => failed(
                service,
                format!("the mirror on {to_name} couldn't pull: {why}"),
            ),
            Self::Gone => failed(
                service,
                format!("the mirror of {service}'s volume on {to_name} is gone"),
            ),
            Self::Cancelled => ExecutionError::Cancelled,
        }
    }
}

async fn pull<C: MachineOperations>(
    client: &C,
    hand_over: &HandOver,
    (to, slot): (MachineId, SlotId),
    cancellation: &CancellationToken,
) -> Result<(Duration, Option<SnapshotGuid>), Pulled> {
    let began = Instant::now();
    let ask = || async {
        let answer = client
            .mirror_volume(
                &hand_over.from,
                MirrorVolumeRequest {
                    name: hand_over.old_volume.clone(),
                    ask: MirrorAsk::Pull { to, slot },
                    approval: None,
                },
            )
            .await
            .map_err(Pulled::Call)?;
        match answer {
            VolumeMirrors::Mirrors { mirrors, .. } => mirrors
                .into_iter()
                .find(|mirror| mirror.slot == slot)
                .ok_or(Pulled::Gone),
            VolumeMirrors::Started { .. }
            | VolumeMirrors::Stopped
            | VolumeMirrors::Fenced
            | VolumeMirrors::Landed => Err(Pulled::Gone),
        }
    };
    let newest = |mirror: &VolumeMirror| mirror.newest.as_ref().map(|newest| newest.guid);
    let first = ask().await?;
    let before = newest(&first);
    let mut seen = first;
    loop {
        if let Some(why) = &seen.failure {
            return Err(Pulled::Failed(why.clone()));
        }
        let landed = newest(&seen);
        if seen.pulling.is_none() || landed != before {
            return Ok((began.elapsed(), landed));
        }
        tokio::select! {
            () = cancellation.cancelled() => return Err(Pulled::Cancelled),
            () = tokio::time::sleep(POLL) => {}
        }
        seen = ask().await?;
    }
}

fn origin_of(
    spec: &ployz_core::ResolvedServiceSpec,
    name: &ployz_core::DockerVolumeName,
) -> Option<VolumeOrigin> {
    spec.volume_graph()
        .mounted_volumes()
        .find(|volume| volume.source.docker_volume_name() == Some(name))
        .and_then(|volume| volume.source.birth())
        .and_then(|birth| VolumeOrigin::of(birth).ok())
}

#[expect(
    clippy::too_many_arguments,
    reason = "the replacement's inputs, as `replace_stop_first` takes them, and the hand-over"
)]
pub(super) async fn replace<C: MachineOperations>(
    client: &C,
    row: Row<'_>,
    operation: &ReplacementOperation,
    hand_over: &HandOver,
    old: Option<ContainerObservation>,
    run: SlotRun<'_>,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Result<Ran, OperationFailure> {
    let Row { progress, index } = row;
    let service = operation.spec.name.clone();
    let to = operation.machine_id;
    let to_name = name_of(shared, to);
    let refuse = |failure: String| -> OperationFailure {
        Unstarted::before_any_container(failed(&service, failure)).into()
    };
    let Some(caught_up) = shared.caught_up(index) else {
        return Err(refuse(format!("{service}'s move didn't catch up first")));
    };
    let Some(new_origin) = origin_of(&operation.spec, &hand_over.new_volume) else {
        return Err(refuse(format!(
            "{service}'s volumes carry no birth, so they can't move"
        )));
    };
    let Some(old) = old else {
        return Err(refuse(format!("{service} has no copy left to move from")));
    };

    // A pull while the old copy still serves, so the final pull after the stop is short.
    if let CaughtUp::Mirror { slot, .. } = caught_up
        && let Err(error) = pull(client, hand_over, (to, slot), cancellation).await
    {
        return Err(
            Unstarted::before_any_container(error.into_execution(&service, &to_name)).into(),
        );
    }

    let moving = progress.step(StepName::Moving, Some(&service));
    let down = Instant::now();

    let stopped = stop_old_copy(
        client,
        (index, progress),
        &old,
        Some(&run.slot),
        shared,
        cancellation,
    )
    .await?;
    let stopped_in = down.elapsed();
    let held_old = Some((old.resolved_spec.clone(), stopped));

    let carried = carry(
        client,
        (operation, hand_over),
        (new_origin, caught_up),
        (&run, shared),
        cancellation,
    )
    .await;
    let carried_in = down.elapsed();

    let attempt = Attempt {
        client,
        row: Some(row),
        cancellation,
    };
    match carried {
        Ok(()) => {
            let starting = progress.step(StepName::Starting, Some(&service));
            match start(&attempt, run, FailedStart::Leave).await {
                Ok(new_copy) => {
                    let down = down.elapsed();
                    tracing::info!(
                        %service,
                        stop_ms = stopped_in.as_millis(),
                        carry_ms = carried_in.saturating_sub(stopped_in).as_millis(),
                        start_ms = down.saturating_sub(carried_in).as_millis(),
                        estimated_ms = caught_up.estimated().as_millis(),
                        "moved"
                    );
                    starting.done();
                    moving.done();
                    shared.report.moved(
                        (
                            hand_over.from,
                            QualifiedService::new(shared.plan.namespace.clone(), service.clone()),
                        ),
                        to,
                    );
                    let mirror_on = keep_mirror(client, operation, hand_over, shared).await;
                    progress.warn(DeployWarning::Moved {
                        service: service.clone(),
                        to: to_name.clone(),
                        down_ms: u64::try_from(down.as_millis()).unwrap_or(u64::MAX),
                        estimated_ms: u64::try_from(caught_up.estimated().as_millis())
                            .unwrap_or(u64::MAX),
                        mirror_on,
                    });
                    Ok(Ran {
                        started: Some(new_copy),
                        held_old: held_old.map(Box::new),
                    })
                }
                // A's copy is fenced for B and B holds the data, so A never starts again; a
                // retried Deploy starts B.
                Err(unstarted) => Err(compensate(
                    client,
                    row,
                    operation,
                    None,
                    shared,
                    cancellation,
                    unstarted,
                )
                .await),
            }
        }
        Err(Carry::BeforeFence(error)) => Err(compensate(
            client,
            row,
            operation,
            held_old,
            shared,
            cancellation,
            Unstarted::before_any_container(error),
        )
        .await),
        Err(Carry::AfterFence(error)) => Err(compensate(
            client,
            row,
            operation,
            None,
            shared,
            cancellation,
            Unstarted::before_any_container(error),
        )
        .await),
    }
}

enum Carry {
    /// A refused the fence because a Container still runs there, so A's Volume is still its
    /// writer root and A's old copy starts again.
    BeforeFence(ExecutionError),
    /// A's fence ran, was refused for another reason, or its outcome is unknown, so A's old
    /// copy never starts again automatically; a retried Deploy finishes the Move.
    AfterFence(ExecutionError),
}

/// Fence A for B, pull the final point from A's fenced copy, land it on B, then ready B's
/// Volumes. Every step answers a resend the same, so a retried Deploy goes on from where
/// an earlier one stopped.
async fn carry<C: MachineOperations>(
    client: &C,
    (operation, hand_over): (&ReplacementOperation, &HandOver),
    (new_origin, caught_up): (VolumeOrigin, CaughtUp),
    (run, shared): (&SlotRun<'_>, &Shared<'_>),
    cancellation: &CancellationToken,
) -> Result<(), Carry> {
    let service = &operation.spec.name;
    let to = operation.machine_id;
    let to_name = name_of(shared, to);
    let from_name = name_of(shared, hand_over.from);

    if let Err(error) = client
        .mirror_volume(
            &hand_over.from,
            MirrorVolumeRequest {
                name: hand_over.old_volume.clone(),
                ask: MirrorAsk::Fence { to },
                approval: None,
            },
        )
        .await
    {
        let busy = matches!(error.evidence::<SwitchError>(), Some(SwitchError::Busy));
        let failure = failed(
            service,
            format!(
                "{from_name} didn't fence {service}'s volume for {to_name}: {}",
                ployz_core::error_chain::row(&error)
            ),
        );
        return Err(if busy {
            Carry::BeforeFence(failure)
        } else {
            Carry::AfterFence(failure)
        });
    }

    if let CaughtUp::Mirror { slot, .. } = caught_up {
        let point = match pull(client, hand_over, (to, slot), cancellation).await {
            Ok((_, Some(point))) => point,
            Ok((_, None)) => {
                return Err(Carry::AfterFence(failed(
                    service,
                    format!("{to_name} holds no point of {service}'s data to move"),
                )));
            }
            Err(error) => {
                return Err(Carry::AfterFence(error.into_execution(service, &to_name)));
            }
        };
        let land = MirrorVolumeRequest {
            name: hand_over.old_volume.clone(),
            ask: MirrorAsk::Land {
                slot,
                into: hand_over.new_volume.clone(),
                origin: new_origin,
                point,
                signed: Box::new(EnsureContainerRequest {
                    want: super::start::new_want(run),
                    rule: None,
                    versions: Vec::new(),
                }),
            },
            approval: None,
        };
        if let Err(error) = client.mirror_volume(&to, land).await {
            return Err(Carry::AfterFence(call(error)));
        }
    }
    if let Some(prepare) = &hand_over.prepare
        && let Err(error) = client
            .prepare_volumes(&to, std::slice::from_ref(prepare))
            .await
    {
        return Err(Carry::AfterFence(machine_error(
            MachineAction::PrepareVolumes,
            error,
        )));
    }
    Ok(())
}

async fn keep_mirror<C: MachineOperations>(
    client: &C,
    operation: &ReplacementOperation,
    hand_over: &HandOver,
    shared: &Shared<'_>,
) -> Option<String> {
    if !hand_over.keep_mirror {
        return None;
    }
    let started = client
        .mirror_volume(
            &hand_over.from,
            MirrorVolumeRequest {
                name: hand_over.new_volume.clone(),
                ask: MirrorAsk::Start {
                    home: operation.machine_id,
                    request: format!("{}-keep", shared.plan.run()),
                },
                approval: None,
            },
        )
        .await;
    let slot = match started {
        Ok(VolumeMirrors::Started { slot }) => slot,
        Ok(_) => return None,
        Err(error) => {
            tracing::warn!(error = %ployz_core::error_chain::row(&error), "the old Server couldn't start a mirror of the moved volume");
            return None;
        }
    };
    if let Err(error) = client
        .mirror_volume(
            &operation.machine_id,
            MirrorVolumeRequest {
                name: hand_over.new_volume.clone(),
                ask: MirrorAsk::Pull {
                    to: hand_over.from,
                    slot,
                },
                approval: None,
            },
        )
        .await
    {
        tracing::warn!(error = %ployz_core::error_chain::row(&error), "the moved volume's first mirror pull didn't start");
    }
    Some(name_of(shared, hand_over.from))
}
