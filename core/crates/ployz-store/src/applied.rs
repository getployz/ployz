use std::collections::BTreeMap;

use ployz_core::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::error;
use crate::id::{EnvironmentId, Principal};
use crate::scope::{self, EnvironmentRef};
use crate::storage::{Tx, json_text};
use crate::{Actor, EnvironmentSummary, TemplateSpec, Trusted};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecordApplied {
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub spec: Box<TemplateSpec>,
    pub source: String,
    /// The commit the file was read at, if it was in a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit: Option<String>,
    pub serial: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Applied {
    pub spec: TemplateSpec,
    pub source: String,
    /// Seconds since the Unix epoch.
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub by: Option<Principal>,
    pub serial: u64,
    pub owned: Owned,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Owned {
    pub services: BTreeMap<String, String>,
    pub volumes: BTreeMap<String, String>,
    pub configs: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct AppliedRecorded {
    pub environment: EnvironmentSummary,
    pub source: String,
}

pub(crate) fn record(
    tx: &mut dyn Tx,
    who: &Actor,
    c: &RecordApplied,
    _trusted: &Trusted,
) -> Result<AppliedRecorded, RpcError> {
    let environment = scope::lock(tx, who, &c.environment)?;
    let serial = load(tx, &environment.summary.id)?.map(|applied| applied.serial);
    if serial != c.serial {
        return Err(error::conflict(
            "The project file was applied again since this plan. Plan again.",
            json!({ "serial": serial }),
        ));
    }
    let working = &environment.working;
    let owned = Owned {
        services: c
            .spec
            .services
            .iter()
            .filter_map(|declared| {
                let service = working.services.iter().find(|s| s.slug == declared.key)?;
                Some((declared.key.clone(), service.lineage_id.clone()))
            })
            .collect(),
        volumes: c
            .spec
            .volumes
            .iter()
            .filter_map(|declared| {
                let volume = working.volumes.iter().find(|v| v.name == declared.key)?;
                Some((declared.key.clone(), volume.resource_lineage_id.clone()))
            })
            .collect(),
        configs: c
            .spec
            .configs
            .iter()
            .filter_map(|declared| {
                let config = working
                    .configs
                    .iter()
                    .find(|config| config.name.as_str() == declared.key)?;
                Some((declared.key.clone(), config.resource_lineage_id.clone()))
            })
            .collect(),
    };
    let applied = Applied {
        spec: (*c.spec).clone(),
        source: c.source.clone(),
        at: crate::storage::now(),
        commit: c.commit.clone(),
        by: who.principal.clone(),
        serial: serial.map_or(1, |serial| serial.saturating_add(1)),
        owned,
    };
    crate::storage::ranked::take(crate::storage::ranked::Lock::environment(
        &environment.summary.id,
    ));
    tx.execute(
        "UPDATE config_environment SET applied = ?1 WHERE id = ?2",
        &[
            json_text(&applied).as_str().into(),
            environment.summary.id.as_str().into(),
        ],
    )?;
    Ok(AppliedRecorded {
        environment: environment.summary,
        source: c.source.clone(),
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ForgetApplied {
    #[serde(default)]
    pub environment: EnvironmentRef,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct AppliedForgotten {
    pub environment: EnvironmentSummary,
}

pub(crate) fn forget(
    tx: &mut dyn Tx,
    who: &Actor,
    c: &ForgetApplied,
) -> Result<AppliedForgotten, RpcError> {
    let environment = scope::lock(tx, who, &c.environment)?;
    crate::storage::ranked::take(crate::storage::ranked::Lock::environment(
        &environment.summary.id,
    ));
    tx.execute(
        "UPDATE config_environment SET applied = NULL WHERE id = ?1",
        &[environment.summary.id.as_str().into()],
    )?;
    Ok(AppliedForgotten {
        environment: environment.summary,
    })
}

pub(crate) fn load(tx: &mut dyn Tx, id: &EnvironmentId) -> Result<Option<Applied>, RpcError> {
    let rows = tx.query(
        "SELECT applied FROM config_environment WHERE id = ?1",
        &[id.as_str().into()],
    )?;
    match rows.first() {
        Some(row) => row.optional_json(0, "applied spec"),
        None => Ok(None),
    }
}
