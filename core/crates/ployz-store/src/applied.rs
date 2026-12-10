use ployz_core::RpcError;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::EnvironmentId;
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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Applied {
    pub spec: TemplateSpec,
    pub source: String,
    /// Seconds since the Unix epoch.
    pub at: i64,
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
    let applied = Applied {
        spec: (*c.spec).clone(),
        source: c.source.clone(),
        at: crate::storage::now(),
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
