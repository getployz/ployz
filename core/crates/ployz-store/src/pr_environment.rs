//! `config_pr_environment`: which Environment is the PR Environment of which pull
//! request, and which Environment it was copied from. A leaf below `pull_request`, so
//! a reader can name a pull request without reaching into the lifecycle that makes
//! and closes them.

use ployz_core::RpcError;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::{EnvironmentId, PullRequestNumber, RepositoryId};
use crate::storage::{Row, Tx};

/// A pull request whose GitHub check Cloud publishes again from
/// [`crate::Query::PullRequest`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PullRequestRef {
    pub repository_id: RepositoryId,
    pub number: PullRequestNumber,
}

/// The pull request (repository ID, number) Environment `id` is the PR Environment of.
pub(crate) fn of(tx: &mut dyn Tx, id: &EnvironmentId) -> Result<Option<PullRequestRef>, RpcError> {
    let rows = tx.query(
        "SELECT repository_id, number FROM config_pr_environment WHERE environment_id = ?1",
        &[id.as_str().into()],
    )?;
    rows.first().map(pull_request_ref).transpose()
}

/// The Environment PR Environment `id` was copied from, its plan's start-from when it
/// opened: the one whose Sealed values its Deployments open. None for any other
/// Environment.
pub(crate) fn start_from(
    tx: &mut dyn Tx,
    id: &EnvironmentId,
) -> Result<Option<EnvironmentId>, RpcError> {
    tx.query(
        "SELECT start_from_id FROM config_pr_environment WHERE environment_id = ?1",
        &[id.as_str().into()],
    )?
    .first()
    .map(|row| row.parse_optional::<EnvironmentId>(0, "start-from"))
    .transpose()
    .map(Option::flatten)
}

/// A pull request's repository and number, the first two columns of `row`.
pub(crate) fn pull_request_ref(row: &Row) -> Result<PullRequestRef, RpcError> {
    Ok(PullRequestRef {
        repository_id: row.number(0, "pull request")?,
        number: row.number(1, "pull request")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Cell;

    #[test]
    fn a_pull_request_ref_keeps_its_wire_form() {
        let row = Row(vec![Cell::Int(11), Cell::Int(5)]);
        let pr = pull_request_ref(&row).unwrap();
        assert_eq!(
            serde_json::to_string(&pr).unwrap(),
            r#"{"repository_id":11,"number":5}"#
        );
    }
}
