//! A person's signed yes to retire a Server a confirmation went past: it passes that
//! Server's Baton for one Service birth to nobody, so what runs there on the Service's
//! Volumes stops and never starts again.
//!
//! Only a passkey or a full CLI key signs it, as a step of a bundle, inside the bundle's
//! window. It names the Cluster, the Server, the Service birth and the Baton number held
//! there, so it retires that number once and nothing a later take brings.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Approver, Purpose, Signed, SignerKey, Statement},
    open::open_one_shot,
    proposal::{ProposalApproval, ProposalRef, ProposalStep, StepBody, StepDigest, StepKind},
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
};
use crate::{MachineId, Namespace, OperationId, SealingPublicKey, baton::ServiceBirth};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RetireStep {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub proposal: ProposalRef,
    pub signer: SignerKey,
    /// The Server that retires.
    pub machine: MachineId,
    pub birth: ServiceBirth,
    /// The Baton number the Server holds.
    #[ts(type = "number")]
    pub number: u64,
}

impl Statement for RetireStep {
    const PURPOSE: Purpose = Purpose::Workflow;
}

impl StepBody for RetireStep {
    fn kind(&self) -> StepKind {
        StepKind::Retire
    }
    fn place(&self) -> Option<ProposalRef> {
        Some(self.proposal)
    }
    fn signer(&self) -> SignerKey {
        self.signer
    }
    fn cluster(&self) -> SealingPublicKey {
        self.cluster
    }
    fn namespace(&self) -> Option<&Namespace> {
        Some(&self.namespace)
    }
    fn ask(&self) -> Ask<'_> {
        Ask::Retire
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RetireTerms {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub machine: MachineId,
    pub birth: ServiceBirth,
    #[ts(type = "number")]
    pub number: u64,
    pub operation: OperationId,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
}

/// The step body the Server is handed, and the bundle a passkey answers, each canonical.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RetireDraft {
    pub step: String,
    pub bundle: String,
}

impl RetireStep {
    /// The Retire `terms` names as step 0 of a bundle `signer` signs.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn drafted(
        terms: &RetireTerms,
        signer: SignerKey,
    ) -> Result<(Self, ProposalApproval), super::canonical::CanonicalError> {
        let body = Self {
            cluster: terms.cluster,
            namespace: terms.namespace.clone(),
            proposal: ProposalRef {
                operation: terms.operation,
                index: 0,
            },
            signer,
            machine: terms.machine,
            birth: terms.birth.clone(),
            number: terms.number,
        };
        let bundle = ProposalApproval {
            cluster: terms.cluster,
            environment: terms.namespace.clone(),
            operation: terms.operation,
            steps: vec![ProposalStep {
                index: 0,
                kind: StepKind::Retire,
                digest: StepDigest::of(&super::canonical::to_canonical(&body)?),
            }],
            issued_at: terms.issued_at,
            expires_at: terms.expires_at,
            signer,
        };
        Ok((body, bundle))
    }

    /// The Retire `terms` names as step 0 of a bundle a passkey answers.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn passkey_step(
        terms: &RetireTerms,
    ) -> Result<RetireDraft, super::canonical::CanonicalError> {
        let (body, bundle) = Self::drafted(terms, SignerKey::Passkey(super::OwnPrompt::Passkey))?;
        Ok(RetireDraft {
            step: super::canonical::to_canonical(&body)?,
            bundle: super::canonical::to_canonical(&bundle)?,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RetireFacts<'a> {
    pub trusted: &'a TrustedKeys,
    /// The Sealing public key this Machine holds, or `None` while it holds none.
    pub cluster: Option<SealingPublicKey>,
    pub machine: MachineId,
    /// This Machine's floored clock.
    pub now: Timestamp,
}

/// Check a Retire on the Machine `facts` describes. It opens as a step of a bundle a
/// passkey or a full CLI key signed, never alone and never by a CI or agent key, inside
/// the bundle's window, and names this Cluster, this Machine, and a birth in the step's
/// Namespace.
///
/// # Errors
/// Returns the opening's refusal, the window's, or a mismatch naming the Cluster, this
/// Machine or the Namespace.
pub fn verify(
    step: &Signed<RetireStep>,
    facts: &RetireFacts<'_>,
) -> Result<(RetireStep, Approver), AuthorityRefusal> {
    let (body, by, cluster) = open_one_shot(step, facts.trusted, facts.cluster, facts.now)?;
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::ThisMachine, body.machine == facts.machine),
        (
            MismatchField::Namespace,
            body.birth.namespace == body.namespace,
        ),
    ])?;
    Ok((body, by))
}

#[cfg(test)]
#[path = "retire_tests.rs"]
mod tests;
