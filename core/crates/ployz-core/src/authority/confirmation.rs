//! A person's signed yes to start a stateful Service past a Server that holds its Baton and
//! can't answer: a failover onto a Mirror's data, or Start anyway on a Server whose
//! successor went silent.
//!
//! It lowers protection, so only a passkey or a full CLI key signs it, and only as a step
//! of a bundle, inside the bundle's window. It names the Cluster, the Service birth, the
//! Server it goes past and the last Baton number seen there, the Server that starts, and
//! that Server's Volumes at their points. The step's digest names the branch it begins, so
//! a Server takes it once.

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
    baton::{MachineIds, Mount, Number, ServiceBirth, Skipped},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ConfirmationStep {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub proposal: ProposalRef,
    pub signer: SignerKey,
    /// The Service that starts on `target`, as its signed versions name it.
    pub service: ServiceName,
    pub birth: ServiceBirth,
    /// The Server the person goes past, and the last Baton number seen there.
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
    /// The Server that starts the Service.
    pub target: MachineId,
    pub volumes: Vec<ConfirmedVolume>,
}

/// A Server a confirmation goes past.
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
    /// The Volume's physical name on the target.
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

/// What a client knows when it drafts a confirmation: the Service and its birth, the
/// holder it goes past, from the Mirror or the earlier pass, and the target's Volumes.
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
    /// The confirmation `terms` names as step 0 of a bundle `signer` signs.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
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

    /// The confirmation `terms` names as step 0 of a bundle a passkey answers.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn passkey_step(
        terms: &ConfirmationTerms,
    ) -> Result<ConfirmationDraft, super::canonical::CanonicalError> {
        let (body, bundle) = Self::drafted(terms, SignerKey::Passkey(super::OwnPrompt::Passkey))?;
        Ok(ConfirmationDraft {
            step: super::canonical::to_canonical(&body)?,
            bundle: super::canonical::to_canonical(&bundle)?,
        })
    }

    /// The Baton's view of this confirmation, under `branch`, its digest.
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

/// Whether a confirmation's bundle window holds on this Machine's floored clock. A Server
/// takes a confirmation for the first time only while it is open, and answers a resend of
/// one it took whatever the window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfirmationWindow {
    Open,
    Closed,
}

/// A confirmation a person's key signed, as the target reads it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfirmationVerified {
    pub step: ConfirmationStep,
    pub by: Approver,
    /// The digest the bundle lists for the step: the branch it begins.
    pub digest: StepDigest,
    pub window: ConfirmationWindow,
}

#[derive(Clone, Copy, Debug)]
pub struct ConfirmationFacts<'a> {
    pub trusted: &'a TrustedKeys,
    /// The Sealing public key this Machine holds, or `None` while it holds none.
    pub cluster: Option<SealingPublicKey>,
    pub machine: MachineId,
    /// This Machine's floored clock.
    pub now: Timestamp,
}

/// Check a confirmation on the Machine `facts` describes. It opens as a step of a bundle
/// a passkey or a full CLI key signed, never alone and never by a CI or agent key, names
/// this Cluster and this Machine as the target, goes past another Server, and names each
/// Volume once, in the step's Namespace, as the birth's. The window is reported, not
/// refused: whether a closed window still answers is the Machine's record to say.
///
/// # Errors
/// Returns the opening's refusal, a bundle window that is malformed or not yet open, or a
/// mismatch naming the proposal, the Cluster, this Machine, the Namespace or the
/// confirmation's Servers and Volumes.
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
    let past = std::iter::once(&body.skipped)
        .chain(&body.before)
        .chain(&body.handing_to);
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
            !body.volumes.is_empty()
                && distinct
                && past.clone().all(|holder| holder.machine != body.target),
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

/// The confirmation `step` carries, as the bundle it rides in lists it, for a reader that
/// records what a Server already checked: the signature itself is the target's to verify.
///
/// # Errors
/// Returns a step that rides in no signed bundle, or one the bundle doesn't list.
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
