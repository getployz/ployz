use std::time::{Duration, Instant};

use ployz_core::baton::{
    BatonHanded, BatonReceipt, Landing, MirrorAsk, Mount, Record, VolumeMirror, VolumeMirrors,
};
use ployz_core::deploy_steps::StepName;
use ployz_core::{BatonAsk, BatonHandRequest, MirrorVolumeRequest};
use ployz_core::{
    ContainerObservation, DeployWarning, ExecutionError, HandOver, MachineAction, MachineId,
    QualifiedService, ReplacementOperation, RpcError, ServiceName, SlotId, SlotKey, SnapshotGuid,
    VolumeOrigin,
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
                        estimated.as_millis().div_ceil(1000).max(1)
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

struct Handed {
    point: SnapshotGuid,
    old: VolumeOrigin,
    new: VolumeOrigin,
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
    if let Err(error) = pull(client, hand_over, (to, slot), cancellation).await {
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
    let handed = carry(
        client,
        (operation, hand_over),
        (old_origin, new_origin, slot),
        (&run, shared),
        cancellation,
    )
    .await;
    let carried_in = down.elapsed();
    let new_slot = run.slot.clone();
    let attempt = Attempt {
        client,
        row: Some(row),
        cancellation,
    };
    let (handed, unstarted) = match handed {
        Ok(handed) => {
            let starting = progress.step(StepName::Starting, Some(&service));
            match start(&attempt, run, FailedStart::Leave).await {
                Ok(new_copy) => {
                    let down = down.elapsed();
                    tracing::info!(
                        %service,
                        stop_ms = stopped_in.as_millis(),
                        carry_ms = carried_in.saturating_sub(stopped_in).as_millis(),
                        start_ms = down.saturating_sub(carried_in).as_millis(),
                        estimated_ms = caught_up.estimated.as_millis(),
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
                        shared.volume_name(&hand_over.new_volume).to_owned(),
                    );
                    let mirror_on = keep_mirror(client, operation, hand_over, shared).await;
                    progress.warn(DeployWarning::Moved {
                        service: service.clone(),
                        to: to_name.clone(),
                        down_ms: u64::try_from(down.as_millis()).unwrap_or(u64::MAX),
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
        Err(Carry::NothingLeft(error)) => (None, Unstarted::before_any_container(error)),
        Err(Carry::BatonPassed(handed, error)) => {
            (Some(handed), Unstarted::before_any_container(error))
        }
        Err(Carry::PassUnknown(error)) => {
            return Err(compensate(
                client,
                row,
                operation,
                None,
                shared,
                cancellation,
                Unstarted::before_any_container(error),
            )
            .await);
        }
    };
    let held_old = match handed {
        None => held_old,
        Some(handed) => {
            let (mut fenced, mut went_back) = (None, Err(Unwent::refused(String::new())));
            for _ in 0..2 {
                if fenced.is_none()
                    && let Err(error) =
                        super::stop_slot(client, &to, &new_slot, shared.plan.run()).await
                {
                    went_back = Err(Unwent::from_destination(&error));
                    break;
                }
                let (passed, went) = go_back(client, operation, hand_over, &handed, shared).await;
                fenced = fenced.or(passed);
                went_back = went;
                if went_back.is_ok() {
                    break;
                }
            }
            let passed_back = fenced.is_some();
            if let Some(passed_back) = fenced {
                passed_back.discard(client, &to, new_slot).await;
            }
            match went_back {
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
                Err(Unwent { why, silent }) => {
                    tracing::warn!(%service, %why, "a move couldn't go back");
                    let mut unstarted = unstarted;
                    let from_name = name_of(shared, hand_over.from);
                    unstarted.error = failed(
                        &service,
                        if silent && !passed_back {
                            format!(
                                "{service} is stopped on {from_name}: {to_name} stopped answering during the move, so Ployz can't tell if {service} is there. Deploy again once {to_name} answers, or start {service} on {from_name} by running ployz volume start-anyway {} --on {from_name} in this deploy's Project and Environment.",
                                shared.volume_name(&hand_over.new_volume)
                            )
                        } else {
                            format!(
                                "{service} is stopped: it was handed to {to_name}, and going back failed: {why}. Deploy again once {to_name} answers."
                            )
                        },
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
    NothingLeft(ExecutionError),
    BatonPassed(Handed, ExecutionError),
    PassUnknown(ExecutionError),
}

async fn carry<C: MachineOperations>(
    client: &C,
    (operation, hand_over): (&ReplacementOperation, &HandOver),
    (old, new, slot): (VolumeOrigin, VolumeOrigin, SlotId),
    (run, shared): (&SlotRun<'_>, &Shared<'_>),
    cancellation: &CancellationToken,
) -> Result<Handed, Carry> {
    let service = &operation.spec.name;
    let to = operation.machine_id;
    let to_name = name_of(shared, to);
    let from_name = name_of(shared, hand_over.from);
    let held = match record_of(client, &hand_over.from, old).await {
        Ok(Some(Record::Held(held))) => held,
        Ok(Some(Record::Passing(_) | Record::Passed(_)) | None) => {
            return Err(Carry::NothingLeft(failed(
                service,
                format!(
                    "{service}'s data on {from_name} wasn't held for this deploy after its stop"
                ),
            )));
        }
        Err(error) => return Err(Carry::NothingLeft(call(error))),
    };
    let mut pulled_again = false;
    let (point, receipt) = loop {
        let point = match pull(client, hand_over, (to, slot), cancellation).await {
            Ok((_, Some(point))) => point,
            Ok((_, None)) => {
                return Err(Carry::NothingLeft(failed(
                    service,
                    format!("{to_name} holds no point of {service}'s data to move"),
                )));
            }
            Err(error) => {
                return Err(Carry::NothingLeft(error.into_execution(service, &to_name)));
            }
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
                signed: Some(Box::new(ployz_core::EnsureContainerRequest {
                    want: super::start::new_want(run),
                    rule: None,
                    versions: Vec::new(),
                })),
            },
        };
        let mut answered = client.baton_hand(&hand_over.from, pass.clone()).await;
        for _ in 0..2 {
            if answered.is_ok() {
                break;
            }
            answered = client.baton_hand(&hand_over.from, pass.clone()).await;
        }
        match answered {
            Ok(BatonHanded::Passed { receipt }) => break (point, receipt),
            Ok(
                BatonHanded::Taken { .. }
                | BatonHanded::Retired { .. }
                | BatonHanded::Rechecked { .. },
            ) => {
                return Err(Carry::PassUnknown(failed(
                    service,
                    format!("{from_name} answered a pass with a take"),
                )));
            }
            Err(error) => match record_of(client, &hand_over.from, old).await {
                Ok(Some(Record::Held(_))) if !pulled_again => {
                    pulled_again = true;
                    tokio::select! {
                        () = cancellation.cancelled() => return Err(Carry::NothingLeft(ExecutionError::Cancelled)),
                        () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
                }
                Ok(Some(Record::Held(_))) => return Err(Carry::NothingLeft(call(error))),
                _ => {
                    return Err(Carry::PassUnknown(failed(
                        service,
                        format!(
                            "{service} is stopped: {from_name} didn't say whether it handed {service}'s data to {to_name}: {}. Deploy again once it answers.",
                            ployz_core::error_chain::row(&error)
                        ),
                    )));
                }
            },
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
        return Err(Carry::BatonPassed(handed, call(error)));
    }
    if let Some(prepare) = &hand_over.prepare
        && let Err(error) = client
            .prepare_volumes(&to, std::slice::from_ref(prepare))
            .await
    {
        return Err(Carry::BatonPassed(
            handed,
            machine_error(MachineAction::PrepareVolumes, error),
        ));
    }
    Ok(handed)
}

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

struct Unwent {
    why: String,
    silent: bool,
}

impl Unwent {
    fn refused(why: String) -> Self {
        Self { why, silent: false }
    }

    fn from_destination(error: &RpcError) -> Self {
        Self {
            why: ployz_core::error_chain::row(error),
            silent: error.target_unanswered() || error.timed_out(),
        }
    }
}

/// The new Server passed the Baton back, so its gate refuses any start in the move's slot.
struct PassedBack(());

impl PassedBack {
    async fn discard<C: MachineOperations>(self, client: &C, to: &MachineId, slot: SlotKey) {
        let _ = super::start::discard_attempt(client, to, slot).await;
    }
}

async fn go_back<C: MachineOperations>(
    client: &C,
    operation: &ReplacementOperation,
    hand_over: &HandOver,
    handed: &Handed,
    shared: &Shared<'_>,
) -> (Option<PassedBack>, Result<(), Unwent>) {
    let mut fenced = None;
    let went = async {
        let to = operation.machine_id;
        let run = shared.plan.run().clone();
        let why = |error: RpcError| Unwent::from_destination(&error);
        let number = match record_of(client, &to, handed.new).await.map_err(why)? {
            Some(Record::Held(held)) if held.owner == run && !held.served => held.number,
            Some(Record::Held(_)) => {
                return Err(Unwent::refused(format!(
                    "it ran on {} since this deploy moved it",
                    name_of(shared, to)
                )));
            }
            Some(Record::Passing(_) | Record::Passed(_)) | None => {
                if let Some(number) = passed_back(client, (hand_over, to), handed, &run)
                    .await
                    .map_err(why)?
                {
                    fenced = Some(PassedBack(()));
                    number
                } else {
                    let Some(receipt) = given(client, (hand_over, to), handed, &run)
                        .await
                        .map_err(Unwent::refused)?
                    else {
                        return Err(Unwent::refused(
                            "the old Server lost its receipt".to_owned(),
                        ));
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
                        BatonHanded::Passed { .. }
                        | BatonHanded::Retired { .. }
                        | BatonHanded::Rechecked { .. } => {
                            return Err(Unwent::refused("a take answered a pass".to_owned()));
                        }
                    }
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
                        signed: None,
                    },
                },
            )
            .await
            .map_err(why)?;
        let BatonHanded::Passed { receipt } = back else {
            return Err(Unwent::refused("a pass answered a take".to_owned()));
        };
        if receipt.receipt.successor != hand_over.from
            || receipt.receipt.volumes
                != [Mount {
                    volume: handed.old,
                    point: Some(handed.point),
                }]
        {
            return Err(Unwent::refused(
                "the new Server answered with another pass".to_owned(),
            ));
        }
        fenced = Some(PassedBack(()));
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
            .map_err(|error| Unwent::refused(ployz_core::error_chain::row(&error)))?;
        Ok(())
    }
    .await;
    (fenced, went)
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
        Some(Record::Held(held)) if held.owner == *run && !held.served => held.number,
        Some(Record::Held(_)) => {
            return Err(format!("it ran on {to} since this deploy moved it"));
        }
        Some(Record::Passed(back)) if back.successor == Some(home) && back.run == *run => {
            back.number
        }
        Some(Record::Passing(_) | Record::Passed(_)) | None => {
            let resent = BatonHandRequest {
                ask: BatonAsk::Pass {
                    volume: *mine,
                    number: passed.number,
                    to,
                    run: run.clone(),
                    successor: passed.volumes.clone(),
                    back: false,
                    signed: None,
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
                BatonHanded::Passed { .. }
                | BatonHanded::Retired { .. }
                | BatonHanded::Rechecked { .. } => {
                    return Err("a take answered a pass".to_owned());
                }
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
            signed: None,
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

/// The number of the pass back the new Server `to` already made to `home` for `handed`
/// under `run`, which the same pass asked again answers.
async fn passed_back<C: MachineOperations>(
    client: &C,
    (hand_over, to): (&HandOver, MachineId),
    handed: &Handed,
    run: &ployz_core::DeploymentLogId,
) -> Result<Option<ployz_core::baton::Number>, RpcError> {
    Ok(client
        .baton_status(&to)
        .await?
        .batons
        .into_iter()
        .find_map(|kept| match kept.record {
            Record::Passed(passed)
                if passed.run == *run
                    && passed.successor == Some(hand_over.from)
                    && passed.gave.contains(&handed.new) =>
            {
                Some(passed.number)
            }
            Record::Passed(_) | Record::Held(_) | Record::Passing(_) => None,
        }))
}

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
        Record::Passed(passed) if passed.run == *run && passed.gave.contains(&handed.old) => {
            Some(passed.number)
        }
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
            signed: None,
        },
    };
    match client.baton_hand(&hand_over.from, pass).await {
        Ok(BatonHanded::Passed { receipt }) => Ok(Some(receipt)),
        Ok(
            BatonHanded::Taken { .. } | BatonHanded::Retired { .. } | BatonHanded::Rechecked { .. },
        ) => Ok(None),
        Err(error) => Err(ployz_core::error_chain::row(&error)),
    }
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
