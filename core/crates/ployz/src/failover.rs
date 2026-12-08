use std::collections::{BTreeMap, BTreeSet};

use futures_util::{StreamExt as _, stream};
use ployz_core::{
    CopyMove, DeployIntent, DeployWarning, DockerVolumeName, MachineId, MachineObservation,
    MachineTarget, Namespace, OldWriter, OperationId, RpcError, RpcErrorCode, SealingPublicKey,
    ServiceName, SlotId, SnapshotGuid, VolumeBirth, VolumeOrigin,
    authority::{
        ConfirmationStep, ConfirmationTerms, ConfirmedMirror, ConfirmedVolume, RetireStep,
        RetireTerms, Signed, SkippedHolder, StepDigest, Timestamp,
    },
    baton::{
        BatonAsk, BatonHandRequest, BatonHanded, BatonStatus, BatonStatusRequest,
        ListSnapshotsRequest, Number, Record, ServiceBirth,
    },
    op,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::cluster::{Call, Deadline};
use crate::connect::{Client, TARGET_RPC_TIMEOUT};

const ASKED_AT_ONCE: usize = 8;

/// A Server whose Mirror of a Volume could start its Service, and what a confirmation
/// names for it: the Service birth, and the Server the Mirror copies with the last Baton
/// number its pull saw there, as that Server MACed them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct FailoverChoice {
    pub server: MachineId,
    pub server_name: String,
    /// The Volume the Mirror copies.
    pub volume: DockerVolumeName,
    pub slot: SlotId,
    /// The newest whole point the Mirror holds, which the Service starts from.
    pub point: SnapshotGuid,
    /// When it was taken: writes after it may be lost.
    pub taken_at: Timestamp,
    pub birth: ServiceBirth,
    pub skipped: SkippedHolder,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<SkippedHolder>>")]
    pub before: Vec<SkippedHolder>,
    /// Why this Mirror's Server can't take over yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub blocked: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
pub struct ConfirmedStart {
    #[ts(type = "number")]
    pub number: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct Retired {
    #[ts(type = "number")]
    pub number: u64,
    pub cleared: Vec<String>,
    pub waiting: Vec<String>,
    pub unasked: bool,
}

pub(crate) fn blocked(
    choice: &FailoverChoice,
    own: Option<&ployz_core::baton::Record<ployz_core::baton::MachineIds>>,
) -> Option<String> {
    std::iter::once(&choice.skipped)
        .chain(&choice.before)
        .any(|holder| {
            holder.machine == choice.server
                && !ployz_core::baton::past_closed(own, &choice.server, Number(holder.number))
        })
        .then(|| {
            format!(
                "an earlier start went past {}, so retire its old copy there first",
                choice.server_name
            )
        })
}

pub async fn choices(
    client: &mut Client,
    volume: &DockerVolumeName,
) -> Result<Vec<FailoverChoice>, RpcError> {
    let machines = client.machines().await.map_err(RpcError::from)?;
    let client = &*client;
    let mut found: Vec<FailoverChoice> = stream::iter(machines)
        .map(|observed| {
            offered(
                client,
                observed.machine.id,
                observed.machine.name.to_string(),
                volume,
            )
        })
        .buffer_unordered(ASKED_AT_ONCE)
        .filter_map(std::future::ready)
        .collect()
        .await;
    found.sort_by_key(|choice| std::cmp::Reverse(choice.taken_at));
    Ok(found)
}

pub(crate) async fn offered(
    client: &Client,
    id: MachineId,
    server_name: String,
    volume: &DockerVolumeName,
) -> Option<FailoverChoice> {
    let status = client
        .call_shared::<op::BatonStatus>(
            BatonStatusRequest {
                mirrors: vec![volume.clone()],
            },
            Call::once()
                .to(&MachineTarget::from(&id))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .ok()?;
    let BatonStatus {
        batons, mirrors, ..
    } = status;
    let mirrored = mirrors.into_iter().next()?;
    let newest = mirrored.newest?;
    let fenced = mirrored.fence.as_ref().is_some_and(|fence| {
        fence.baton.birth == mirrored.stamped.baton.birth && fence.baton.passed.is_some()
    });
    let baton = mirrored.stamped.baton;
    if baton.passed.is_some() || fenced {
        return None;
    }
    let holder = |machine, number: Number| SkippedHolder {
        machine,
        number: number.0,
    };
    let own = batons
        .into_iter()
        .find(|kept| kept.birth == baton.birth)
        .map(|kept| kept.record);
    let mut choice = FailoverChoice {
        server: id,
        server_name,
        volume: baton.volume,
        slot: baton.slot,
        point: newest.guid,
        taken_at: Timestamp::from_millis(
            u64::try_from(newest.created_unix_seconds)
                .unwrap_or(0)
                .saturating_mul(1000),
        )
        .ok()?,
        birth: baton.birth,
        skipped: holder(baton.home, baton.number),
        before: baton
            .skipped
            .iter()
            .map(|skipped| holder(skipped.machine, skipped.number))
            .collect(),
        blocked: None,
    };
    choice.blocked = blocked(&choice, own.as_ref());
    Some(choice)
}

pub async fn confirm(
    client: &Client,
    step: Signed<ConfirmationStep>,
) -> Result<ConfirmedStart, RpcError> {
    let target = step
        .open()
        .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?
        .target;
    match hand(
        client,
        target,
        BatonAsk::Confirm {
            step: Box::new(step),
        },
    )
    .await?
    {
        BatonHanded::Taken { number } => Ok(ConfirmedStart { number: number.0 }),
        BatonHanded::Passed { .. }
        | BatonHanded::Retired { .. }
        | BatonHanded::Rechecked { .. } => Err(RpcError::internal(
            "the target answered a confirmation with a pass",
        )),
    }
}

pub(crate) fn one_governed_volume(
    listed: &[ployz_store::VolumeListing],
    service: &ServiceName,
) -> Result<(), RpcError> {
    let governed = listed
        .iter()
        .filter(|listing| {
            matches!(
                listing.volume.storage,
                ployz_core::config::VolumeKind::Provisioned { .. }
            ) && !listing.volume.shared_writes
                && listing.mounts.iter().any(|mount| mount.service == *service)
        })
        .count();
    if governed > 1 {
        return Err(RpcError::new(
            RpcErrorCode::Conflict,
            format!(
                "{service} mounts more than one volume, and it starts somewhere else only with one. Nothing changed."
            ),
        ));
    }
    Ok(())
}

pub(crate) fn mounting<'a>(
    volume: &'a ployz_store::VolumeName,
    listed: &'a [ployz_store::VolumeListing],
) -> impl Iterator<Item = &'a ServiceName> {
    listed
        .iter()
        .filter(move |listing| {
            listing.volume.name == *volume
                || listing.restore.as_ref().is_some_and(|restore| {
                    restore.state == ployz_store::RestoreState::Pending
                        && !restore.moved
                        && restore.from.as_ref() == Some(volume)
                })
        })
        .flat_map(|listing| &listing.mounts)
        .map(|mount| &mount.service)
}

pub(crate) fn restored_as<'a>(
    listed: &'a [ployz_store::VolumeListing],
    into: &DockerVolumeName,
) -> Option<&'a ployz_store::VolumeName> {
    listed
        .iter()
        .find(|listing| {
            listing
                .restore
                .as_ref()
                .is_some_and(|restore| restore.into.as_ref() == Some(into))
        })
        .map(|listing| &listing.volume.name)
}

