//! The bundle a person signs once over an ordered plan of steps, and the check a Machine
//! runs when one step of that plan reaches it.
//!
//! Each step is a body nobody signed: a [`super::ServiceVersion`], a
//! [`super::JoinApproval`], a [`super::KeyStep`], a [`super::AutoDeployRule`] or a
//! [`super::CopyStep`]. What vouches for it is the bundle in
//! its envelope: a signed list of step digests in order. A Machine checks
//! that its step sits in the bundle at the index the step names, with the same kind, and
//! that the body it was handed hashes to that digest. Cloud can carry a step but cannot
//! add or alter one. A Machine sees only its own step, so the order Cloud runs the steps
//! in, and whether it runs them all, stays Cloud's.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Approver, Purpose, Signed, SignerKey, Statement},
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
};
use crate::canonical::StepDigest;
use crate::{Namespace, OperationId, SealingPublicKey};

/// What one step of a proposal runs, and how long the bundle's signature carries it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// A [`super::ServiceVersion`]. It stands after the bundle's window ends. Written
    /// `deploy`, as 0.4 betas signed it.
    #[serde(rename = "deploy")]
    Version,
    /// A [`super::JoinApproval`]. One-shot: only inside the bundle's window.
    Join,
    /// A [`super::KeyStep`]. A trust is one-shot; a removal stands.
    Key,
    /// A [`super::AutoDeployRule`]. It stands after the bundle's window ends.
    Source,
    /// A [`super::CopyStep`]. One-shot: it starts a copy only inside the bundle's window,
    /// and a copy it started may finish after.
    Copy,
    /// A [`super::MirrorStopStep`]. One-shot: only inside the bundle's window.
    MirrorStop,
    /// A [`super::ConfirmationStep`]. One-shot: a Server takes it first only inside the
    /// bundle's window, and answers a resend after.
    Confirmation,
    /// A [`super::RetireStep`]. One-shot: only inside the bundle's window.
    Retire,
}

/// One step of a proposal: its place in the order, what it runs, and the digest of the
/// step body a Machine must be handed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ProposalStep {
    pub index: u32,
    pub kind: StepKind,
    pub digest: StepDigest,
}

/// A person approves an ordered plan of steps in one Cluster and Environment, under one
/// operation with a bounded lifetime.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ProposalApproval {
    pub cluster: SealingPublicKey,
    pub environment: Namespace,
    pub operation: OperationId,
    /// Non-empty, with `steps[i].index == i`.
    #[serde(deserialize_with = "dense_steps")]
    pub steps: Vec<ProposalStep>,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    pub signer: SignerKey,
}

fn dense_steps<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ProposalStep>, D::Error> {
    let steps = Vec::<ProposalStep>::deserialize(deserializer)?;
    if steps.is_empty() {
        return Err(serde::de::Error::custom("a proposal needs a step"));
    }
    if steps
        .iter()
        .enumerate()
        .any(|(place, step)| u32::try_from(place).ok() != Some(step.index))
    {
        return Err(serde::de::Error::custom(
            "steps must be numbered from 0 in order",
        ));
    }
    Ok(steps)
}

impl Statement for ProposalApproval {
    const PURPOSE: Purpose = Purpose::Workflow;
    const TAKES_ASSERTION: bool = true;
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
}

/// Where a step body says it sits: which proposal, and at which index.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ProposalRef {
    pub operation: OperationId,
    pub index: u32,
}

impl ProposalRef {
    pub(super) fn first(operation: OperationId) -> Self {
        Self {
            operation,
            index: 0,
        }
    }
}

/// A statement a proposal may list as one of its steps.
pub(super) trait StepBody: Statement {
    fn kind(&self) -> StepKind;
    /// Where the body says it sits, absent from a single approval.
    fn place(&self) -> Option<ProposalRef>;
    fn signer(&self) -> SignerKey;
    fn cluster(&self) -> SealingPublicKey;
    /// `None` for a step that changes the whole Cluster, which no Environment bounds.
    fn namespace(&self) -> Option<&Namespace>;
    /// What the step asks of the key that signed it.
    fn ask(&self) -> Ask<'_>;

    fn single_step(
        &self,
        issued_at: Timestamp,
        expires_at: Timestamp,
    ) -> Result<(String, ProposalApproval), super::canonical::CanonicalError> {
        let Some(ProposalRef {
            operation,
            index: 0,
        }) = self.place()
        else {
            return Err(super::canonical::CanonicalError::Parse(
                "a one-step proposal needs a body at index zero".into(),
            ));
        };
        let step = super::canonical::to_canonical(self)?;
        let bundle = ProposalApproval {
            cluster: self.cluster(),
            environment: self.namespace().cloned().unwrap_or_else(Namespace::system),
            operation,
            steps: vec![ProposalStep {
                index: 0,
                kind: self.kind(),
                digest: StepDigest::of(&step),
            }],
            issued_at,
            expires_at,
            signer: self.signer(),
        };
        Ok((step, bundle))
    }
}

