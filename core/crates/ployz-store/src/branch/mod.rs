//! How Environments of a Project share changes: a Copy makes a new Environment from
//! another, staged, and a Sync brings ticked rows of a Compare from one into another.
//! Core compares the rows (`plan`); this module stores and lands them. Neither ties
//! the two Environments together afterwards.

mod pair;
mod sync;
pub(crate) use pair::*;
pub use sync::{
    SyncChange, SyncChanges, SyncClash, SyncPick, SyncQuery, SyncRow, SyncView, Synced,
};
pub(crate) use sync::{admit_secret_text, sealing_targets, sync, sync_view};

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::{
    At, Cell, ConfigError, EnvironmentNodeType, Hostnames, NodeRef, Plan, Policy as Rules, RowId,
    SavedEnvironmentIntent, SavedServiceIntent, SealedCell, SealedSecret, ServiceImageCredentials,
    ServiceSource, Setting, Sides, VariableValue, Verdict, Way, plan,
};
use ployz_core::{RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use crate::error;
use crate::followup::{FollowUp, Place};
use crate::id::{EnvironmentId, EnvironmentName, VolumeName};
use crate::policy::{self, Policy};
use crate::scope::{self, Environment, EnvironmentRef, EnvironmentSummary};
use crate::settings::NodeName;
use crate::storage::Tx;
use crate::{Actor, registry, review};

/// A row, and its name where it is shown. Only [`pair::named`] makes one, so `kind`
/// is always `node`'s.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct NamedRow {
    /// What commands name it by; stable across renames.
    pub(crate) row: RowId,
    /// Its Service, Volume or Config.
    pub(crate) node: NodeName,
    /// Whether `node` is a Service, a Volume or a Config.
    pub(crate) kind: EnvironmentNodeType,
    /// Where in the node: `image`, `env.KEY`, `mounts.VOLUME`, `files.PATH`, `name`; none for the
    /// node itself.
    pub(crate) name: Option<String>,
}

impl NamedRow {
    /// What commands name it by.
    #[must_use]
    pub const fn row(&self) -> &RowId {
        &self.row
    }

    #[must_use]
    pub const fn node(&self) -> &NodeName {
        &self.node
    }

    /// Where in the node it is; `None` for the node itself.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

/// `NODE`, or `NODE.name`: as reads show it.
impl std::fmt::Display for NamedRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.name {
            Some(name) => write!(f, "{}.{name}", self.node),
            None => write!(f, "{}", self.node),
        }
    }
}

/// A row as a command names it: its [`RowId`], its name as reads show it
/// (`web.image`, `web.env.KEY`), or a prefix of names (`web`, `web.env`) for every
/// row under it. The Store resolves it against the rows the command acts on.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, TS)]
#[serde(from = "String", into = "String")]
#[ts(as = "String")]
pub enum RowRef {
    Row(RowId),
    /// A row's name, or a prefix of names.
    Name(String),
}

impl From<String> for RowRef {
    fn from(text: String) -> Self {
        match text.parse() {
            Ok(row) => Self::Row(row),
            Err(_) => Self::Name(text),
        }
    }
}

impl From<&str> for RowRef {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<RowId> for RowRef {
    fn from(row: RowId) -> Self {
        Self::Row(row)
    }
}

impl From<RowRef> for String {
    fn from(asked: RowRef) -> Self {
        asked.to_string()
    }
}

impl std::fmt::Display for RowRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Row(row) => write!(f, "{row}"),
            Self::Name(name) => f.write_str(name),
        }
    }
}

