//! A stateful Service's move to the Server of its Mirror. Before anything changes, the
//! runner pulls the Mirror until its estimate of the gap fits the move's downtime budget,
//! or fails the Deploy. Then it stops the old copy, pulls until the Volume's newest point
//! has landed, passes the Baton to the new Server with a receipt, takes it there, lands the
//! Mirror as the new Volume and starts the new copy. Until the new copy serves, a failure
//! goes back: the new Server passes the Baton back, the old Server takes it, and the old
//! copy starts again on its own data. A run that died partway is brought back the same way
//! by the next one.

use std::time::{Duration, Instant};

use ployz_core::baton::{
    BatonAsk, BatonHandRequest, BatonHanded, BatonReceipt, Landing, MirrorAsk, MirrorVolumeRequest,
    Mount, Record, VolumeMirror, VolumeMirrors,
};
use ployz_core::deploy_steps::StepName;
use ployz_core::{
    ContainerObservation, DeployWarning, Drain, ExecutionError, HandOver, MachineAction, MachineId,
    ReplacementOperation, RpcError, ServiceName, SlotId, SnapshotGuid, VolumeOrigin,
};
use ployz_decide::move_budget::{Catch, catch};
use tokio_util::sync::CancellationToken;

use super::start::{Attempt, FailedStart, NewCopy, Row, SlotRun, Unstarted, start};
use super::stop_first::{compensate, stop_old_copy};
use super::{OperationFailure, Ran, Shared, machine_error, remove_by_id};
use crate::deploy::machine_calls::MachineOperations;
use crate::deploy::progress::Progress;

/// How often the runner asks how a pull is going.
const POLL: Duration = Duration::from_millis(500);

/// A move's catch-up, done before anything changed.
#[derive(Clone, Copy, Debug)]
pub(super) struct CaughtUp {
    pub(super) slot: SlotId,
    pub(super) estimated: Duration,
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

/// The Mirror's pulls while the old copy still serves, until the move's estimate fits its
/// budget. Refused when the new Server holds no whole point yet, or when a pull is no
/// faster than the one before and the estimate still doesn't fit.
pub(super) async fn catch_up<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    (operation, hand_over, old_volumes): (&ReplacementOperation, &HandOver, &[VolumeOrigin]),
    to_name: &str,
    cancellation: &CancellationToken,
) -> Result<CaughtUp, ExecutionError> {
    let service = &operation.spec.name;
    let step = progress.step(StepName::CatchingUp, Some(service));
    let to = operation.machine_id;
    if let Some(new) = origin_of(&operation.spec, &hand_over.new_volume) {
        let earlier = |passed: &ployz_core::baton::Passed<ployz_core::baton::MachineIds>| {
            passed.volumes.iter().any(|mount| mount.volume == new)
        };
        if let Err(why) = Box::pin(bring_home(client, hand_over.from, earlier, old_volumes)).await {
            return Err(failed(
                service,
                format!("{service}'s data couldn't come back from an earlier move: {why}"),
            ));
        }
    }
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
        VolumeMirrors::Started { .. } | VolumeMirrors::Stopped => Vec::new(),
    };
    let Some(mirror) = mirrors.into_iter().find(|mirror| mirror.to == to) else {
        return Err(failed(
            service,
            format!(
                "{to_name} holds no mirror of {service}'s volume, so it can't move there yet. Add one with `ployz volume mirror {} --to {to_name}`, then deploy again.",
                hand_over.old_volume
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
                return Ok(CaughtUp {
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
                        estimated.as_secs().max(1)
                    ),
                ));
            }
        }
    }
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

/// One pull of the Mirror, until the Volume's newest point has landed on it.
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
            VolumeMirrors::Started { .. } | VolumeMirrors::Stopped => Err(Pulled::Gone),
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

