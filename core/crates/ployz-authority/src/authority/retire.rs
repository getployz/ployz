use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Approver, Purpose, Signed, SignerKey, Statement},
    open::open_one_shot,
    proposal::{ProposalApproval, ProposalRef, ProposalStep, StepBody, StepKind},
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
};
use crate::canonical::StepDigest;
use crate::{MachineId, Namespace, OperationId, SealingPublicKey, baton::ServiceBirth};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RetireStep {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub proposal: ProposalRef,
    pub signer: SignerKey,
    pub machine: MachineId,
    pub birth: ServiceBirth,
    /// The Baton number the Server holds.
    #[ts(type = "number")]
    pub number: u64,
    /// The line that number is on, `None` for the one no confirmation began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub branch: Option<StepDigest>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub never_started: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub branch: Option<StepDigest>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub never_started: bool,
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
            branch: terms.branch,
            never_started: terms.never_started,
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

    pub fn step(
        terms: &RetireTerms,
        signer: SignerKey,
    ) -> Result<RetireDraft, super::canonical::CanonicalError> {
        let (body, bundle) = Self::drafted(terms, signer)?;
        Ok(RetireDraft {
            step: super::canonical::to_canonical(&body)?,
            bundle: super::canonical::to_canonical(&bundle)?,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RetireFacts<'a> {
    pub trusted: &'a TrustedKeys,
    pub cluster: Option<SealingPublicKey>,
    pub machine: MachineId,
    pub now: Timestamp,
}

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
