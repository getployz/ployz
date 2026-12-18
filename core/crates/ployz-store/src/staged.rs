use std::collections::{BTreeMap, BTreeSet};

use ployz_core::RpcError;
use ployz_core::config::SavedEnvironmentIntent;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::{EnvironmentId, Principal};
use crate::review::{self, DiffView};
use crate::storage::{Tx, json_text, now};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct StagingAgent {
    /// The agent as people know it, such as `Claude Code`.
    pub client: String,
    pub via: AgentVia,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentVia {
    LocalMcp,
    RemoteMcp,
    Cli,
    Ci,
    Dashboard,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
pub struct StagedBy {
    /// The user's immutable id.
    pub user: String,
    pub name: Principal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent: Option<StagingAgent>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Staged {
    pub key: String,
    /// Its path among the review's changes, while one of them lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    pub by: StagedBy,
    /// When, in Unix seconds.
    pub at: i64,
}

pub(crate) fn record(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    (before, after): (&SavedEnvironmentIntent, &SavedEnvironmentIntent),
) -> Result<(), RpcError> {
    let keys = review::changed_rows(before, after)?;
    let nodes: BTreeSet<String> = (keys.iter())
        .filter_map(|key| key.split_once(':'))
        .map(|(lineage, _)| format!("{lineage}:node"))
        .filter(|node| !keys.contains(node))
        .collect();
    let by = tx.staged_by().map(json_text);
    let at = now();
    for key in &keys {
        match &by {
            Some(by) => tx.execute(
                "INSERT INTO config_staged (environment_id, key, staged_by, at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (environment_id, key) DO UPDATE SET staged_by = excluded.staged_by, at = excluded.at",
                &[
                    environment.as_str().into(),
                    key.as_str().into(),
                    by.as_str().into(),
                    at.into(),
                ],
            )?,
            None => forget(tx, environment, key)?,
        };
    }
    for node in &nodes {
        match &by {
            Some(by) => tx.execute(
                "UPDATE config_staged SET staged_by = ?3, at = ?4 WHERE environment_id = ?1 AND key = ?2",
                &[
                    environment.as_str().into(),
                    node.as_str().into(),
                    by.as_str().into(),
                    at.into(),
                ],
            )?,
            None => forget(tx, environment, node)?,
        };
    }
    Ok(())
}

fn forget(tx: &mut dyn Tx, environment: &EnvironmentId, key: &str) -> Result<usize, RpcError> {
    tx.execute(
        "DELETE FROM config_staged WHERE environment_id = ?1 AND key = ?2",
        &[environment.as_str().into(), key.into()],
    )
}

pub(crate) fn of(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    view: &DiffView,
) -> Result<Vec<Staged>, RpcError> {
    let rows = tx.query(
        "SELECT key, staged_by, at FROM config_staged WHERE environment_id = ?1 ORDER BY key",
        &[environment.as_str().into()],
    )?;
    let mut recorded = BTreeMap::new();
    for row in rows {
        let by: StagedBy = row.json(1, "who staged a change")?;
        recorded.insert(row.text(0)?.to_owned(), (by, row.int(2)?));
    }
    let mut staged = Vec::new();
    for (key, path) in review::staged_rows(view) {
        if let Some((by, at)) = recorded.get(&key) {
            staged.push(Staged {
                key: key.clone(),
                path: Some(path),
                by: by.clone(),
                at: *at,
            });
        }
    }
    let listed: BTreeSet<String> = staged.iter().map(|row| row.key.clone()).collect();
    staged.extend(
        recorded
            .into_iter()
            .filter(|(key, _)| !listed.contains(key))
            .map(|(key, (by, at))| Staged {
                key,
                path: None,
                by,
                at,
            }),
    );
    Ok(staged)
}

pub(crate) fn authors(staged: &[Staged], within: impl Fn(&str) -> bool) -> Vec<StagedBy> {
    let mut by: Vec<StagedBy> = staged
        .iter()
        .filter(|row| row.path.as_deref().is_some_and(&within))
        .map(|row| row.by.clone())
        .collect();
    by.sort();
    by.dedup();
    by
}

pub(crate) struct Staging<'a> {
    pub(crate) tx: &'a mut dyn Tx,
    pub(crate) by: Option<StagedBy>,
}

impl Tx for Staging<'_> {
    fn backend(&self) -> crate::storage::Backend {
        self.tx.backend()
    }

    fn observe_expired_cleanup(&mut self, id: &crate::DeploymentId) {
        self.tx.observe_expired_cleanup(id);
    }

    fn staged_by(&self) -> Option<&StagedBy> {
        self.by.as_ref()
    }

    fn execute(
        &mut self,
        sql: &str,
        params: &[crate::storage::Param<'_>],
    ) -> Result<usize, RpcError> {
        self.tx.execute(sql, params)
    }

    fn query(
        &mut self,
        sql: &str,
        params: &[crate::storage::Param<'_>],
    ) -> Result<Vec<crate::storage::Row>, RpcError> {
        self.tx.query(sql, params)
    }

    fn batch(&mut self, sql: &str) -> Result<(), RpcError> {
        self.tx.batch(sql)
    }
}
