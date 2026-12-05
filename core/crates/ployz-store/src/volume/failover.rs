//! A failover's record: once a person's confirmation took a stateful Service's Baton on a
//! Server past one that isn't answering and landed its Volumes there from their Mirrors,
//! the Store records each new Volume's birth and that its data is on that Server, so the
//! next Deploy starts the Service there. A restore staged each new Volume first.

use ployz_core::{
    MachineId, RpcError, VolumeOrigin,
    authority::{ConfirmationStep, Signed},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use super::{VolumeSummary, birth, summary};
use crate::Actor;
use crate::Trusted;
use crate::error;
use crate::id::EnvironmentId;
use crate::scope::{self, EnvironmentRef, EnvironmentSummary};
use crate::storage::Tx;

/// Record a failover once its target took the Baton and landed each Volume from its
/// Mirror, so a Deploy starts the Service there on them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecordFailover {
    #[serde(default)]
    pub environment: EnvironmentRef,
    #[ts(as = "ployz_core::authority::Signed<ployz_core::authority::ConfirmationStep>")]
    pub step: Signed<ConfirmationStep>,
}

/// The new Volumes a failover landed, now held on its target for the next Deploy.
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