pub(crate) fn staged_elsewhere<'a>(
    listed: &'a [ployz_store::VolumeListing],
    volume: &ployz_store::VolumeName,
    service: &ServiceName,
    at: u64,
) -> Option<&'a ployz_store::VolumeName> {
    listed
        .iter()
        .find(|listing| {
            listing.restore.as_ref().is_some_and(|restore| {
                restore.state == ployz_store::RestoreState::Pending
                    && !restore.moved
                    && restore.from.as_ref() == Some(volume)
                    && restore.at != at
            }) && listing.mounts.iter().any(|mount| mount.service == *service)
        })
        .map(|listing| &listing.volume.name)
}

const TERMS_WINDOW_MILLIS: u64 = 10 * 60 * 1000;

pub async fn failover_terms(
    client: &Client,
    choice: &FailoverChoice,
    service: ServiceName,
    (into, birth): (&DockerVolumeName, &VolumeBirth),
    moves: &[CopyMove],
) -> Result<ConfirmationTerms, RpcError> {
    let cluster = cluster_key(client, choice.server, &choice.server_name).await?;
    let origin =
        VolumeOrigin::of(birth).map_err(|error| RpcError::invalid_argument(error.to_string()))?;
    let handing_to = handing_to(choice, &service, moves);
    terms(
        cluster,
        TermsOf {
            service,
            birth: choice.birth.clone(),
            skipped: choice.skipped.clone(),
            before: choice.before.clone(),
            handing_to,
            target: choice.server,
            volumes: vec![ConfirmedVolume {
                name: into.clone(),
                origin,
                point: choice.point,
                taken_at: choice.taken_at,
                mirror: Some(ConfirmedMirror {
                    of: choice.volume.clone(),
                    slot: choice.slot,
                }),
            }],
        },
    )
}

