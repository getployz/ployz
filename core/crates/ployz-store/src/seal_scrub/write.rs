//! What a write that may seal a value runs afterwards, so no plain copy of the value
//! is left in the ledger's reach. The order inside each is the order the writes ran
//! in before they shared it.

use ployz_core::RpcError;
use ployz_core::config::SavedEnvironmentIntent;

use super::history;
use super::ledger::SealLedger;
use crate::id::EnvironmentId;
use crate::storage::Tx;

/// After Working State `working` replaced another: record what it seals.
pub(crate) fn after_working_write(
    tx: &mut dyn Tx,
    environment: &str,
    working: &SavedEnvironmentIntent,
) -> Result<(), RpcError> {
    SealLedger::record(tx, environment, working)
}

/// After `intent` became the next Saved revision: record what it seals, and scrub
/// every earlier version.
pub(crate) fn after_saved_write(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &SavedEnvironmentIntent,
) -> Result<(), RpcError> {
    SealLedger::record(tx, environment.as_str(), intent)?;
    history::scrub_sealed(tx, environment)
}
