//! The `machine.db` table behind [`ployz_decide::branch_head`]: the newest commit this
//! Machine knows each automatic deploy rule's branch to have pointed at.

use ployz_core::{BranchHead, RuleId};
use ployz_decide::branch_head::newest;
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

use super::spec_store::Error;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS branch_heads (
    rule TEXT NOT NULL PRIMARY KEY,
    head TEXT NOT NULL CHECK (json_valid(head))
);
";

pub(super) fn head(connection: &Connection, rule: RuleId) -> Result<Option<BranchHead>, Error> {
    let head: Option<String> = connection
        .query_row(
            "SELECT head FROM branch_heads WHERE rule = ?1",
            [rule.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(head.map(|head| serde_json::from_str(&head)).transpose()?)
}

/// Fold `read` into the head kept for `rule`. An answer older than the one kept leaves its
/// commit the newest.
pub(super) fn keep(
    transaction: &Transaction<'_>,
    rule: RuleId,
    read: BranchHead,
) -> Result<(), Error> {
    let known: Vec<_> = head(transaction, rule)?.into_iter().chain([read]).collect();
    let newest = newest(&known, read.commit);
    transaction.execute(
        "INSERT OR REPLACE INTO branch_heads (rule, head) VALUES (?1, ?2)",
        params![rule.to_string(), serde_json::to_string(&newest)?],
    )?;
    Ok(())
}