pub(crate) fn handing_to(
    choice: &FailoverChoice,
    service: &ServiceName,
    moves: &[CopyMove],
) -> Option<SkippedHolder> {
    moves
        .iter()
        .find(|moving| {
            moving.service == *service
                && moving.from == choice.skipped.machine
                && moving.to != choice.server
        })
        .map(|moving| SkippedHolder {
            machine: moving.to,
            number: choice.skipped.number.saturating_add(1),
        })
}

pub async fn start_anyway_terms(
    client: &Client,
    server: MachineId,
    volumes: &[DockerVolumeName],
) -> Result<ConfirmationTerms, RpcError> {
    let target = MachineTarget::from(&server);
    let ask = || {
        Call::once()
            .to(&target)
            .within(Deadline::Target(TARGET_RPC_TIMEOUT))
    };
    let status = client
        .call_shared::<op::BatonStatus>(BatonStatusRequest::default(), ask())
        .await
        .map_err(crate::connect::rpc_error)?;
    let mut listed = Vec::with_capacity(volumes.len());
    let mut origins = Vec::with_capacity(volumes.len());
    for volume in volumes {
        let mut points: Vec<(SnapshotGuid, i64)> = client
            .call_shared::<op::ListSnapshots>(
                ListSnapshotsRequest {
                    name: volume.clone(),
                },
                ask(),
            )
            .await
            .map_err(crate::connect::rpc_error)?
            .snapshots
            .into_iter()
            .map(|listed| (listed.guid, listed.created_unix_seconds))
            .collect();
        let inspected = client
            .call_shared::<op::InspectVolumeCopy>(
                ployz_core::InspectVolumeCopyRequest {
                    name: volume.clone(),
                    prove: false,
                },
                ask(),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        if let Some(ployz_core::VolumeCopy::Root { origin, newest, .. }) = inspected.copy {
            if let Some(newest) = newest {
                points.push((newest.guid, newest.created_unix_seconds));
            }
            if let Some(origin) = origin {
                origins.push((origin, volume));
            }
        }
        listed.push((volume, points));
    }
    let not_handed = || {
        RpcError::new(
            RpcErrorCode::Conflict,
            "This Server didn't hand a Service on these volumes to another Server, so there is nothing to start anyway.",
        )
    };
    let handed = status.batons.iter().find_map(|kept| {
        let Record::Passed(passed) = &kept.record else {
            return None;
        };
        let successor = passed.successor?;
        let confirmed = given_on(passed, &listed)?;
        Some((kept.birth.clone(), passed.clone(), successor, confirmed))
    });
    let Some((birth, passed, successor, confirmed)) = handed else {
        let requested: BTreeSet<VolumeOrigin> = origins.iter().map(|(origin, _)| *origin).collect();
        let retired_records: Vec<_> = status
            .batons
            .into_iter()
            .filter_map(|kept| match kept.record {
                Record::Passed(passed) if passed.successor.is_none() && !passed.gave.is_empty() => {
                    Some((kept.birth, passed))
                }
                Record::Held(_) | Record::Passing(_) | Record::Passed(_) => None,
            })
            .collect();
        let (birth, retired) = retired_records
            .iter()
            .find(|(_, passed)| passed.gave.iter().copied().collect::<BTreeSet<_>>() == requested)
            .or_else(|| retired_records.first())
            .cloned()
            .ok_or_else(not_handed)?;
        let (holder, failover) = retired_failover(client, server, &birth)
            .await?
            .ok_or_else(|| {
                RpcError::new(
                    RpcErrorCode::Conflict,
                    "This Server's copy was retired, and the failover that went past it isn't. Retire the failover first, then start anyway again.",
                )
            })?;
        let confirmed = retired_on(&retired, &listed, &origins).ok_or_else(|| {
            RpcError::new(
                RpcErrorCode::Conflict,
                "This Server has no snapshot of these volumes to start from. Take one, then start anyway again.",
            )
        })?;
        let service = retired.service.clone().ok_or_else(not_handed)?;
        let cluster = cluster_key(client, server, "This Server").await?;
        return terms(
            cluster,
            TermsOf {
                service: service.name,
                birth,
                skipped: SkippedHolder {
                    machine: holder,
                    number: failover.number.0,
                },
                before: failover
                    .skipped
                    .iter()
                    .map(|skipped| SkippedHolder {
                        machine: skipped.machine,
                        number: skipped.number.0,
                    })
                    .collect(),
                handing_to: None,
                target: server,
                volumes: confirmed,
            },
        );
    };
    let service = passed.service.clone().ok_or_else(not_handed)?;
    let cluster = cluster_key(client, server, "This Server").await?;
    terms(
        cluster,
        TermsOf {
            service: service.name,
            birth,
            skipped: SkippedHolder {
                machine: successor,
                number: passed.number.next().0,
            },
            before: passed
                .skipped
                .iter()
                .map(|skipped| SkippedHolder {
                    machine: skipped.machine,
                    number: skipped.number.0,
                })
                .collect(),
            handing_to: None,
            target: server,
            volumes: confirmed,
        },
    )
}

async fn retired_failover(
    client: &Client,
    server: MachineId,
    birth: &ServiceBirth,
) -> Result<
    Option<(
        MachineId,
        ployz_core::baton::Passed<ployz_core::baton::MachineIds>,
    )>,
    RpcError,
> {
    let machines = client.clone().machines().await.map_err(RpcError::from)?;
    let statuses = futures_util::future::join_all(
        machines
            .iter()
            .map(|observed| observed.machine.id)
            .filter(|id| *id != server)
            .map(|id| async move {
                let status = client
                    .call_shared::<op::BatonStatus>(
                        BatonStatusRequest::default(),
                        Call::once()
                            .to(&MachineTarget::from(&id))
                            .within(Deadline::Target(OLD_COPY_READ)),
                    )
                    .await
                    .ok();
                (id, status)
            }),
    )
    .await;
    Ok(statuses.into_iter().find_map(|(id, status)| {
        status?
            .batons
            .into_iter()
            .find_map(|kept| match kept.record {
                Record::Passed(passed)
                    if kept.birth == *birth
                        && passed.successor.is_none()
                        && passed.branch.is_some()
                        && passed.never_started
                        && ployz_decide::baton::last_writer(&passed.skipped, &server) =>
                {
                    Some((id, passed))
                }
                Record::Held(_) | Record::Passing(_) | Record::Passed(_) => None,
            })
    }))
}

fn retired_on(
    retired: &ployz_core::baton::Passed<ployz_core::baton::MachineIds>,
    listed: &[(&DockerVolumeName, Vec<(SnapshotGuid, i64)>)],
    origins: &[(ployz_core::VolumeOrigin, &DockerVolumeName)],
) -> Option<Vec<ConfirmedVolume>> {
    if retired.gave.len() != listed.len() {
        return None;
    }
    retired
        .gave
        .iter()
        .map(|origin| {
            let name = origins
                .iter()
                .find_map(|(held, name)| (held == origin).then_some(*name))?;
            let (point, created) = listed
                .iter()
                .find(|(listed, _)| *listed == name)?
                .1
                .iter()
                .max_by_key(|(_, created)| *created)
                .copied()?;
            Some(ConfirmedVolume {
                name: name.clone(),
                origin: *origin,
                point,
                taken_at: Timestamp::from_millis(
                    u64::try_from(created).unwrap_or(0).saturating_mul(1000),
                )
                .ok()?,
                mirror: None,
            })
        })
        .collect()
}

fn given_on(
    passed: &ployz_core::baton::Passed<ployz_core::baton::MachineIds>,
    listed: &[(&DockerVolumeName, Vec<(SnapshotGuid, i64)>)],
) -> Option<Vec<ConfirmedVolume>> {
    if passed.gave.len() != listed.len() || passed.volumes.len() != listed.len() {
        return None;
    }
    passed
        .gave
        .iter()
        .zip(&passed.volumes)
        .map(|(origin, given)| {
            let point = given.point?;
            let (name, created) = listed.iter().find_map(|(name, points)| {
                points
                    .iter()
                    .find(|(guid, _)| *guid == point)
                    .map(|(_, created)| (*name, *created))
            })?;
            Some(ConfirmedVolume {
                name: name.clone(),
                origin: *origin,
                point,
                taken_at: Timestamp::from_millis(
                    u64::try_from(created).unwrap_or(0).saturating_mul(1000),
                )
                .ok()?,
                mirror: None,
            })
        })
        .collect()
}

pub async fn retire_terms(
    client: &Client,
    server: MachineId,
    birth: ServiceBirth,
    (number, branch): (u64, Option<StepDigest>),
    never_started: bool,
) -> Result<RetireTerms, RpcError> {
    let cluster = cluster_key(client, server, "This Server").await?;
    let issued_at = Timestamp::now();
    Ok(RetireTerms {
        cluster,
        namespace: birth.namespace.clone(),
        machine: server,
        birth,
        number,
        branch,
        never_started,
        operation: OperationId::parse(uuid::Uuid::new_v4().simple().to_string())
            .map_err(|error| RpcError::internal(error.to_string()))?,
        issued_at,
        expires_at: issued_at.plus(TERMS_WINDOW_MILLIS),
    })
}

struct TermsOf {
    service: ServiceName,
    birth: ServiceBirth,
    skipped: SkippedHolder,
    before: Vec<SkippedHolder>,
    handing_to: Option<SkippedHolder>,
    target: MachineId,
    volumes: Vec<ConfirmedVolume>,
}

fn terms(cluster: SealingPublicKey, of: TermsOf) -> Result<ConfirmationTerms, RpcError> {
    let issued_at = Timestamp::now();
    Ok(ConfirmationTerms {
        cluster,
        namespace: of.birth.namespace.clone(),
        service: of.service,
        birth: of.birth,
        skipped: of.skipped,
        before: of.before,
        handing_to: of.handing_to,
        target: of.target,
        volumes: of.volumes,
        operation: OperationId::parse(uuid::Uuid::new_v4().simple().to_string())
            .map_err(|error| RpcError::internal(error.to_string()))?,
        issued_at,
        expires_at: issued_at.plus(TERMS_WINDOW_MILLIS),
    })
}

pub async fn cluster_of(
    client: &Client,
    machines: &[ployz_core::MachineObservation],
) -> Result<SealingPublicKey, RpcError> {
    stream::iter(machines)
        .map(|observed| cluster_key(client, observed.machine.id, observed.machine.name.as_str()))
        .buffer_unordered(ASKED_AT_ONCE)
        .filter_map(|key| std::future::ready(key.ok()))
        .next()
        .await
        .ok_or_else(|| {
            RpcError::new(
                RpcErrorCode::Unavailable,
                "No Server of this Cluster answered, so nothing was sent.",
            )
        })
}

async fn cluster_key(
    client: &Client,
    server: MachineId,
    name: &str,
) -> Result<SealingPublicKey, RpcError> {
    client
        .call_shared::<op::Inspect>(
            ployz_core::InspectRequest::default(),
            Call::once()
                .to(&MachineTarget::from(&server))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)?
        .sealing
        .and_then(ployz_core::Sealing::held_key)
        .ok_or_else(|| {
            RpcError::new(
                RpcErrorCode::Unavailable,
                format!("{name} holds no Cluster key yet, so it can't sign for the service."),
            )
        })
}

pub async fn retire(client: &Client, step: Signed<RetireStep>) -> Result<Retired, RpcError> {
    let body = step
        .open()
        .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?;
    let machine = body.machine;
    let machines = client.clone().machines().await.map_err(RpcError::from)?;
    let warnings = old_copies_on(client, &machines, &body.namespace).await;
    if let Some(failover) =
        unstarted_failovers(&warnings, machine).find(|failover| *failover.birth == body.birth)
    {
        return Err(RpcError::new(
            RpcErrorCode::Conflict,
            keep_old_writer(&failover),
        ));
    }
    match hand(
        client,
        machine,
        BatonAsk::Retire {
            step: Box::new(step),
        },
    )
    .await?
    {
        BatonHanded::Retired { number } => {
            let rechecked = if body.never_started {
                recheck_listed(client, &machines, machine, &body.birth).await
            } else {
                Some((Vec::new(), Vec::new()))
            };
            let unasked = rechecked.is_none();
            let (cleared, waiting) = rechecked.unwrap_or_default();
            Ok(Retired {
                number: number.0,
                cleared,
                waiting,
                unasked,
            })
        }
        BatonHanded::Passed { .. } | BatonHanded::Taken { .. } | BatonHanded::Rechecked { .. } => {
            Err(RpcError::internal(
                "the Server answered a Retire with another step",
            ))
        }
    }
}

async fn recheck_listed(
    client: &Client,
    machines: &[MachineObservation],
    retired: MachineId,
    birth: &ServiceBirth,
) -> Option<(Vec<String>, Vec<String>)> {
    let listed: Vec<MachineId> = client
        .call_shared::<op::BatonStatus>(
            BatonStatusRequest::default(),
            Call::once()
                .to(&MachineTarget::from(&retired))
                .within(Deadline::Target(OLD_COPY_READ)),
        )
        .await
        .ok()
        .and_then(|status| {
            status
                .batons
                .into_iter()
                .find(|kept| kept.birth == *birth)
                .map(|kept| {
                    let skipped = match &kept.record {
                        Record::Held(held) => &held.skipped,
                        Record::Passing(passing) => &passing.held.skipped,
                        Record::Passed(passed) => &passed.skipped,
                    };
                    skipped.iter().map(|holder| holder.machine).collect()
                })
        })?;
    let name = |id: MachineId| {
        machines
            .iter()
            .find(|observed| observed.machine.id == id)
            .map_or_else(
                || id.to_string(),
                |observed| observed.machine.name.to_string(),
            )
    };
    let (mut cleared, mut waiting) = (Vec::new(), Vec::new());
    for machine in listed {
        match hand(
            client,
            machine,
            BatonAsk::Recheck {
                birth: birth.clone(),
            },
        )
        .await
        {
            Ok(BatonHanded::Rechecked { left: 0 }) => cleared.push(name(machine)),
            _ => waiting.push(name(machine)),
        }
    }
    Some((cleared, waiting))
}

pub(crate) fn keep_old_writer(failover: &UnstartedFailover<'_>) -> String {
    let (service, on, writer) = (failover.service, failover.on, &failover.writer.on);
    if failover.writer.retired {
        format!(
            "{service}'s failover to {on} never started, and its copy on {writer} was retired. Retire the failover on {on}, then start {service} on {writer} with ployz volume start-anyway."
        )
    } else if failover.writer.running {
        format!(
            "{service} still runs on {writer}, and its failover to {on} never started. Retire the failover on {on} instead to keep {service} on {writer}."
        )
    } else {
        format!(
            "{service}'s failover to {on} never started, so {writer} holds its newest data. Retire the failover on {on} instead, then deploy to start {service} on {writer} again."
        )
    }
}

pub(crate) struct UnstartedFailover<'a> {
    pub(crate) service: &'a ServiceName,
    pub(crate) birth: &'a ServiceBirth,
    pub(crate) on: &'a str,
    pub(crate) writer: &'a OldWriter,
}

