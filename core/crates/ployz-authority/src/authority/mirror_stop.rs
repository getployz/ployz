use crate::canonical::StepDigest;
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
use crate::{DockerVolumeName, MachineId, Namespace, OperationId, SealingPublicKey, SlotId};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct MirrorStopStep {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub proposal: ProposalRef,
    pub signer: SignerKey,
    pub volume_machine: MachineId,
    pub volume: DockerVolumeName,
    pub mirror_machine: MachineId,
    pub slot: SlotId,
}

impl Statement for MirrorStopStep {
    const PURPOSE: Purpose = Purpose::Workflow;
}

impl StepBody for MirrorStopStep {
    fn kind(&self) -> StepKind {
        StepKind::MirrorStop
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
        Ask::MirrorStop
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct MirrorStopTerms {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub volume_machine: MachineId,
    pub volume: DockerVolumeName,
    pub mirror_machine: MachineId,
    pub slot: SlotId,
    pub operation: OperationId,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
}

/// The step body each Server is handed, and the bundle a passkey answers, each canonical.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MirrorStopDraft {
    pub step: String,
    pub bundle: String,
}

impl MirrorStopStep {
    pub fn drafted(
        terms: &MirrorStopTerms,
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
            volume_machine: terms.volume_machine,
            volume: terms.volume.clone(),
            mirror_machine: terms.mirror_machine,
            slot: terms.slot,
        };
        let bundle = ProposalApproval {
            cluster: terms.cluster,
            environment: terms.namespace.clone(),
            operation: terms.operation,
            steps: vec![ProposalStep {
                index: 0,
                kind: StepKind::MirrorStop,
                digest: StepDigest::of(&super::canonical::to_canonical(&body)?),
            }],
            issued_at: terms.issued_at,
            expires_at: terms.expires_at,
            signer,
        };
        Ok((body, bundle))
    }

    /// The removal `terms` names as step 0 of a bundle `signer` answers.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn step(
        terms: &MirrorStopTerms,
        signer: SignerKey,
    ) -> Result<MirrorStopDraft, super::canonical::CanonicalError> {
        let (body, bundle) = Self::drafted(terms, signer)?;
        Ok(MirrorStopDraft {
            step: super::canonical::to_canonical(&body)?,
            bundle: super::canonical::to_canonical(&bundle)?,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MirrorEnd<'a> {
    /// The Mirror's Server, asked to stop slot `slot` of `volume`.
    Stop {
        volume: &'a DockerVolumeName,
        slot: SlotId,
    },
    /// The Volume's own Server, asked to let go of the holds for slot `slot` on `to`.
    Forget {
        volume: &'a DockerVolumeName,
        to: MachineId,
        slot: SlotId,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct MirrorStopFacts<'a> {
    pub trusted: &'a TrustedKeys,
    /// The Sealing public key this Machine holds, or `None` while it holds none.
    pub cluster: Option<SealingPublicKey>,
    pub machine: MachineId,
    /// This Machine's floored clock.
    pub now: Timestamp,
}

/// Check a removal on the Machine `facts` describes, at the end `end` names. It opens as
/// a step of a bundle a person's key or a full CLI key signed, never alone, inside the
/// bundle's window, names this Cluster, and names this Machine at that end with the very
/// Volume, slot and other Server the request names.
///
/// # Errors
/// Returns the opening's refusal, the window's, or a mismatch naming the Cluster, this
/// Machine, the Namespace or the Mirror.
pub fn verify(
    step: &Signed<MirrorStopStep>,
    end: MirrorEnd<'_>,
    facts: &MirrorStopFacts<'_>,
) -> Result<Approver, AuthorityRefusal> {
    let (body, by, cluster) = open_one_shot(step, facts.trusted, facts.cluster, facts.now)?;
    let (here, mirror) = match end {
        MirrorEnd::Stop { volume, slot } => (
            body.mirror_machine,
            body.volume == *volume && body.slot == slot,
        ),
        MirrorEnd::Forget { volume, to, slot } => (
            body.volume_machine,
            body.volume == *volume && body.slot == slot && body.mirror_machine == to,
        ),
    };
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::ThisMachine, here == facts.machine),
        (
            MismatchField::Namespace,
            Namespace::declared_volume_name(&body.volume)
                .and_then(|declared| DockerVolumeName::parse(declared).ok())
                .is_some_and(|declared| body.namespace.volume_name(&declared) == body.volume),
        ),
        (MismatchField::Mirror, mirror),
    ])?;
    Ok(by)
}

#[cfg(test)]
#[path = "mirror_stop_tests.rs"]
mod tests;
