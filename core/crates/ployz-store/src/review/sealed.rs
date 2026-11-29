//! Which variables an Environment ever sealed: History never brings plain text
//! back for one.

use std::collections::BTreeSet;

use ployz_core::RpcError;
use ployz_core::config::{
    SavedEnvironmentIntent, SavedVariableIntent, ValueFingerprint, ValuePart, VariableValue,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::scope::{self, EnvironmentRef};
use crate::seal_scrub::ledger::{SealLedger, sealed};
use crate::storage::Tx;
use crate::{Actor, EnvironmentId, EnvironmentSummary};

/// What sealed each variable since a baseline kept it, read once for every baseline
/// a review or discard compares Working State with: a Node Introduction, Applied
/// State, a submitted revision or Saved State, each of which may keep a plain
/// value from before the seal. A variable is sealed since when the Environment
/// holds it sealed now, or held it sealed before deleting or adding it again.
pub(crate) struct SealedSince<'env> {
    environment: &'env EnvironmentId,
    working: &'env SavedEnvironmentIntent,
    // Read only for a variable changed, deleted or added again: the ledger scans
    // every save.
    ledger: Option<SealLedger>,
}

impl<'env> SealedSince<'env> {
    pub(crate) const fn new(
        environment: &'env EnvironmentId,
        working: &'env SavedEnvironmentIntent,
    ) -> Self {
        Self {
            environment,
            working,
            ledger: None,
        }
    }

    /// Show sealed each plain value `baseline` keeps that is sealed since: a review
    /// never reads a sealed value back. The fingerprint stays, so the comparison
    /// still sees whether the value changed.
    pub(crate) fn hide(
        &mut self,
        tx: &mut dyn Tx,
        baseline: &mut SavedEnvironmentIntent,
    ) -> Result<(), RpcError> {
        self.each(tx, baseline, |was, _| {
            was.value = match ValueFingerprint::parse(was.value.stored_fingerprint()) {
                Ok(fingerprint) => VariableValue::Sealed {
                    ciphertext: None,
                    fingerprint,
                    generator: None,
                },
                Err(_) => VariableValue::NotSet,
            };
        })
    }

    /// Make Not set each plain value `baseline` keeps that [`Self::hide`] shows
    /// sealed: a discard brings the variable back sealed without a value, never as
    /// the earlier plain value. One the Environment holds sealed now, with a value,
    /// keeps its plain value, so the discard refuses to overwrite the sealed one, as
    /// it always has.
    pub(crate) fn unset(
        &mut self,
        tx: &mut dyn Tx,
        baseline: &mut SavedEnvironmentIntent,
    ) -> Result<(), RpcError> {
        self.each(tx, baseline, |was, held| {
            if held {
                return;
            }
            was.value = VariableValue::NotSet;
        })
    }

    /// Apply `seal` to each plain variable `baseline` keeps that is sealed since,
    /// with whether Working State holds it sealed now, with a value.
    fn each(
        &mut self,
        tx: &mut dyn Tx,
        baseline: &mut SavedEnvironmentIntent,
        seal: impl Fn(&mut SavedVariableIntent, bool),
    ) -> Result<(), RpcError> {
        let Self {
            environment,
            working,
            ledger,
        } = self;
        for service in &mut baseline.services {
            let now = working
                .services
                .iter()
                .find(|now| now.id == service.id)
                .map(|now| &now.variables);
            for was in &mut service.variables {
                if sealed(&was.value) {
                    continue;
                }
                let now = now.and_then(|now| {
                    now.iter()
                        .find(|now| now.id == was.id)
                        .or_else(|| now.iter().find(|now| now.key == was.key))
                });
                let sealed_now = match now {
                    Some(now)
                        if now.id == was.id
                            && now.key == was.key
                            && now.value.holds_same(&was.value) =>
                    {
                        false
                    }
                    Some(now) if sealed(&now.value) => true,
                    // Changed in place: never sealed here, as a sealed value never turns plain.
                    Some(now) if now.id == was.id => false,
                    Some(_) | None => {
                        if ledger.is_none() {
                            *ledger = Some(SealLedger::load(tx, environment.as_str())?);
                        }
                        ledger.as_ref().is_some_and(|ledger| match now {
                            Some(_) => ledger.holds_id(&service.id, was),
                            None => ledger.holds(&service.id, was),
                        })
                    }
                };
                if sealed_now {
                    // Only a sealed value is kept: one Not set has nothing to keep.
                    seal(
                        was,
                        now.is_some_and(|now| matches!(now.value, VariableValue::Sealed { .. })),
                    );
                }
            }
        }
        Ok(())
    }
}

/// Whether a template reads a name in `names`. By key alone, whatever Service owns
/// it, so a shared key counts.
fn reads_any(value: &VariableValue, names: &BTreeSet<String>) -> bool {
    value.parts().iter().any(|part| match part {
        ValuePart::Ref { key, .. } => names.contains(key),
        ValuePart::Text { .. } => false,
    })
}

pub(crate) fn names(tx: &mut dyn Tx, environment: &str) -> Result<BTreeSet<String>, RpcError> {
    let mut names = BTreeSet::new();
    for row in tx.query(
        "SELECT key FROM config_sealed_variable WHERE environment_id = ?1",
        &[environment.into()],
    )? {
        names.insert(row.text(0)?.to_owned());
    }
    let mut intents = super::saved::intents(tx, environment)?;
    for row in tx.query(
        "SELECT working FROM config_environment WHERE id = ?1",
        &[environment.into()],
    )? {
        intents.push(row.intent(0, "Working State")?);
    }
    let variables: Vec<_> = intents
        .iter()
        .flat_map(|intent| &intent.services)
        .flat_map(|service| &service.variables)
        .collect();
    names.extend(
        variables
            .iter()
            .filter(|variable| sealed(&variable.value))
            .map(|variable| variable.key.clone()),
    );
    // A template carries a Sealed value only through a reference, maybe via another
    // template: one reading only plain values resolves plain and is shown.
    loop {
        let reading: Vec<_> = variables
            .iter()
            .filter(|variable| !names.contains(&variable.key) && reads_any(&variable.value, &names))
            .map(|variable| variable.key.clone())
            .collect();
        if reading.is_empty() {
            return Ok(names);
        }
        names.extend(reading);
    }
}

/// The variable names under which an Environment's Containers may hold Sealed values.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SealedNamesQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct SealedNamesView {
    /// The Environment, at the revision read.
    pub environment: EnvironmentSummary,
    /// Every name ever Sealed in it, and every template that reads one, across its
    /// Services.
    pub names: BTreeSet<String>,
}

pub(crate) fn names_view(
    tx: &mut dyn Tx,
    who: &Actor,
    q: &SealedNamesQuery,
) -> Result<SealedNamesView, RpcError> {
    let environment = scope::environment(tx, who, &q.environment)?;
    let names = names(tx, environment.summary.id.as_str())?;
    Ok(SealedNamesView {
        environment: environment.summary,
        names,
    })
}
