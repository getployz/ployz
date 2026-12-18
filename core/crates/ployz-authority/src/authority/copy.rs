//! A person's approval to make one new Volume from a restore point of another, on the
//! Machine that holds the source's Writer.
//!
//! A Copy step widens what a Machine holds, so it is one-shot: it rides in a bundle, and
//! it starts a copy only while the bundle's window holds on the Machine's floored clock.
//! The Machine records the step before the copy starts, so the same step sent again may
//! finish a copy it began after the window closed, and never begins a second one. The
//! step names the new Volume's birth, which the copy carries as its origin once it lands,
//! so only a version that expects that birth mounts it. The step starts no Container; a
//! version in the same bundle does.

use crate::canonical::StepDigest;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Purpose, Signed, SignerKey, Statement},
    open::{bundle_window, in_namespace, open_approval},
    proposal::{ProposalApproval, ProposalRef, ProposalStep, StepBody, StepKind, listed_step},
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
    validity::CLOCK_SKEW_MILLIS,
};
use crate::{
    DockerVolumeName, MachineId, Namespace, OperationId, SealingPublicKey, SeedVolumeRequest,
    SnapshotGuid, VolumeBirth, VolumeOrigin, authority::RecordDigest, backup::ManifestDigest,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CopyStep {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub proposal: ProposalRef,
    pub signer: SignerKey,
    /// Where the copy is made: the Machine that holds the source's Writer, for a point.
    pub machine: MachineId,
    /// The source Volume's physical name.
    pub source: DockerVolumeName,
    /// The origin the source's point carries: its birth's, or [`VolumeOrigin::legacy`] of
    /// `source` for data from before births.
    pub origin: VolumeOrigin,
    pub point: SnapshotGuid,
    /// When the point was taken, to the second, as the source's snapshot records it.
    pub taken_at: Timestamp,
    /// The new Volume's physical name.
    pub into: DockerVolumeName,
    pub birth: VolumeBirth,
    /// The backup the copy is made from, read from the bucket instead of `source`'s
    /// snapshot. `point` and `taken_at` are then the backup's, and `machine` any Server
    /// of the Cluster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backup: Option<BackupSource>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BackupSource {
    #[ts(type = "string")]
    pub manifest: ManifestDigest,
    #[ts(type = "string")]
    pub record: RecordDigest,
}

impl Statement for CopyStep {
    const PURPOSE: Purpose = Purpose::Workflow;
}

impl StepBody for CopyStep {
    fn kind(&self) -> StepKind {
        StepKind::Copy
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
        match self.backup {
            Some(_) => Ask::Restore,
            None => Ask::Copy,
        }
    }
}

/// What a client knows when it drafts a restore: the point it copies, from the snapshot
/// list, and the new Volume, from the staged restore.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CopyTerms {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub machine: MachineId,
    pub source: DockerVolumeName,
    /// The birth the source's points carry; none for data from before births.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_birth: Option<VolumeBirth>,
    pub point: SnapshotGuid,
    pub taken_at: Timestamp,
    pub into: DockerVolumeName,
    pub birth: VolumeBirth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backup: Option<BackupSource>,
    /// The bucket Volume a backup comes from, when this Cluster holds no birth for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub origin: Option<VolumeOrigin>,
    pub operation: OperationId,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
}

/// The step body the Server is handed, and the bundle a passkey answers, each canonical.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct CopyDraft {
    pub step: String,
    pub bundle: String,
}

impl CopyStep {
    /// The restore `terms` names as step 0 of a bundle `signer` signs.
    ///
    /// # Errors
    /// Returns a source birth that has no canonical form, or a new birth that isn't
    /// restored onto `terms.machine` alone.
    pub fn drafted(
        terms: &CopyTerms,
        signer: SignerKey,
    ) -> Result<(Self, ProposalApproval), super::canonical::CanonicalError> {
        if !terms.birth.restores_onto(terms.machine) {
            return Err(super::canonical::CanonicalError::Parse(
                "a restore's birth names the Server it lands on as restored".into(),
            ));
        }
        let body = Self {
            cluster: terms.cluster,
            namespace: terms.namespace.clone(),
            proposal: ProposalRef {
                operation: terms.operation,
                index: 0,
            },
            signer,
            machine: terms.machine,
            source: terms.source.clone(),
            origin: match (terms.origin, &terms.source_birth) {
                (Some(origin), _) => origin,
                (None, Some(birth)) => VolumeOrigin::of(birth)?,
                (None, None) => VolumeOrigin::legacy(&terms.source),
            },
            point: terms.point,
            taken_at: terms.taken_at,
            into: terms.into.clone(),
            birth: terms.birth.clone(),
            backup: terms.backup,
        };
        let bundle = ProposalApproval {
            cluster: terms.cluster,
            environment: terms.namespace.clone(),
            operation: terms.operation,
            steps: vec![ProposalStep {
                index: 0,
                kind: StepKind::Copy,
                digest: StepDigest::of(&super::canonical::to_canonical(&body)?),
            }],
            issued_at: terms.issued_at,
            expires_at: terms.expires_at,
            signer,
        };
        Ok((body, bundle))
    }