pub(crate) fn unstarted_failovers(
    warnings: &[DeployWarning],
    writer: MachineId,
) -> impl Iterator<Item = UnstartedFailover<'_>> {
    warnings.iter().filter_map(move |warning| {
        if let DeployWarning::OldCopy {
            service,
            on,
            birth,
            old_writer: Some(old_writer),
            ..
        } = warning
            && old_writer.machine_id == writer
        {
            Some(UnstartedFailover {
                service,
                birth,
                on: on.as_str(),
                writer: old_writer,
            })
        } else {
            None
        }
    })
}

const OLD_COPY_READ: std::time::Duration = std::time::Duration::from_secs(3);

pub(crate) fn may_have_batons(intent: &DeployIntent) -> bool {
    !intent.deployed_volumes.is_empty()
        || intent.target.iter().any(|spec| {
            spec.volume_graph()
                .mounted_volumes()
                .any(|volume| volume.source.managed_docker_volume_name().is_some())
        })
}

type Seen = BTreeMap<MachineId, (String, Option<BatonStatus>)>;

pub(crate) async fn old_copies(
    client: &Client,
    machines: &[MachineObservation],
    intent: &DeployIntent,
) -> (
    Vec<DeployWarning>,
    BTreeMap<ServiceName, crate::deploy::FailoverHold>,
) {
    if !may_have_batons(intent) {
        return (Vec::new(), BTreeMap::new());
    }
    let seen = seen_on(client, machines).await;
    let warnings = old_copies_in(&seen, &intent.namespace);
    let mut holds = dropped_failovers(&seen, &intent.namespace);
    holds.extend(failover_holds(&warnings));
    (warnings, holds)
}

