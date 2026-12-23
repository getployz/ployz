//! A person's approval to delete, for good, named Docker Volumes that have no Trash on one
//! Server.
//!
//! A Docker name can be made again, so each Volume is named with the copy its Server said it
//! is: an approval sent again within its window never reaches a later Volume of that name.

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
use crate::{DockerVolumeName, MachineId, SealingPublicKey, VolumeIncarnation};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct VolumeCopyRef {
    pub name: DockerVolumeName,
    pub incarnation: VolumeIncarnation,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct VolumeDeleteApproval {
    pub cluster: SealingPublicKey,
    /// The one Machine it deletes on.
    pub machine: MachineId,
    /// Every Volume it deletes, sorted, each once.
    pub delete_volumes: Vec<VolumeCopyRef>,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    /// A Device, or `"passkey"` for a passkey's own prompt.
    pub signer: SignerKey,
}

impl Statement for VolumeDeleteApproval {
    const PURPOSE: Purpose = Purpose::Workflow;
    const TAKES_ASSERTION: bool = true;
}

/// What a client knows when it drafts an approval.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VolumeDeleteTerms {
    pub cluster: SealingPublicKey,
    pub machine: MachineId,
    pub volumes: Vec<VolumeCopyRef>,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
}

impl VolumeDeleteApproval {
    #[must_use]
    pub fn drafted(terms: VolumeDeleteTerms) -> Self {
        let mut delete_volumes = terms.volumes;
        delete_volumes.sort_unstable();
        delete_volumes.dedup();
        Self {
            cluster: terms.cluster,
            machine: terms.machine,
            delete_volumes,
            issued_at: terms.issued_at,
            expires_at: terms.issued_at.plus(MAX_LIFETIME_MILLIS),
            signer: terms.signer,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VolumeDeleteFacts<'a> {
    pub trusted: &'a TrustedKeys,
    /// The Sealing public key this Machine holds, or `None` while it holds none.
    pub cluster: Option<SealingPublicKey>,
    pub machine: MachineId,
    pub now: Timestamp,
}

/// Check `approval` lets this Machine delete every one of `volumes` now: signed by a Device
/// this Machine trusts or answered by a trusted passkey's own prompt, alone and not in a
/// bundle, naming this Cluster, this Machine and each of `volumes` by its copy. It may name
/// more, since a delete run again asks only for what the first left.
///
/// # Errors
/// Returns the first [`AuthorityRefusal`] found: an unsigned or badly signed approval, a
/// malformed body, an approver that isn't the signer the body names or whose kind doesn't
/// cover a delete, a body that rides a bundle, names another Cluster or Machine or leaves
/// out one of `volumes`, an invalid lifetime, or an expired window.
pub fn verify(
    approval: &Signed<VolumeDeleteApproval>,
    volumes: &[VolumeCopyRef],
    facts: &VolumeDeleteFacts<'_>,
) -> Result<Approver, AuthorityRefusal> {
    let approvers = approval.approvers(facts.trusted)?;
    if approval.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    let body = approval.open()?;
    let by = the_signer(approvers, body.signer)?;
    facts.trusted.covers(&by, Ask::VolumeDelete)?;
    let cluster = facts.cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::ThisMachine, body.machine == facts.machine),
        (
            MismatchField::DeletedVolumes,
            volumes
                .iter()
                .all(|volume| body.delete_volumes.contains(volume)),
        ),
    ])?;
    validity::verify(body.issued_at, body.expires_at, facts.now)?;
    Ok(by)
}

#[cfg(test)]
#[path = "volume_delete_tests.rs"]
mod tests;
