//! A person's approval to take one Server out of its Cluster.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Approver, Purpose, Signed, SignerKey, Statement},
    open::the_signer,
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
    validity::{self, MAX_LIFETIME_MILLIS},
};
use crate::{MachineId, OperationId, SealingPublicKey};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RemovalApproval {
    pub cluster: SealingPublicKey,
    pub machine: MachineId,
    /// What the signer approved it as part of. No Machine reads it.
    pub operation: OperationId,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    pub signer: SignerKey,
}

impl Statement for RemovalApproval {
    const PURPOSE: Purpose = Purpose::Workflow;
    const TAKES_ASSERTION: bool = true;
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RemovalTerms {
    pub cluster: SealingPublicKey,
    pub machine: MachineId,
    pub operation: OperationId,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
}

impl RemovalApproval {
    #[must_use]
    pub fn drafted(terms: &RemovalTerms) -> Self {
        Self {
            cluster: terms.cluster,
            machine: terms.machine,
            operation: terms.operation,
            issued_at: terms.issued_at,
            expires_at: terms.issued_at.plus(MAX_LIFETIME_MILLIS),
            signer: terms.signer,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RemovalFacts<'a> {
    pub trusted: &'a TrustedKeys,
    pub cluster: Option<SealingPublicKey>,
    pub now: Timestamp,
}

/// Check `approval` lets this Member forget `machine` now: signed by a Device this Member
/// trusts or answered by a trusted passkey's own prompt, alone and not in a bundle, naming
/// this Cluster and `machine`.
///
/// # Errors
/// Returns the first [`AuthorityRefusal`] found: an unsigned or badly signed approval, a
/// malformed body, an approver that isn't the signer the body names or whose kind doesn't
/// cover a removal, a body that rides a bundle or names another Cluster or Machine, an
/// invalid lifetime, or an expired window.
pub fn verify(
    approval: &Signed<RemovalApproval>,
    machine: MachineId,
    facts: &RemovalFacts<'_>,
) -> Result<Approver, AuthorityRefusal> {
    let approvers = approval.approvers(facts.trusted)?;
    if approval.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    let body = approval.open()?;
    let by = the_signer(approvers, body.signer)?;
    facts.trusted.covers(&by, Ask::Removal)?;
    let cluster = facts.cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::Machine, body.machine == machine),
    ])?;
    validity::verify(body.issued_at, body.expires_at, facts.now)?;
    Ok(by)
}

#[cfg(test)]
#[path = "removal_tests.rs"]
mod tests;
