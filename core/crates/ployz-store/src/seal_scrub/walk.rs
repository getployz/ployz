//! The walks that empty a plain copy of a sealed value from what the Branch table
//! keeps: what a Branch was made with.

use std::collections::BTreeSet;

use ployz_core::RpcError;
use ployz_core::config::SavedEnvironmentIntent;

use super::{empty, ledger};
use crate::branch::rows;
use crate::error;
use crate::storage::Tx;

/// Keep no plain value `environment` ever sealed in what it or a Branch below it was
/// made with. Each keeps the value's fingerprint. Each write replaces only the document
/// it read: one another writer moved since stays as that writer left it, for the next
/// Save to empty.
pub(crate) fn scrub_bases(tx: &mut dyn Tx, environment: &str) -> Result<(), RpcError> {
    let rows = ledger::sealed_rows(tx, environment)?;
    empty_in_bases(tx, environment, &rows)
}

/// [`scrub_bases`] for `rows` only, by Service lineage and key.
pub(crate) fn empty_in_bases(
    tx: &mut dyn Tx,
    environment: &str,
    rows: &BTreeSet<(String, String)>,
) -> Result<(), RpcError> {
    if rows.is_empty() {
        return Ok(());
    }
    for read in rows::made_with_around(tx, environment)? {
        let mut made_with = read.intent.clone();
        if empty::empty_plain_in(&mut made_with, rows) {
            read.replace(tx, &made_with)?;
        }
    }
    Ok(())
}

/// Empty each plain value `environment` held for `rows`, which it seals now, in
/// what every Branch below it was made with. `before`, the Working State a write replaces, may
/// hold a value it seals that nothing saved. Run where a write seals a value or a
/// Save seals one again, never on every Save: it reads the whole tree below.
pub(crate) fn empty_sealed_below(
    tx: &mut dyn Tx,
    environment: &str,
    rows: &BTreeSet<(String, String)>,
    before: Option<&SavedEnvironmentIntent>,
) -> Result<(), RpcError> {
    if rows.is_empty() {
        return Ok(());
    }
    let below = below(tx, environment)?;
    let mut sealed = held(tx, environment, rows, before, Took::Sealer)?;
    // A Branch that took the seal held what it shares below as the sealer did:
    // its own write emptied that, but not one before Ployz 0.3.15.
    for branch in &below {
        for (row, fingerprints) in held(tx, branch, rows, None, Took::Seal)? {
            sealed.entry(row).or_default().extend(fingerprints);
        }
    }
    empty_below(tx, &below, &sealed)
}

/// Each Environment below `environment`, Parents before their Branches.
pub(super) fn below(tx: &mut dyn Tx, environment: &str) -> Result<Vec<String>, RpcError> {
    let mut below = Vec::new();
    let mut next = std::collections::VecDeque::from([environment.to_owned()]);
    while let Some(parent) = next.pop_front() {
        for branch in rows::children(tx, &parent)? {
            next.push_back(branch.clone());
            below.push(branch);
        }
    }
    Ok(below)
}

/// Which of `rows` an Environment's fingerprints count for in [`held`].
#[derive(Clone, Copy)]
pub(super) enum Took {
    /// The sealer: each row but one it holds plain now.
    Sealer,
    /// A Branch below it: each row it holds sealed now.
    Seal,
}

/// Each fingerprint `environment` held plain for each of `rows` before it sealed
/// it, as the seal's walk reads them: none for a row it holds plain now.
pub(crate) fn held_by_sealer(
    tx: &mut dyn Tx,
    environment: &str,
    rows: &BTreeSet<(String, String)>,
) -> Result<empty::Held, RpcError> {
    held(tx, environment, rows, None, Took::Sealer)
}

/// Each fingerprint `environment` held for `rows`: in what its Working State held
/// before the write, and what it and its Branches were made with, which keep a
/// value's fingerprint once emptied. Its History holds none
/// once scrubbed, and a write that seals a value passes what it replaced.
pub(super) fn held(
    tx: &mut dyn Tx,
    environment: &str,
    rows: &BTreeSet<(String, String)>,
    before: Option<&SavedEnvironmentIntent>,
    took: Took,
) -> Result<empty::Held, RpcError> {
    // A row it holds plain now was added again since: the seal was another
    // variable's, whose copies History alone reads as sealed.
    let working = tx
        .query(
            "SELECT working FROM config_environment WHERE id = ?1",
            &[environment.into()],
        )?
        .first()
        .ok_or_else(|| error::corrupt("Environment"))?
        .intent(0, "Working State")?;
    let rows: BTreeSet<(String, String)> = rows
        .iter()
        .filter(|(lineage, key)| {
            let mut now = working
                .services
                .iter()
                .filter(|service| service.lineage_id == *lineage)
                .flat_map(|service| &service.variables)
                .filter(|variable| variable.key == *key);
            match took {
                Took::Sealer => !now.any(|variable| !ledger::sealed(&variable.value)),
                Took::Seal => now.any(|variable| ledger::sealed(&variable.value)),
            }
        })
        .cloned()
        .collect();
    let rows = &rows;
    let mut held = empty::Held::new();
    if let Some(before) = before {
        empty::hold(&mut held, before, rows);
    }
    for read in rows::made_with_around(tx, environment)? {
        empty::hold(&mut held, &read.intent, rows);
    }
    Ok(held)
}

/// [`empty_sealed_below`] by the fingerprints in `held`.
fn empty_below(tx: &mut dyn Tx, below: &[String], held: &empty::Held) -> Result<(), RpcError> {
    if held.is_empty() {
        return Ok(());
    }
    for branch in below {
        let branch = branch.as_str();
        if let Some(read) = rows::made_with_of(tx, branch)? {
            let mut made_with = read.intent.clone();
            if empty::empty_held_in(&mut made_with, held) {
                read.replace(tx, &made_with)?;
            }
        }
    }
    Ok(())
}
