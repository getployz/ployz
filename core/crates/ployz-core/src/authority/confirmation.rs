use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Approver, Purpose, Signed, SignerKey, Statement},
    open::{bundle_window, open_approval},
    proposal::{
        ProposalApproval, ProposalRef, ProposalStep, StepBody, StepDigest, StepKind, listed_step,
    },
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
};
use crate::{
    DockerVolumeName, MachineId, Namespace, OperationId, SealingPublicKey, ServiceName, SlotId,
    SnapshotGuid, VolumeOrigin,
    baton::{MachineIds, Mount, Number, Record, ServiceBirth, Skipped, past_closed},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConfirmationStep {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub proposal: ProposalRef,
    pub signer: SignerKey,
    pub service: ServiceName,
    pub birth: ServiceBirth,
    pub skipped: SkippedHolder,
    /// Servers earlier confirmations went past, which the new holder keeps listing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<SkippedHolder>>")]
    pub before: Vec<SkippedHolder>,
    /// The Server a move that was running when this was drafted was handing `skipped`'s
    /// copy to, which may hold the number after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub handing_to: Option<SkippedHolder>,
    pub target: MachineId,
    pub volumes: Vec<ConfirmedVolume>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SkippedHolder {
    pub machine: MachineId,
    /// The last Baton number seen there.
    #[ts(type = "number")]
    pub number: u64,
}

/// One Volume the Service starts on, on the target, at the point a first start must find.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedVolume {
    pub name: DockerVolumeName,
    pub origin: VolumeOrigin,
    pub point: SnapshotGuid,
    /// When the point was taken, to the second: writes after it may be lost.
    pub taken_at: Timestamp,
    /// The Mirror the Volume lands from, on the target. Absent for a Volume the target
    /// already holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mirror: Option<ConfirmedMirror>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedMirror {
    /// The physical name of the Volume the Mirror copies.
    pub of: DockerVolumeName,
    pub slot: SlotId,
}

impl Statement for ConfirmationStep {
    const PURPOSE: Purpose = Purpose::Workflow;
}

impl StepBody for ConfirmationStep {
    fn kind(&self) -> StepKind {
        StepKind::Confirmation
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
        Ask::Confirmation
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConfirmationTerms {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub service: ServiceName,
    pub birth: ServiceBirth,
    pub skipped: SkippedHolder,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<SkippedHolder>>")]
    pub before: Vec<SkippedHolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub handing_to: Option<SkippedHolder>,
    pub target: MachineId,
    pub volumes: Vec<ConfirmedVolume>,
    pub operation: OperationId,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
}

/// The step body the target is handed, and the bundle a passkey answers, each canonical.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ConfirmationDraft {
    pub step: String,
    pub bundle: String,
}

impl ConfirmationStep {
    pub fn drafted(
        terms: &ConfirmationTerms,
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
            service: terms.service.clone(),
            birth: terms.birth.clone(),
            skipped: terms.skipped.clone(),
            before: terms.before.clone(),
            handing_to: terms.handing_to.clone(),
            target: terms.target,
            volumes: terms.volumes.clone(),
        };
        let bundle = ProposalApproval {
            cluster: terms.cluster,
            environment: terms.namespace.clone(),
            operation: terms.operation,
            steps: vec![ProposalStep {
                index: 0,
                kind: StepKind::Confirmation,
                digest: StepDigest::of(&super::canonical::to_canonical(&body)?),
            }],
            issued_at: terms.issued_at,
            expires_at: terms.expires_at,
            signer,
        };
        Ok((body, bundle))
    }

    pub fn passkey_step(
        terms: &ConfirmationTerms,
    ) -> Result<ConfirmationDraft, super::canonical::CanonicalError> {
        let (body, bundle) = Self::drafted(terms, SignerKey::Passkey(super::OwnPrompt::Passkey))?;
        Ok(ConfirmationDraft {
            step: super::canonical::to_canonical(&body)?,
            bundle: super::canonical::to_canonical(&bundle)?,
        })
    }

    #[must_use]
    pub fn baton(&self, branch: StepDigest) -> crate::baton::Confirmation<MachineIds> {
        let skipped = |holder: &SkippedHolder| Skipped {
            machine: holder.machine,
            number: Number(holder.number),
        };
        crate::baton::Confirmation {
            branch,
            target: self.target,
            skipped: skipped(&self.skipped),
            before: self.before.iter().map(skipped).collect(),
            handing_to: self.handing_to.as_ref().map(skipped),
            volumes: self
                .volumes
                .iter()
                .map(|volume| Mount {
                    volume: volume.origin,
                    point: Some(volume.point),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfirmationWindow {
    Open,
    Closed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfirmationVerified {
    pub step: ConfirmationStep,
    pub by: Approver,
    pub digest: StepDigest,
    pub window: ConfirmationWindow,
}

#[derive(Clone, Copy, Debug)]
pub struct ConfirmationFacts<'a> {
    pub trusted: &'a TrustedKeys,
    pub cluster: Option<SealingPublicKey>,
    pub machine: MachineId,
    pub now: Timestamp,
}

pub fn verify(
    step: &Signed<ConfirmationStep>,
    facts: &ConfirmationFacts<'_>,
) -> Result<ConfirmationVerified, AuthorityRefusal> {
    let Some(bundle) = step.proposal.as_deref() else {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    };
    let (body, by, cluster) = open_approval(step, facts.trusted, facts.cluster)?;
    let window = match bundle_window(step, facts.now) {
        Ok(()) => ConfirmationWindow::Open,
        Err(AuthorityRefusal::Expired) => ConfirmationWindow::Closed,
        Err(refusal) => return Err(refusal),
    };
    let distinct = body.volumes.iter().enumerate().all(|(at, volume)| {
        body.volumes
            .iter()
            .skip(at + 1)
            .all(|other| other.name != volume.name && other.origin != volume.origin)
    });
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::ThisMachine, body.target == facts.machine),
        (
            MismatchField::Namespace,
            body.birth.namespace == body.namespace
                && body.volumes.iter().all(|volume| {
                    in_namespace(&body.namespace, &volume.name)
                        && volume
                            .mirror
                            .as_ref()
                            .is_none_or(|mirror| in_namespace(&body.namespace, &mirror.of))
                }),
        ),
        (
            MismatchField::Confirmation,
            !body.volumes.is_empty() && distinct,
        ),
    ])?;
    let digest = bundle
        .open()?
        .steps
        .get(body.proposal.index as usize)
        .map(|listed| listed.digest)
        .ok_or(AuthorityRefusal::Mismatch {
            field: MismatchField::Step,
        })?;
    Ok(ConfirmationVerified {
        step: body,
        by,
        digest,
        window,
    })
}

/// Whether the target's own record for the Service closes each listing of the target among
/// the holders `step` goes past.
///
/// # Errors
/// A listing the target's record leaves open.
pub fn target_past_closed(
    step: &ConfirmationStep,
    own: Option<&Record<MachineIds>>,
) -> Result<(), AuthorityRefusal> {
    first_mismatch([(
        MismatchField::Confirmation,
        std::iter::once(&step.skipped)
            .chain(&step.before)
            .chain(&step.handing_to)
            .filter(|holder| holder.machine == step.target)
            .all(|holder| past_closed(own, &step.target, Number(holder.number))),
    )])
}

pub fn open_listed(step: &Signed<ConfirmationStep>) -> Result<ConfirmationStep, AuthorityRefusal> {
    let Some(bundle) = step.proposal.as_deref() else {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    };
    if bundle.signatures.is_empty() && bundle.assertions.is_empty() {
        return Err(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow,
        });
    }
    listed_step(bundle, step)
}

fn in_namespace(namespace: &Namespace, physical: &DockerVolumeName) -> bool {
    Namespace::declared_volume_name(physical)
        .and_then(|declared| DockerVolumeName::parse(declared).ok())
        .is_some_and(|declared| namespace.volume_name(&declared) == *physical)
}

#[cfg(test)]
#[path = "confirmation_tests.rs"]
mod tests;
