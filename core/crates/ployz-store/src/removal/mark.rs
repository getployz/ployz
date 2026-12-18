//! The removal mark: the row `remove` writes, and `due`, the sweep and every
//! write that would build on its target read.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{DockerVolumeId, MachineId, RpcError};
use serde::{Deserialize, Serialize};

use super::{Residual, Target};
use crate::Actor;
use crate::error;
use crate::id::{DeploymentId, EnvironmentId, ProjectId, RemovalId, VolumeName};
use crate::storage::json_text;
use crate::storage::{Row, Tx};

/// Where a mark a write can still change stands. A finished mark reads `removed`
/// only through [`finish`], and no query loads it back as a [`Mark`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Removing,
    Trashed,
    /// A tombstone: idle close and a repeated PR close leave its target be.
    Cancelled,
}

/// What a member's removal may delete, as its caller accepted it. Stored only,
/// never on the wire: `Everything` is the Store's own close.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Accepted {
    /// Exactly these Docker Volumes, each on its Server.
    Confirmed(BTreeSet<DockerVolumeId>),
    /// Every copy of these Volumes, wherever they turn up, unanswered Servers too.
    EveryCopy(BTreeSet<VolumeName>),
    Everything {
        because: Closed,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Closed {
    PullRequest,
    Idle,
    /// The Branch synced into its Parent and is not kept.
    Synced,
    /// A preview whose Server left: its pull request opens a new one on another.
    Moved,
    /// A preview someone closed, or one whose deploy failed and was deployed again.
    Person,
}

/// What Cloud saw when it last admitted this member: a re-admission needs
/// something to differ.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Evidence {
    pub(crate) deployment: DeploymentId,
    pub(crate) servers: Option<u32>,
    pub(crate) unanswered: BTreeSet<MachineId>,
}

#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub(crate) id: RemovalId,
    pub(crate) target: Target,
    pub(crate) target_name: String,
    pub(crate) by: String,
    pub(crate) at: i64,
    pub(crate) retried: i64,
    pub(crate) state: State,
    pub(crate) accepted: BTreeMap<EnvironmentId, Accepted>,
    pub(crate) members: Vec<EnvironmentId>,
    pub(crate) evidence: BTreeMap<EnvironmentId, Evidence>,
    pub(crate) residuals: Vec<Residual>,
    pub(crate) deletes_at: Option<i64>,
}

impl Mark {
    pub(crate) fn new(
        who: &Actor,
        (target, target_name): (Target, String),
        members: Vec<EnvironmentId>,
        accepted: BTreeMap<EnvironmentId, Accepted>,
    ) -> Self {
        let at = crate::storage::now();
        Self {
            id: RemovalId::fresh(),
            target,
            target_name,
            by: who
                .principal
                .as_ref()
                .map_or_else(|| "system".to_owned(), |principal| principal.to_string()),
            at,
            retried: at,
            state: State::Removing,
            accepted,
            members,
            evidence: BTreeMap::new(),
            residuals: Vec::new(),
            deletes_at: None,
        }
    }

    pub(crate) fn kept_for(mut self, seconds: Option<i64>) -> Self {
        self.deletes_at = seconds.map(|seconds| self.at.saturating_add(seconds));
        self
    }
}

const COLUMNS: &str = "id, environment_id, project_id, target_name, by, at, retried, state, \
     accepted, members, evidence, residuals, deletes_at";

fn read(row: &Row) -> Result<Mark, RpcError> {
    let target = match (
        row.parse_optional::<EnvironmentId>(1, "Removal")?,
        row.parse_optional::<ProjectId>(2, "Removal")?,
    ) {
        (Some(environment), None) => Target::Environment(environment),
        (None, Some(project)) => Target::Project(project),
        _ => return Err(error::corrupt("Removal target")),
    };
    Ok(Mark {
        id: row.parse(0, "Removal")?,
        target,
        target_name: row.text(3)?.to_owned(),
        by: row.text(4)?.to_owned(),
        at: row.int(5)?,
        retried: row.int(6)?,
        state: serde_json::from_value(serde_json::Value::String(row.text(7)?.to_owned()))
            .map_err(|_| error::corrupt("Removal state"))?,
        accepted: row.json(8, "Removal")?,
        members: row.json(9, "Removal")?,
        evidence: row.json(10, "Removal")?,
        residuals: row.json(11, "Removal")?,
        deletes_at: row.optional_int(12)?,
    })
}