pub(super) struct ApprovedStep<T> {
    pub(super) body: T,
    pub(super) by: Approver,
    pub(super) cluster: SealingPublicKey,
    pub(super) digest: StepDigest,
    pub(super) issued_at: Timestamp,
    pub(super) expires_at: Timestamp,
}

impl<T> ApprovedStep<T> {
    pub(super) fn window(&self, now: Timestamp) -> Result<(), AuthorityRefusal> {
        super::validity::verify(self.issued_at, self.expires_at, now)
    }

    pub(super) fn into_parts(self) -> (T, Approver, SealingPublicKey) {
        (self.body, self.by, self.cluster)
    }
}

fn bundle<T>(step: &Signed<T>) -> Result<&Signed<ProposalApproval>, AuthorityRefusal> {
    step.proposal.as_deref().ok_or(AuthorityRefusal::Mismatch {
        field: MismatchField::Proposal,
    })
}

fn check_envelope<T>(
    step: &Signed<T>,
    bundle: &Signed<ProposalApproval>,
) -> Result<(), AuthorityRefusal> {
    first_mismatch([(
        MismatchField::Proposal,
        step.signatures.is_empty() && bundle.proposal.is_none(),
    )])
}

pub(super) fn open_step<T: StepBody>(
    step: &Signed<T>,
    trusted: &TrustedKeys,
    cluster: Option<SealingPublicKey>,
) -> Result<ApprovedStep<T>, AuthorityRefusal> {
    let bundle = bundle(step)?;
    check_envelope(step, bundle)?;
    let approvers = bundle.approvers(trusted)?;
    let plan = bundle.open()?;
    let body = step.open()?;
    let cluster = cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    let by = Approver::named(approvers, plan.signer)?;
    let digest = placed(&plan, step, &body)?;
    trusted.covers(&by, body.ask())?;
    Ok(ApprovedStep {
        body,
        by,
        cluster,
        digest,
        issued_at: plan.issued_at,
        expires_at: plan.expires_at,
    })
}

pub(super) fn listed_step<T: StepBody>(step: &Signed<T>) -> Result<T, AuthorityRefusal> {
    let bundle = bundle(step)?;
    if bundle.signatures.is_empty() && bundle.assertions.is_empty() {
        return Err(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow,
        });
    }
    check_envelope(step, bundle)?;
    let plan = bundle.open()?;
    let body = step.open()?;
    placed(&plan, step, &body)?;
    Ok(body)
}

fn placed<T: StepBody>(
    plan: &ProposalApproval,
    step: &Signed<T>,
    body: &T,
) -> Result<StepDigest, AuthorityRefusal> {
    let place = body
        .place()
        .filter(|place| place.operation == plan.operation);
    let listed = place.and_then(|place| plan.steps.get(place.index as usize));
    let digest = StepDigest::of(&step.body);
    first_mismatch([
        (MismatchField::Signer, body.signer() == plan.signer),
        (MismatchField::Proposal, place.is_some()),
        (
            MismatchField::Step,
            listed.is_some_and(|listed| listed.kind == body.kind() && listed.digest == digest),
        ),
        (MismatchField::Cluster, plan.cluster == body.cluster()),
        (
            MismatchField::Environment,
            body.namespace()
                .is_none_or(|namespace| &plan.environment == namespace),
        ),
    ])?;
    Ok(digest)
}

/// A bundle for a test that needs only an envelope to ride one.
#[cfg(test)]
pub(super) fn stub_bundle() -> Box<Signed<ProposalApproval>> {
    let at = |millis| Timestamp::from_millis(millis).unwrap();
    let bundle = ProposalApproval {
        cluster: SealingPublicKey::from_bytes([9; 32]),
        environment: Namespace::parse("app").unwrap(),
        operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        steps: vec![ProposalStep {
            index: 0,
            kind: StepKind::Version,
            digest: StepDigest::of("a step"),
        }],
        issued_at: at(100_000),
        expires_at: at(1_000_000),
        signer: SignerKey::Device(crate::DeviceKey::from_bytes([1; 32])),
    };
    Box::new(Signed::unsigned(&bundle).unwrap())
}