pub(crate) async fn old_copies_on(
    client: &Client,
    machines: &[MachineObservation],
    namespace: &Namespace,
) -> Vec<DeployWarning> {
    old_copies_in(&seen_on(client, machines).await, namespace)
}

async fn seen_on(client: &Client, machines: &[MachineObservation]) -> Seen {
    let asked: Vec<(MachineId, String)> = machines
        .iter()
        .map(|observed| (observed.machine.id, observed.machine.name.to_string()))
        .collect();
    futures_util::future::join_all(asked.into_iter().map(|(id, name)| async move {
        let batons = client
            .call_shared::<op::BatonStatus>(
                BatonStatusRequest::default(),
                Call::once()
                    .to(&MachineTarget::from(&id))
                    .within(Deadline::Target(OLD_COPY_READ)),
            )
            .await
            .ok();
        (id, (name, batons))
    }))
    .await
    .into_iter()
    .collect()
}

pub(crate) struct FailoverLine {
    pub(crate) dropped: bool,
    pub(crate) origins: Vec<VolumeOrigin>,
}

pub(crate) async fn failover_line_on(
    client: &Client,
    server: MachineId,
    service: &ServiceName,
    namespace: &Namespace,
) -> Option<FailoverLine> {
    let status = client
        .call_shared::<op::BatonStatus>(
            BatonStatusRequest::default(),
            Call::once()
                .to(&MachineTarget::from(&server))
                .within(Deadline::Target(OLD_COPY_READ)),
        )
        .await
        .ok()?;
    status
        .batons
        .iter()
        .filter(|kept| kept.birth.namespace == *namespace)
        .find_map(|kept| failover_line(&kept.record, service))
}