/// The Baton's point for `volume` in the Held record `machine_id` keeps, and its number.
async fn record_of<C: MachineOperations>(
    client: &C,
    machine_id: &MachineId,
    volume: VolumeOrigin,
) -> Result<Option<Record<ployz_core::baton::MachineIds>>, RpcError> {
    Ok(client
        .baton_status(machine_id)
        .await?
        .batons
        .into_iter()
        .map(|kept| kept.record)
        .find(|record| names(record).iter().any(|mount| mount.volume == volume)))
}

fn names(
    record: &Record<ployz_core::baton::MachineIds>,
) -> &[Mount<ployz_core::baton::MachineIds>] {
    match record {
        Record::Held(held) => &held.volumes,
        Record::Passing(passing) => &passing.held.volumes,
        Record::Passed(passed) => &passed.volumes,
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

/// What the move did past the old copy's stop, for the way back.
struct Handed {
    point: SnapshotGuid,
    old: VolumeOrigin,
    new: VolumeOrigin,
}

/// The move itself, from the old copy's stop to the new copy's start.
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
        Unstarted::before(failed(&service, failure)).into()
    };
    let Some(caught_up) = shared.caught_up(index) else {
        return Err(refuse(format!("{service}'s move didn't catch up first")));
    };
    let (Some(old_origin), Some(new_origin)) = (
        old.as_ref()
            .and_then(|old| origin_of(&old.resolved_spec, &hand_over.old_volume)),
        origin_of(&operation.spec, &hand_over.new_volume),
    ) else {
        return Err(refuse(format!(
            "{service}'s volumes carry no birth, so they can't move"
        )));
    };
    let Some(old) = old else {
        return Err(refuse(format!("{service} has no copy left to move from")));
    };
    let slot = caught_up.slot;
    // One more pull right before the gap, so the final one carries little.
    if let Err(error) = pull(client, hand_over, (to, slot), cancellation).await {
        return Err(Unstarted::before(error.into_execution(&service, &to_name)).into());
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
    let held_old = Some((old.resolved_spec.clone(), stopped));
    let handed = carry(
        client,
        (operation, hand_over),
        (old_origin, new_origin, slot),
        shared,
        cancellation,
    )
    .await;
    let attempt = Attempt {
        client,
        row: Some(row),
        cancellation,
    };
    let (handed, unstarted) = match handed {
        Ok(handed) => {
            let starting = progress.step(StepName::Starting, Some(&service));
            match start(&attempt, run, FailedStart::Retain).await {
                Ok(new_copy) => {
                    starting.done();
                    moving.done();
                    let mirror_on = keep_mirror(client, operation, hand_over, shared).await;
                    progress.warn(DeployWarning::Moved {
                        service: service.clone(),
                        to: to_name.clone(),
                        down_ms: u64::try_from(down.elapsed().as_millis()).unwrap_or(u64::MAX),
                        estimated_ms: u64::try_from(caught_up.estimated.as_millis())
                            .unwrap_or(u64::MAX),
                        mirror_on,
                    });
                    return Ok(Ran {
                        started: Some(new_copy),
                        held_old: held_old.map(Box::new),
                    });
                }
                Err(unstarted) => (Some(handed), unstarted),
            }
        }
        Err(Carry::Before(error)) => (None, Unstarted::before(error)),
        Err(Carry::Handed(handed, error)) => (Some(handed), Unstarted::before(error)),
        Err(Carry::Lost(error)) => {
            return Err(compensate(
                client,
                row,
                operation,
                None,
                shared,
                cancellation,
                Unstarted::before(error),
            )
            .await);
        }
    };
    let held_old = match handed {
        None => held_old,
        Some(handed) => {
            if let Some(made) = unstarted.unhealthy().and_then(NewCopy::made) {
                let _ = remove_by_id(client, &to, &made, Drain::NONE).await;
            }
            match go_back(client, operation, hand_over, &handed, shared).await {
                Ok(()) => {
                    progress.warn(DeployWarning::WentBack {
                        service: service.clone(),
                        on: name_of(shared, hand_over.from),
                        left_on: to_name.clone(),
                        volume: hand_over.new_volume.to_string(),
                        written_bytes: written(client, to, hand_over).await,
                    });
                    held_old
                }
                Err(why) => {
                    tracing::warn!(%service, %why, "a move couldn't go back");
                    let mut unstarted = unstarted;
                    unstarted.error = failed(
                        &service,
                        format!(
                            "{service} is stopped: it was handed to {to_name}, and going back failed: {why}. Deploy again once {to_name} answers."
                        ),
                    );
                    return Err(compensate(
                        client,
                        row,
                        operation,
                        None,
                        shared,
                        cancellation,
                        unstarted,
                    )
                    .await);
                }
            }
        }
    };
    Err(compensate(
        client,
        row,
        operation,
        held_old,
        shared,
        cancellation,
        unstarted,
    )
    .await)
}

enum Carry {
    /// Nothing left the old Server: the old copy starts again there.
    Before(ExecutionError),
    /// The Baton passed to the new Server: the way back passes it back first.
    Handed(Handed, ExecutionError),
    /// The old Server didn't say whether it passed the Baton on.
    Lost(ExecutionError),
}

/// After the stop: the point fixed, pulled, passed on with a receipt, taken and landed on
/// the new Server, and the new copy's Volumes prepared there.
async fn carry<C: MachineOperations>(
    client: &C,
    (operation, hand_over): (&ReplacementOperation, &HandOver),
    (old, new, slot): (VolumeOrigin, VolumeOrigin, SlotId),
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Result<Handed, Carry> {
    let service = &operation.spec.name;
    let to = operation.machine_id;
    let to_name = name_of(shared, to);
    let from_name = name_of(shared, hand_over.from);
    let held = match record_of(client, &hand_over.from, old).await {
        Ok(Some(Record::Held(held))) => held,
        Ok(Some(Record::Passing(_) | Record::Passed(_)) | None) => {
            return Err(Carry::Before(failed(
                service,
                format!(
                    "{service}'s data on {from_name} wasn't held for this deploy after its stop"
                ),
            )));
        }
        Err(error) => return Err(Carry::Before(call(error))),
    };
    let point = match pull(client, hand_over, (to, slot), cancellation).await {
        Ok((_, Some(point))) => point,
        Ok((_, None)) => {
            return Err(Carry::Before(failed(
                service,
                format!("{to_name} holds no point of {service}'s data to move"),
            )));
        }
        Err(error) => return Err(Carry::Before(error.into_execution(service, &to_name))),
    };
    let pass = BatonHandRequest {
        ask: BatonAsk::Pass {
            volume: old,
            number: held.number,
            to,
            run: shared.plan.run().clone(),
            successor: vec![Mount {
                volume: new,
                point: Some(point),
            }],
            back: false,
        },
    };
    let mut answered = client.baton_hand(&hand_over.from, pass.clone()).await;
    for _ in 0..2 {
        if answered.is_ok() {
            break;
        }
        answered = client.baton_hand(&hand_over.from, pass.clone()).await;
    }
    let receipt = match answered {
        Ok(BatonHanded::Passed { receipt }) => receipt,
        Ok(BatonHanded::Taken { .. }) => {
            return Err(Carry::Lost(failed(
                service,
                format!("{from_name} answered a pass with a take"),
            )));
        }
        Err(error) => {
            return Err(match record_of(client, &hand_over.from, old).await {
                Ok(Some(Record::Held(_))) => Carry::Before(call(error)),
                _ => Carry::Lost(failed(
                    service,
                    format!(
                        "{service} is stopped: {from_name} didn't say whether it handed {service}'s data to {to_name}: {}. Deploy again once it answers.",
                        ployz_core::error_chain::row(&error)
                    ),
                )),
            });
        }
    };
    let handed = Handed { point, old, new };
    let take = BatonHandRequest {
        ask: BatonAsk::Take {
            receipt,
            lands: vec![Landing {
                source: hand_over.old_volume.clone(),
                slot,
                into: hand_over.new_volume.clone(),
                origin: new,
                point,
            }],
        },
    };
    if let Err(error) = client.baton_hand(&to, take).await {
        return Err(Carry::Handed(handed, call(error)));
    }
    if let Some(prepare) = &hand_over.prepare
        && let Err(error) = client
            .prepare_volumes(&to, std::slice::from_ref(prepare))
            .await
    {
        return Err(Carry::Handed(
            handed,
            machine_error(MachineAction::PrepareVolumes, error),
        ));
    }
    Ok(handed)
}

/// What the new copy wrote to its Volume on `to` after the move landed it, as `to` says.
async fn written<C: MachineOperations>(
    client: &C,
    to: MachineId,
    hand_over: &HandOver,
) -> Option<u64> {
    let asked = client
        .mirror_volume(
            &to,
            MirrorVolumeRequest {
                name: hand_over.new_volume.clone(),
                ask: MirrorAsk::List,
                approval: None,
            },
        )
        .await
        .ok()?;
    match asked {
        VolumeMirrors::Mirrors { usage, .. } => usage.map(|usage| usage.written_bytes),
        VolumeMirrors::Started { .. } | VolumeMirrors::Stopped => None,
    }
}

/// The way back once the Baton passed on: the new Server takes it if it hasn't, passes it
/// back naming the old Volume at its point, and the old Server takes it.
async fn go_back<C: MachineOperations>(
    client: &C,
    operation: &ReplacementOperation,
    hand_over: &HandOver,
    handed: &Handed,
    shared: &Shared<'_>,
) -> Result<(), String> {
    let to = operation.machine_id;
    let run = shared.plan.run().clone();
    let why = |error: RpcError| ployz_core::error_chain::row(&error);
    let number = match record_of(client, &to, handed.new).await.map_err(why)? {
        Some(Record::Held(held)) => held.number,
        Some(Record::Passing(_) | Record::Passed(_)) | None => {
            let Some(receipt) = given(client, (hand_over, to), handed, &run).await? else {
                return Err("the old Server lost its receipt".to_owned());
            };
            match client
                .baton_hand(
                    &to,
                    BatonHandRequest {
                        ask: BatonAsk::Take {
                            receipt,
                            lands: Vec::new(),
                        },
                    },
                )
                .await
                .map_err(why)?
            {
                BatonHanded::Taken { number } => number,
                BatonHanded::Passed { .. } => return Err("a take answered a pass".to_owned()),
            }
        }
    };
    let back = client
        .baton_hand(
            &to,
            BatonHandRequest {
                ask: BatonAsk::Pass {
                    volume: handed.new,
                    number,
                    to: hand_over.from,
                    run,
                    successor: vec![Mount {
                        volume: handed.old,
                        point: Some(handed.point),
                    }],
                    back: true,
                },
            },
        )
        .await
        .map_err(why)?;
    let BatonHanded::Passed { receipt } = back else {
        return Err("a pass answered a take".to_owned());
    };
    client
        .baton_hand(
            &hand_over.from,
            BatonHandRequest {
                ask: BatonAsk::Take {
                    receipt,
                    lands: Vec::new(),
                },
            },
        )
        .await
        .map_err(why)?;
    Ok(())
}

/// Bring back the Baton a run that ended handed from `home` to another Server, the pass
/// `which` picks, so the copy it stopped on `home` can start again on `volumes`, its own
/// data there. Nothing to do when `home` passed no such Baton.
pub(super) async fn bring_home<C: MachineOperations>(
    client: &C,
    home: MachineId,
    which: impl Fn(&ployz_core::baton::Passed<ployz_core::baton::MachineIds>) -> bool,
    volumes: &[VolumeOrigin],
) -> Result<(), String> {
    if volumes.is_empty() {
        return Ok(());
    }
    let why = |error: RpcError| ployz_core::error_chain::row(&error);
    let Some((birth, passed)) = client
        .baton_status(&home)
        .await
        .map_err(why)?
        .batons
        .into_iter()
        .find_map(|kept| match kept.record {
            Record::Passed(passed) if which(&passed) => Some((kept.birth, passed)),
            Record::Passed(_) | Record::Held(_) | Record::Passing(_) => None,
        })
    else {
        return Ok(());
    };
    let run = &passed.run;
    let (Some(to), Some(first), Some(mine)) =
        (passed.successor, passed.volumes.first(), volumes.first())
    else {
        return Ok(());
    };
    let there = client
        .baton_status(&to)
        .await
        .map_err(why)?
        .batons
        .into_iter()
        .find(|kept| kept.birth == birth)
        .map(|kept| kept.record);
    let number = match there {
        Some(Record::Held(held)) => held.number,
        Some(Record::Passing(_) | Record::Passed(_)) | None => {
            let resent = BatonHandRequest {
                ask: BatonAsk::Pass {
                    volume: *mine,
                    number: passed.number,
                    to,
                    run: run.clone(),
                    successor: passed.volumes.clone(),
                    back: false,
                },
            };
            let BatonHanded::Passed { receipt } =
                client.baton_hand(&home, resent).await.map_err(why)?
            else {
                return Err("a pass answered a take".to_owned());
            };
            let take = BatonHandRequest {
                ask: BatonAsk::Take {
                    receipt,
                    lands: Vec::new(),
                },
            };
            match client.baton_hand(&to, take).await.map_err(why)? {
                BatonHanded::Taken { number } => number,
                BatonHanded::Passed { .. } => return Err("a take answered a pass".to_owned()),
            }
        }
    };
    let back = BatonHandRequest {
        ask: BatonAsk::Pass {
            volume: first.volume,
            number,
            to: home,
            run: run.clone(),
            successor: volumes
                .iter()
                .zip(&passed.volumes)
                .map(|(volume, landed)| Mount {
                    volume: *volume,
                    point: landed.point,
                })
                .collect(),
            back: true,
        },
    };
    let BatonHanded::Passed { receipt } = client.baton_hand(&to, back).await.map_err(why)? else {
        return Err("a pass answered a take".to_owned());
    };
    client
        .baton_hand(
            &home,
            BatonHandRequest {
                ask: BatonAsk::Take {
                    receipt,
                    lands: Vec::new(),
                },
            },
        )
        .await
        .map_err(why)?;
    Ok(())
}

/// The receipt the old Server made, which a resent pass answers again.
async fn given<C: MachineOperations>(
    client: &C,
    (hand_over, to): (&HandOver, MachineId),
    handed: &Handed,
    run: &ployz_core::DeploymentLogId,
) -> Result<Option<BatonReceipt>, String> {
    let status = client
        .baton_status(&hand_over.from)
        .await
        .map_err(|error| ployz_core::error_chain::row(&error))?;
    let Some(number) = status.batons.iter().find_map(|kept| match &kept.record {
        Record::Passed(passed) if passed.run == *run => Some(passed.number),
        Record::Passed(_) | Record::Held(_) | Record::Passing(_) => None,
    }) else {
        return Ok(None);
    };
    let pass = BatonHandRequest {
        ask: BatonAsk::Pass {
            volume: handed.old,
            number,
            to,
            run: run.clone(),
            successor: vec![Mount {
                volume: handed.new,
                point: Some(handed.point),
            }],
            back: false,
        },
    };
    match client.baton_hand(&hand_over.from, pass).await {
        Ok(BatonHanded::Passed { receipt }) => Ok(Some(receipt)),
        Ok(BatonHanded::Taken { .. }) => Ok(None),
        Err(error) => Err(ployz_core::error_chain::row(&error)),
    }
}

/// A Mirror of the new Volume on the old Server, once the move is done. A failure only
/// leaves the new Volume without one.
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