/// The rows `asked` names among `rows`, each named as one Environment shows it. A
/// RowId names itself, there or not: the command decides whether it acts on it.
///
/// # Errors
/// Returns a `not_found` error with the names there are for a name that names
/// none, and an `ambiguous` one with the rows it names for a name (not a prefix)
/// that names more than one row: a different row in each Environment, say.
pub(crate) fn resolve(asked: &RowRef, rows: &[NamedRow]) -> Result<BTreeSet<RowId>, RpcError> {
    let name = match asked {
        RowRef::Row(row) => return Ok(BTreeSet::from([row.clone()])),
        RowRef::Name(name) => name,
    };
    let exact: BTreeSet<RowId> = rows
        .iter()
        .filter(|row| row.to_string() == *name)
        .map(|row| row.row.clone())
        .collect();
    if exact.len() > 1 {
        return Err(several(asked, &exact, rows));
    }
    if exact.iter().any(|row| matches!(row.at(), At::File(_))) {
        return Ok(exact);
    }
    let under = format!("{name}.");
    let found: BTreeSet<RowId> = rows
        .iter()
        .filter(|row| row.to_string().starts_with(&under))
        .map(|row| row.row.clone())
        .chain(exact)
        .collect();
    if found.is_empty() {
        let labels: BTreeSet<String> = rows.iter().map(NamedRow::to_string).collect();
        return Err(error::choices(
            format!("No row named {name} here"),
            name,
            labels.iter().map(String::as_str),
        ));
    }
    Ok(found)
}

/// The one row `asked` names among `rows`, as [`resolve`] finds it; a prefix naming
/// several is refused with their names.
pub(crate) fn resolve_one(asked: &RowRef, rows: &[NamedRow]) -> Result<RowId, RpcError> {
    let found = resolve(asked, rows)?;
    let mut only = found.iter();
    match (only.next(), only.next()) {
        (Some(row), None) => Ok(row.clone()),
        _ => Err(several(asked, &found, rows)),
    }
}

/// `asked` names each of `found`, more than one row: refused with their names, or
/// their RowIds where names repeat.
fn several(asked: &RowRef, found: &BTreeSet<RowId>, rows: &[NamedRow]) -> RpcError {
    let labels: BTreeSet<String> = rows
        .iter()
        .filter(|row| found.contains(&row.row))
        .map(NamedRow::to_string)
        .collect();
    let choices: Vec<String> = match labels.len() == found.len() {
        true => labels.into_iter().collect(),
        false => found.iter().map(ToString::to_string).collect(),
    };
    error::ambiguous(
        format!("{asked} names more than one row: name one"),
        error::valid(choices),
    )
}

/// The sealed variables `working` holds without a value.
pub(crate) fn not_set(
    working: &SavedEnvironmentIntent,
) -> Result<Vec<review::history::NotSetVariable>, RpcError> {
    let mut not_set = Vec::new();
    for service in &working.services {
        for variable in &service.variables {
            if variable.value == VariableValue::NotSet {
                not_set.push(review::history::NotSetVariable {
                    service: crate::scope::service_name(service)?,
                    key: variable.key.clone(),
                });
            }
        }
    }
    Ok(not_set)
}

/// The managed-hostname suffix an Environment's generated domains carry: `-NAME`
/// for one copied from another, none for one made empty.
pub(crate) fn suffix(tx: &mut dyn Tx, environment: &Environment) -> Result<String, RpcError> {
    Ok(match copied_from(tx, &environment.summary.id)? {
        Some(_) => format!("-{}", environment.summary.name),
        None => String::new(),
    })
}

/// The name of the Environment `id` was copied from, as it was called then: a label,
/// which outlives that Environment. None for one made empty.
pub(crate) fn copied_from(
    tx: &mut dyn Tx,
    id: &EnvironmentId,
) -> Result<Option<EnvironmentName>, RpcError> {
    tx.query(
        "SELECT copied_from FROM config_environment WHERE id = ?1",
        &[id.as_str().into()],
    )?
    .first()
    .map(|row| row.parse_optional::<EnvironmentName>(0, "copied from"))
    .transpose()
    .map(Option::flatten)
}

pub(crate) fn config(error: ConfigError) -> RpcError {
    error::invalid(
        format!("{}: {}", error.path, error.message),
        json!({ "path": error.path }),
    )
}