pub(crate) fn failover_line(
    record: &Record<ployz_core::baton::MachineIds>,
    service: &ServiceName,
) -> Option<FailoverLine> {
    match record {
        Record::Held(held)
            if held.never_started
                && held.branch.is_some()
                && held
                    .service
                    .as_ref()
                    .is_some_and(|named| named.name == *service) =>
        {
            Some(FailoverLine {
                dropped: false,
                origins: held.volumes.iter().map(|mount| mount.volume).collect(),
            })
        }
        Record::Passed(passed)
            if passed.never_started
                && passed.successor.is_none()
                && passed.branch.is_some()
                && passed
                    .service
                    .as_ref()
                    .is_some_and(|named| named.name == *service) =>
        {
            Some(FailoverLine {
                dropped: true,
                origins: passed.gave.clone(),
            })
        }
        Record::Held(_) | Record::Passing(_) | Record::Passed(_) => None,
    }
}

pub(crate) fn dropped_failovers(
    seen: &Seen,
    namespace: &Namespace,
) -> BTreeMap<ServiceName, crate::deploy::FailoverHold> {
    let mut holds = BTreeMap::new();
    for (holder, holder_name, kept) in seen
        .iter()
        .filter_map(|(id, (name, status))| Some((*id, name, status.as_ref()?)))
        .flat_map(|(id, name, status)| status.batons.iter().map(move |kept| (id, name, kept)))
        .filter(|(_, _, kept)| kept.birth.namespace == *namespace)
    {
        let Record::Passed(passed) = &kept.record else {
            continue;
        };
        let Some(service) = &passed.service else {
            continue;
        };
        if !passed.never_started || passed.successor.is_some() || passed.branch.is_none() {
            continue;
        }
        for listed in &passed.skipped {
            let writer = listed.machine;
            let Some((writer_name, Some(there))) = seen.get(&writer) else {
                continue;
            };
            let wrote = there.batons.iter().any(|old| {
                old.birth == kept.birth
                    && matches!(&old.record, Record::Held(old) if old.branch != passed.branch && (old.served || !old.started.is_empty()))
            });
            if wrote && ployz_decide::baton::last_writer(&passed.skipped, &writer) {
                holds.insert(
                    service.name.clone(),
                    crate::deploy::FailoverHold {
                        writer: writer_name.clone(),
                        on: holder_name.clone(),
                        on_id: holder,
                        running: there.running.contains(&kept.birth),
                        dropped: true,
                        origins: passed.gave.clone(),
                    },
                );
            }
        }
    }
    holds
}