fn state_text(state: State) -> &'static str {
    match state {
        State::Removing => "removing",
        State::Trashed => "trashed",
        State::Cancelled => "cancelled",
    }
}

/// What [`finish`] writes. It is no [`State`]: no query loads it back as a [`Mark`].
const REMOVED: &str = "removed";

/// A SQL condition that holds when no live removal mark names the Environment whose ID
/// `environment_column` reads, as its own target. A Project's mark does not count: the
/// callers that splice this in leave Branches of a removing Project be. Splice it into
/// a `WHERE` and keep the alias `m` free.
pub(crate) fn unmarked(environment_column: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM config_removal_mark m \
         WHERE m.environment_id = {environment_column} AND m.state = '{}')",
        state_text(State::Removing)
    )
}

/// `target`'s live mark or its tombstone.
pub(crate) fn of(tx: &mut dyn Tx, target: &Target) -> Result<Option<Mark>, RpcError> {
    let (column, id) = match target {
        Target::Environment(id) => ("environment_id", id.as_str()),
        Target::Project(id) => ("project_id", id.as_str()),
    };
    tx.query(
        &format!(
            "SELECT {COLUMNS} FROM config_removal_mark WHERE {column} = ?1 AND state <> '{REMOVED}'"
        ),
        &[id.into()],
    )?
    .first()
    .map(read)
    .transpose()
}

pub(crate) fn trashed_naming(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<bool, RpcError> {
    Ok(!tx
        .query(
            &format!(
                "SELECT 1 FROM config_removal_mark WHERE state = '{}' AND \
                 (environment_id = ?1 OR project_id = \
                  (SELECT project_id FROM config_environment WHERE id = ?1))",
                state_text(State::Trashed)
            ),
            &[environment.as_str().into()],
        )?
        .is_empty())
}

pub(crate) fn naming(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<Mark>, RpcError> {
    tx.query(
        &format!(
            "SELECT {COLUMNS} FROM config_removal_mark WHERE {UNFINISHED} AND \
             (environment_id = ?1 OR project_id = \
              (SELECT project_id FROM config_environment WHERE id = ?1))"
        ),
        &[environment.as_str().into()],
    )?
    .first()
    .map(read)
    .transpose()
}

pub(crate) fn unfinished(tx: &mut dyn Tx, who: &Actor) -> Result<Vec<Mark>, RpcError> {
    tx.query(
        &format!(
            "SELECT {COLUMNS} FROM config_removal_mark \
             WHERE organization_id = ?1 AND {UNFINISHED} ORDER BY at, id"
        ),
        &[who.organization.as_str().into()],
    )?
    .iter()
    .map(read)
    .collect()
}

pub(crate) fn in_trash(tx: &mut dyn Tx, who: &Actor) -> Result<Vec<Mark>, RpcError> {
    tx.query(
        &format!(
            "SELECT {COLUMNS} FROM config_removal_mark \
             WHERE organization_id = ?1 AND {UNFINISHED} AND deletes_at IS NOT NULL \
             ORDER BY at DESC, id"
        ),
        &[who.organization.as_str().into()],
    )?
    .iter()
    .map(read)
    .collect()
}

/// A SQL expression, 1 or 0: whether an unfinished removal names the Environment whose ID
/// `environment_column` reads, or the Project whose ID `project_column` reads. A
/// cancelled one's tombstone doesn't count.
pub(crate) fn removing(environment_column: &str, project_column: &str) -> String {
    format!(
        "CAST(CASE WHEN EXISTS (SELECT 1 FROM config_removal_mark removing_mark \
         WHERE removing_mark.{UNFINISHED} AND (removing_mark.environment_id = {environment_column} \
         OR removing_mark.project_id = {project_column})) THEN 1 ELSE 0 END AS BIGINT)"
    )
}

pub(crate) fn untrashed(target: &str, column: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM config_removal_mark trashed_mark \
         WHERE trashed_mark.{target} = {column} AND trashed_mark.state = '{}')",
        state_text(State::Trashed)
    )
}

pub(crate) fn residuals(
    tx: &mut dyn Tx,
    who: &Actor,
    id: &RemovalId,
) -> Result<(Vec<Residual>, Option<i64>), RpcError> {
    let rows = tx.query(
        &format!(
            "SELECT residuals, state, deletes_at FROM config_removal_mark \
             WHERE organization_id = ?1 AND id = ?2 AND state IN ('{REMOVED}', '{}')",
            state_text(State::Trashed)
        ),
        &[who.organization.as_str().into(), id.as_str().into()],
    )?;
    let row = rows.first().ok_or_else(|| {
        error::not_found("No finished removal with that ID", serde_json::json!({}))
    })?;
    let trashed = row.text(1)? == state_text(State::Trashed);
    Ok((
        row.json(0, "Removal")?,
        if trashed { row.optional_int(2)? } else { None },
    ))
}

