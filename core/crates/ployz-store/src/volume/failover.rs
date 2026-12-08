use ployz_core::{
    MachineId, RpcError, VolumeOrigin,
    authority::{ConfirmationStep, GrantVolume, Signed},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use super::{VolumeSummary, birth, summary};
use crate::Actor;
use crate::SettingPath;
use crate::Trusted;
use crate::error;
use crate::id::EnvironmentId;
use crate::id::VolumeName;
use crate::scope::{self, EnvironmentRef, EnvironmentSummary};
use crate::storage::Tx;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecordFailover {
    #[serde(default)]
    pub environment: EnvironmentRef,
    #[ts(as = "ployz_core::authority::Signed<ployz_core::authority::ConfirmationStep>")]
    pub step: Signed<ConfirmationStep>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct FailoverRecorded {
    pub environment: EnvironmentSummary,
    pub volumes: Vec<VolumeSummary>,
}

pub(crate) fn record_failover(
    tx: &mut dyn Tx,
    who: &Actor,
    record: &RecordFailover,
    _trusted: &Trusted,
) -> Result<FailoverRecorded, RpcError> {
    let environment = scope::lock(tx, who, &record.environment)?;
    let step =
        ployz_core::authority::confirmation::open_listed(&record.step).map_err(|refusal| {
            error::invalid(
                format!("The failover isn't a step of the approval it rides in: {refusal}."),
                json!({}),
            )
        })?;
    let namespace = crate::deployment::namespace(tx, who, &environment.summary)?;
    if step.namespace != namespace {
        return Err(error::invalid(
            "The failover was approved for another environment. Approve again.",
            json!({}),
        ));
    }
    let physical =
        |resource: &str| birth::declared(resource).map(|declared| namespace.volume_name(&declared));
    let born = birth::born(tx, &environment.summary.id)?;
    let applied =
        crate::deployment::deployed_volumes(tx, &environment.summary.id, &environment.working)?;
    let mut recorded = Vec::new();
    for confirmed in &step.volumes {
        let Some(mirror) = &confirmed.mirror else {
            continue;
        };
        let volume = environment
            .working
            .volumes
            .iter()
            .find(|volume| physical(&volume.resource_id).ok().as_ref() == Some(&confirmed.name))
            .ok_or_else(|| {
                error::not_found(
                    format!("{} isn't a volume this environment saved.", confirmed.name),
                    json!({ "volume": confirmed.name }),
                )
            })?;
        let mounted = environment
            .service(&step.service)?
            .volume_attachments
            .iter()
            .any(|mount| mount.volume_resource_id == volume.resource_id);
        if !mounted {
            return Err(error::invalid(
                format!(
                    "{} doesn't mount {}, so failing over into it wouldn't start it. Fail over again.",
                    step.service, volume.name
                ),
                json!({ "volume": volume.name }),
            ));
        }
        let staged = volume.restored_from.as_ref().and_then(|from| {
            let source = environment
                .working
                .volumes
                .iter()
                .find(|source| source.resource_id == from.volume)?;
            let fills = from.moved.is_none()
                && from.at.checked_mul(1000) == Some(confirmed.taken_at.as_millis())
                && physical(&source.resource_id).ok().as_ref() == Some(&mirror.of);
            from.birth
                .clone()
                .filter(|birth| fills && VolumeOrigin::of(birth).ok() == Some(confirmed.origin))
        });
        let Some(staged) = staged else {
            return Err(error::invalid(
                format!(
                    "The failover into {} isn't the one this environment staged. Fail over again.",
                    volume.name
                ),
                json!({ "volume": volume.name }),
            ));
        };
        match born.get(&volume.resource_id) {
            Some(birth) if *birth == staged => {}
            Some(_) => {
                return Err(error::conflict(
                    format!(
                        "Another approval already made {} a new volume. Fail over again.",
                        volume.name
                    ),
                    json!({ "volume": volume.name }),
                ));
            }
            None if applied.contains(&volume.resource_id) => {
                return Err(error::invalid(
                    format!(
                        "{} already holds data, so a failover can't land in it. Fail over again.",
                        volume.name
                    ),
                    json!({ "volume": volume.name }),
                ));
            }
            None => birth::insert(tx, &environment.summary.id, &volume.resource_id, &staged)?,
        }
        place(
            tx,
            &environment.summary.id,
            &volume.resource_id,
            step.target,
        )?;
        recorded.push(summary(volume)?);
    }
    if recorded.is_empty() {
        return Err(error::invalid(
            "The failover lands no volume from a mirror, so there is nothing to record.",
            json!({}),
        ));
    }
    Ok(FailoverRecorded {
        environment: environment.summary.clone(),
        volumes: recorded,
    })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecordStartAnyway {
    #[serde(default)]
    pub environment: EnvironmentRef,
    #[ts(as = "ployz_core::authority::Signed<ployz_core::authority::ConfirmationStep>")]
    pub step: Signed<ConfirmationStep>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct StartAnywayRecorded {
    pub environment: EnvironmentSummary,
    pub volumes: Vec<VolumeSummary>,
    pub staged: Vec<SettingPath>,
    /// Each move's Volume it took the Service's mount back from; none for a Volume the
    /// Service already mounted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<Remounted>>")]
    pub remounted: Vec<Remounted>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Remounted {
    pub from: GrantVolume,
    pub from_name: VolumeName,
    pub to: GrantVolume,
    pub to_name: VolumeName,
}

pub(crate) fn record_start_anyway(
    tx: &mut dyn Tx,
    who: &Actor,
    record: &RecordStartAnyway,
    trusted: &Trusted,
) -> Result<StartAnywayRecorded, RpcError> {
    let environment = scope::lock(tx, who, &record.environment)?;
    let step =
        ployz_core::authority::confirmation::open_listed(&record.step).map_err(|refusal| {
            error::invalid(
                format!("The Start anyway isn't a step of the approval it rides in: {refusal}."),
                json!({}),
            )
        })?;
    let namespace = crate::deployment::namespace(tx, who, &environment.summary)?;
    if step.namespace != namespace {
        return Err(error::invalid(
            "The Start anyway was approved for another environment. Approve again.",
            json!({}),
        ));
    }
    if step.volumes.is_empty() || step.volumes.iter().any(|volume| volume.mirror.is_some()) {
        return Err(error::invalid(
            "That approval starts a service from a mirror, so it's a failover, not a Start anyway.",
            json!({}),
        ));
    }
    let physical =
        |resource: &str| birth::declared(resource).map(|declared| namespace.volume_name(&declared));
    let born = birth::born(tx, &environment.summary.id)?;
    let service = environment.service(&step.service)?;
    let mut changes = Vec::new();
    let mut kept = Vec::new();
    let mut remounted = Vec::new();
    for confirmed in &step.volumes {
        let old = environment
            .working
            .volumes
            .iter()
            .find(|volume| physical(&volume.resource_id).ok().as_ref() == Some(&confirmed.name))
            .ok_or_else(|| {
                error::not_found(
                    format!("{} isn't a volume this environment saved.", confirmed.name),
                    json!({ "volume": confirmed.name }),
                )
            })?;
        let origin = match born.get(&old.resource_id) {
            Some(birth) => VolumeOrigin::of(birth).ok(),
            None => Some(VolumeOrigin::legacy(&confirmed.name)),
        };
        if origin != Some(confirmed.origin) {
            return Err(error::invalid(
                format!(
                    "The Start anyway names other data than {} holds. Start anyway again.",
                    old.name
                ),
                json!({ "volume": old.name }),
            ));
        }
        let mounted = |volume: &str| {
            service
                .volume_attachments
                .iter()
                .find(|mount| mount.volume_resource_id == volume)
                .map(|mount| mount.mount_path.clone())
        };
        let moves = environment.working.volumes.iter().filter(|volume| {
            volume
                .restored_from
                .as_ref()
                .is_some_and(|from| from.volume == old.resource_id && from.moved.is_some())
        });
        let mut back = None;
        let mut displaced = Vec::new();
        for moved in moves {
            if let Some(path) = mounted(&moved.resource_id) {
                changes.push(crate::settings::edit::Change::Unset {
                    path: SettingPath::parse(&format!("{}.mounts.{}", step.service, moved.name))?,
                });
                back = Some(path);
                displaced.push(moved);
            }
        }
        match (back, mounted(&old.resource_id)) {
            (Some(path), None) => {
                changes.push(crate::settings::edit::Change::Set {
                    path: SettingPath::parse(&format!("{}.mounts.{}", step.service, old.name))?,
                    value: json!(path),
                });
                for moved in displaced {
                    let name = physical(&moved.resource_id)?;
                    remounted.push(Remounted {
                        from: GrantVolume {
                            origin: VolumeOrigin::expected(born.get(&moved.resource_id), &name)
                                .map_err(|error| error::internal(error.to_string()))?,
                            name,
                        },
                        from_name: summary(moved)?.name,
                        to: GrantVolume {
                            origin: confirmed.origin,
                            name: confirmed.name.clone(),
                        },
                        to_name: summary(old)?.name,
                    });
                }
            }
            (_, Some(_)) => {}
            (None, None) => {
                return Err(error::invalid(
                    format!(
                        "{} mounts neither {} nor a move of it, so there is nothing to start anyway.",
                        step.service, old.name
                    ),
                    json!({ "volume": old.name }),
                ));
            }
        }
        kept.push(old.clone());
    }
    let environment_id = environment.summary.id.clone();
    let mut summary_of = environment.summary.clone();
    drop(environment);
    for old in &kept {
        place(tx, &environment_id, &old.resource_id, step.target)?;
    }
    let mut staged = Vec::new();
    if !changes.is_empty() {
        let edited = crate::settings::edit::edit(
            tx,
            who,
            &crate::settings::edit::Edit {
                environment: record.environment.clone(),
                expect: None,
                changes,
            },
            trusted,
        )?;
        summary_of = edited.environment;
        staged = edited.staged;
    }
    Ok(StartAnywayRecorded {
        environment: summary_of,
        volumes: kept.iter().map(summary).collect::<Result<_, _>>()?,
        staged,
        remounted,
    })
}

fn place(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    volume: &str,
    to: MachineId,
) -> Result<(), RpcError> {
    match super::first_copy::first_copies(tx, environment)?.get(volume) {
        Some(machine) if *machine == to => Ok(()),
        Some(_) => Err(error::conflict(
            "Another Deploy already placed this volume on another Server. Fail over again.",
            json!({}),
        )),
        None => {
            tx.execute(
                "INSERT INTO config_volume_first_copy (environment_id, volume_id, machine_id) \
                 VALUES (?1, ?2, ?3)",
                &[
                    environment.as_str().into(),
                    volume.into(),
                    to.to_string().as_str().into(),
                ],
            )?;
            Ok(())
        }
    }
}