pub(crate) fn failover_holds(
    warnings: &[DeployWarning],
) -> BTreeMap<ServiceName, crate::deploy::FailoverHold> {
    warnings
        .iter()
        .filter_map(|warning| {
            let DeployWarning::OldCopy {
                service,
                on,
                machine_id,
                old_writer:
                    Some(OldWriter {
                        on: writer,
                        running: true,
                        retired: false,
                        ..
                    }),
                ..
            } = warning
            else {
                return None;
            };
            Some((
                service.clone(),
                crate::deploy::FailoverHold {
                    writer: writer.clone(),
                    on: on.clone(),
                    on_id: *machine_id,
                    running: true,
                    dropped: false,
                    origins: Vec::new(),
                },
            ))
        })
        .collect()
}

pub(crate) fn old_copies_in(
    seen: &BTreeMap<MachineId, (String, Option<BatonStatus>)>,
    namespace: &Namespace,
) -> Vec<DeployWarning> {
    let mut found: Vec<DeployWarning> = Vec::new();
    for (holder, holder_name, kept) in seen
        .iter()
        .filter_map(|(id, (name, status))| Some((*id, name, status.as_ref()?)))
        .flat_map(|(id, name, status)| status.batons.iter().map(move |kept| (id, name, kept)))
        .filter(|(_, _, kept)| kept.birth.namespace == *namespace)
    {
        let Record::Held(held) = &kept.record else {
            continue;
        };
        let (Some(branch), Some(service)) = (&held.branch, &held.service) else {
            continue;
        };
        let never_started = held.never_started;
        for skipped in &held.skipped {
            let (mut at, mut number) = (skipped.machine, skipped.number);
            for _ in 0..=seen.len() {
                let Some((name, batons)) = seen.get(&at) else {
                    break;
                };
                let warning =
                    |number: Number, branch, unanswered, held_back| DeployWarning::OldCopy {
                        service: service.name.clone(),
                        on: name.clone(),
                        machine_id: at,
                        birth: kept.birth.clone(),
                        number: number.0,
                        branch,
                        unanswered,
                        held_back,
                        old_writer: None,
                    };
                let Some(status) = batons else {
                    found.push(warning(number, None, true, false));
                    break;
                };
                let held_back = status.held_back.contains(&kept.birth);
                let Some(there) = status.batons.iter().find(|there| there.birth == kept.birth)
                else {
                    break;
                };
                if never_started
                    && ployz_decide::baton::last_writer(&held.skipped, &at)
                    && matches!(&there.record, Record::Passed(retired) if retired.successor.is_none())
                {
                    found.push(failover_of(
                        &service.name,
                        (holder, holder_name),
                        kept,
                        held,
                        OldWriter {
                            on: name.clone(),
                            machine_id: at,
                            running: false,
                            retired: true,
                        },
                    ));
                    break;
                }
                if there.record.branch() == Some(branch)
                    || ployz_core::baton::past_closed(Some(&there.record), &at, number)
                {
                    break;
                }
                match &there.record {
                    Record::Held(old)
                        if never_started && (old.served || !old.started.is_empty()) =>
                    {
                        found.push(failover_of(
                            &service.name,
                            (holder, holder_name),
                            kept,
                            held,
                            OldWriter {
                                on: name.clone(),
                                machine_id: at,
                                running: status.running.contains(&kept.birth),
                                retired: false,
                            },
                        ));
                    }
                    Record::Held(old) => {
                        found.push(warning(old.number, old.branch, false, held_back));
                    }
                    Record::Passing(passing) => {
                        found.push(warning(
                            passing.held.number,
                            passing.held.branch,
                            false,
                            held_back,
                        ));
                    }
                    Record::Passed(passed) => {
                        if let Some(next) = passed.successor {
                            (at, number) = (next, passed.number.next());
                            continue;
                        }
                    }
                }
                break;
            }
        }
    }
    found.dedup();
    found
}

fn failover_of(
    service: &ServiceName,
    (holder, holder_name): (MachineId, &String),
    kept: &ployz_core::baton::KeptBaton,
    held: &ployz_core::baton::Held<ployz_core::baton::MachineIds>,
    old_writer: OldWriter,
) -> DeployWarning {
    DeployWarning::OldCopy {
        service: service.clone(),
        on: holder_name.clone(),
        machine_id: holder,
        birth: kept.birth.clone(),
        number: held.number.0,
        branch: held.branch,
        unanswered: false,
        held_back: false,
        old_writer: Some(old_writer),
    }
}

async fn hand(client: &Client, machine: MachineId, ask: BatonAsk) -> Result<BatonHanded, RpcError> {
    client
        .call_shared::<op::BatonHand>(
            BatonHandRequest { ask },
            Call::once()
                .to(&MachineTarget::from(&machine))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)
}

#[cfg(test)]
#[path = "failover_tests.rs"]
mod tests;
