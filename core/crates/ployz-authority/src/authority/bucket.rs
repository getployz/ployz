use crate::backup::RecordDigest;

use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use ts_rs::TS;

use super::{
    canonical::{self, Timestamp},
    keys::{Approver, Purpose, Signed, SignerKey, Statement, signing_input},
    open::the_signer,
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::{PasskeyAssertion, TrustedKeys},
};
use crate::{Ciphertext, SealingPublicKey};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BucketRecord {
    pub cluster: SealingPublicKey,
    pub generation: u64,
    #[ts(type = "string")]
    pub endpoint: url::Url,
    pub bucket: String,
    pub region: String,
    pub credentials: Ciphertext,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
}

impl Statement for BucketRecord {
    const PURPOSE: Purpose = Purpose::Workflow;
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum BucketApproval {
    Signed(Signed<BucketRecord>),
    Passkey {
        body: String,
        assertion: PasskeyAssertion,
    },
}

impl BucketApproval {
    fn body(&self) -> &str {
        match self {
            Self::Signed(signed) => &signed.body,
            Self::Passkey { body, .. } => body,
        }
    }
}

/// Where the bucket `approval` names is, with its signature unchecked.
#[must_use]
pub fn place(approval: &BucketApproval) -> Option<super::BucketPlace> {
    parse(approval.body()).ok().map(|record| record.place())
}

#[must_use]
pub fn bucket_challenge(body: &str) -> [u8; 32] {
    sha2::Sha256::digest(signing_input(Purpose::Workflow, body)).into()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedBucket {
    pub record: BucketRecord,
    pub digest: RecordDigest,
    pub by: Approver,
}

#[derive(Clone, Copy, Debug)]
pub struct BucketFacts<'a> {
    pub cluster: Option<SealingPublicKey>,
    pub trusted: &'a TrustedKeys,
}

/// # Errors
/// Returns the first [`AuthorityRefusal`] found: a malformed body, a signature problem, a
/// signer other than the one the body names, an approver whose kind doesn't cover a backup
/// bucket, or a record naming another Cluster.
pub fn verify(
    approval: &BucketApproval,
    facts: &BucketFacts<'_>,
) -> Result<VerifiedBucket, AuthorityRefusal> {
    let text = approval.body();
    let record = parse(text)?;
    let by = match approval {
        BucketApproval::Passkey { assertion, .. } => answered_by(
            assertion,
            &bucket_challenge(text),
            record.signer,
            facts.trusted,
        )?,
        BucketApproval::Signed(signed) => signed_by(signed, record.signer, facts.trusted)?,
    };
    let cluster = facts.cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    first_mismatch([(MismatchField::Cluster, record.cluster == cluster)])?;
    Ok(VerifiedBucket {
        digest: RecordDigest::of_body(text),
        record,
        by,
    })
}

pub(super) fn signed_by<T: Statement>(
    signed: &Signed<T>,
    signer: SignerKey,
    trusted: &TrustedKeys,
) -> Result<Approver, AuthorityRefusal> {
    let approvers = signed.approvers(trusted)?;
    if signed.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    covering(the_signer(approvers, signer)?, signer, trusted)
}

pub(super) fn answered_by(
    assertion: &PasskeyAssertion,
    challenge: &[u8; 32],
    signer: SignerKey,
    trusted: &TrustedKeys,
) -> Result<Approver, AuthorityRefusal> {
    let passkey = trusted.passkey_approval(assertion, challenge)?;
    covering(Approver::Passkey(passkey.passkey.code()), signer, trusted)
}

fn covering(
    by: Approver,
    signer: SignerKey,
    trusted: &TrustedKeys,
) -> Result<Approver, AuthorityRefusal> {
    if !by.signs_as(signer) {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Signer,
        });
    }
    trusted.covers(&by, Ask::Backups)?;
    Ok(by)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstalledBucket {
    pub record: BucketRecord,
    pub digest: RecordDigest,
}

/// A record some Server of this Cluster already took after [`verify`]: its signer need not
/// be trusted still, so removing a Device leaves the bucket it set in use.
///
/// # Errors
/// Returns [`AuthorityRefusal::Malformed`] for a malformed body, and a mismatch for a record
/// naming another Cluster.
pub fn installed(
    approval: &BucketApproval,
    cluster: SealingPublicKey,
) -> Result<InstalledBucket, AuthorityRefusal> {
    let text = approval.body();
    let record = parse(text)?;
    first_mismatch([(MismatchField::Cluster, record.cluster == cluster)])?;
    Ok(InstalledBucket {
        digest: RecordDigest::of_body(text),
        record,
    })
}

fn parse(text: &str) -> Result<BucketRecord, AuthorityRefusal> {
    canonical::from_canonical(text).map_err(|error| AuthorityRefusal::Malformed {
        purpose: Purpose::Workflow,
        problem: error.to_string(),
    })
}

#[cfg(test)]
#[path = "bucket_tests.rs"]
mod tests;