    /// The restore `terms` names as step 0 of a bundle `signer` answers.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn step(
        terms: &CopyTerms,
        signer: SignerKey,
    ) -> Result<CopyDraft, super::canonical::CanonicalError> {
        let (body, bundle) = Self::drafted(terms, signer)?;
        Ok(CopyDraft {
            step: super::canonical::to_canonical(&body)?,
            bundle: super::canonical::to_canonical(&bundle)?,
        })
    }
}

/// What a Machine holds itself when a Copy step reaches it.
#[derive(Clone, Copy, Debug)]
pub struct CopyFacts<'a> {
    pub trusted: &'a TrustedKeys,
    /// The Sealing public key this Machine holds, or `None` while it holds none.
    pub cluster: Option<SealingPublicKey>,
    pub machine: MachineId,
    /// This Machine's floored clock.
    pub now: Timestamp,
}

/// Whether the step's bundle window holds on the Machine's floored clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyWindow {
    Open,
    Closed,
}

/// A Copy step this Machine accepted for the seed it rides on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CopyVerified {
    pub step: CopyStep,
    /// The digest the bundle lists for the step, which the Machine records it under.
    pub digest: StepDigest,
    pub window: CopyWindow,
    /// The last instant the window holds: the bundle's expiry plus the clock skew a
    /// Machine allows. Past it, a copy may finish but none starts.
    pub closes: Timestamp,
}

impl CopyVerified {
    /// The origin the new Volume carries once the copy lands.
    ///
    /// # Errors
    /// Returns a [`super::CanonicalError`] when the birth has no canonical form.
    pub fn origin(&self) -> Result<VolumeOrigin, super::CanonicalError> {
        VolumeOrigin::of(&self.step.birth)
    }
}

/// Check a Copy step against the seed it rides on, on the Machine `facts` describes. It
/// opens as a step of a bundle a person's key or a full CLI key signed, never alone and
/// never by a CI or agent key, names this Machine and Cluster, and copies `seed`'s point
/// of `seed`'s Volume into `seed`'s new Volume, both in the step's Namespace. The window
/// is reported, not refused: whether a closed window still lets the copy finish is the
/// Machine's record to say. The origin and time of the point are the source's dataset's
/// to say.
///
/// # Errors
/// Returns the opening's refusal, a bundle window that is malformed or not yet open, or a
/// mismatch naming the proposal, the Cluster, this Machine, the Namespace, the source,
/// the restore point or the new Volume, whose birth must be restored onto this Machine.
pub fn verify(
    step: &Signed<CopyStep>,
    seed: &SeedVolumeRequest,
    facts: &CopyFacts<'_>,
) -> Result<CopyVerified, AuthorityRefusal> {
    let Some(bundle) = step.proposal.as_deref() else {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    };
    let (body, _, cluster) = open_approval(step, facts.trusted, facts.cluster)?;
    let closes = bundle.open()?.expires_at.plus(CLOCK_SKEW_MILLIS);
    let window = match bundle_window(step, facts.now) {
        Ok(()) => CopyWindow::Open,
        Err(AuthorityRefusal::Expired) => CopyWindow::Closed,
        Err(refusal) => return Err(refusal),
    };
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::ThisMachine, body.machine == facts.machine),
        (
            MismatchField::Namespace,
            in_namespace(&body.namespace, &body.source)
                && in_namespace(&body.namespace, &body.into)
                && body.birth.namespace == body.namespace,
        ),
        (MismatchField::CopySource, body.source == seed.name),
        (MismatchField::RestorePoint, body.point == seed.guid),
        (
            MismatchField::CopyDestination,
            body.into == seed.into
                && body.into != body.source
                && body.birth.restores_onto(body.machine),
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
    Ok(CopyVerified {
        step: body,
        digest,
        window,
        closes,
    })
}

/// Open `step` as the step of its bundle it names, as [`verify`] does on a Machine, but
/// with no key to check a signature against: a step that rides alone, carries its own
/// signature, rides a bundle nothing signed, or isn't the bundle's step at the place it
/// names is refused. The Store records a Copy's birth only from a step that opens this
/// way, so a Copy no Server would take never claims a new Volume first.
///
/// # Errors
/// Returns [`AuthorityRefusal::Unsigned`] for a bundle with neither a signature nor a
/// passkey's answer, and [`AuthorityRefusal::Mismatch`] naming the proposal, the signer,
/// the step, the Cluster, the Environment, or the new Volume for a birth not restored onto
/// the step's Machine, or a malformed bundle or body.
pub fn open_listed(step: &Signed<CopyStep>) -> Result<CopyStep, AuthorityRefusal> {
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
    let body = listed_step(bundle, step)?;
    if !body.birth.restores_onto(body.machine) {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::CopyDestination,
        });
    }
    Ok(body)
}

#[cfg(test)]
#[path = "copy_tests.rs"]
mod tests;