pub(crate) fn save(tx: &mut dyn Tx, who: &Actor, mark: &Mark) -> Result<(), RpcError> {
    let (environment, project) = match &mark.target {
        Target::Environment(id) => (Some(id.as_str()), None),
        Target::Project(id) => (None, Some(id.as_str())),
    };
    tx.execute(
        &format!(
            "INSERT INTO config_removal_mark (organization_id, {COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
             ON CONFLICT (id) DO UPDATE SET retried = excluded.retried, state = excluded.state, \
             accepted = excluded.accepted, evidence = excluded.evidence, \
             residuals = excluded.residuals"
        ),
        &[
            who.organization.as_str().into(),
            mark.id.as_str().into(),
            environment.into(),
            project.into(),
            mark.target_name.as_str().into(),
            mark.by.as_str().into(),
            mark.at.into(),
            mark.retried.into(),
            state_text(mark.state).into(),
            json_text(&mark.accepted).as_str().into(),
            json_text(&mark.members).as_str().into(),
            json_text(&mark.evidence).as_str().into(),
            json_text(&mark.residuals).as_str().into(),
            mark.deletes_at.into(),
        ],
    )?;
    Ok(())
}

#[must_use]
pub(crate) enum Finished {
    Moved,
    Stayed,
}

const UNFINISHED: &str = "state IN ('removing', 'trashed')";

pub(crate) fn finish(
    tx: &mut dyn Tx,
    id: &RemovalId,
    residuals: &[Residual],
    now: i64,
) -> Result<Finished, RpcError> {
    let moved = tx.execute(
        &format!(
            "UPDATE config_removal_mark SET state = '{REMOVED}', residuals = ?2 \
             WHERE id = ?1 AND {UNFINISHED} AND (deletes_at IS NULL OR deletes_at <= ?3)"
        ),
        &[
            id.as_str().into(),
            json_text(&residuals).as_str().into(),
            now.into(),
        ],
    )?;
    Ok(if moved == 0 {
        Finished::Stayed
    } else {
        Finished::Moved
    })
}

pub(crate) fn trash(
    tx: &mut dyn Tx,
    id: &RemovalId,
    residuals: &[Residual],
) -> Result<Finished, RpcError> {
    let moved = tx.execute(
        &format!(
            "UPDATE config_removal_mark SET state = '{}', residuals = ?2 \
             WHERE id = ?1 AND state = '{}'",
            state_text(State::Trashed),
            state_text(State::Removing)
        ),
        &[id.as_str().into(), json_text(&residuals).as_str().into()],
    )?;
    Ok(if moved == 0 {
        Finished::Stayed
    } else {
        Finished::Moved
    })
}

pub(crate) fn expire(tx: &mut dyn Tx, id: &RemovalId, now: i64) -> Result<(), RpcError> {
    tx.execute(
        &format!("UPDATE config_removal_mark SET deletes_at = ?2 WHERE id = ?1 AND {UNFINISHED}"),
        &[id.as_str().into(), now.into()],
    )?;
    Ok(())
}

pub(crate) fn finish_members(tx: &mut dyn Tx, project: &ProjectId) -> Result<(), RpcError> {
    tx.execute(
        &format!(
            "UPDATE config_removal_mark SET state = '{REMOVED}' WHERE {UNFINISHED} AND environment_id IN \
             (SELECT id FROM config_environment WHERE project_id = ?1)"
        ),
        &[project.as_str().into()],
    )?;
    Ok(())
}

/// Drop `environment`'s tombstone: a reopen, a push or a new `remove` brings it back.
pub(crate) fn clear_tombstone(tx: &mut dyn Tx, target: &Target) -> Result<(), RpcError> {
    let (column, id) = match target {
        Target::Environment(id) => ("environment_id", id.as_str()),
        Target::Project(id) => ("project_id", id.as_str()),
    };
    tx.execute(
        &format!(
            "DELETE FROM config_removal_mark WHERE {column} = ?1 AND state = '{}'",
            state_text(State::Cancelled)
        ),
        &[id.into()],
    )?;
    Ok(())
}
