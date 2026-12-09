use std::fmt;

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
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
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

#[must_use]
pub fn bucket_challenge(body: &str) -> [u8; 32] {
    sha2::Sha256::digest(signing_input(Purpose::Workflow, body)).into()
}

#[derive(Clone, Copy, Eq, Hash, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct RecordDigest([u8; 32]);

impl RecordDigest {
    #[must_use]
    pub fn of_body(body: &str) -> Self {
        Self(sha2::Sha256::digest(body.as_bytes()).into())
    }

    pub fn parse(value: &str) -> Result<Self, crate::ValueError> {
        crate::hex::decode(value).map(Self).ok_or_else(|| {
            crate::ValueError::new("bucket record digest", value, "64 lowercase hex digits")
        })
    }
}

impl fmt::Display for RecordDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::hex::write(&self.0, formatter)
    }
}

impl fmt::Debug for RecordDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "RecordDigest({self})")
    }
}

impl TryFrom<String> for RecordDigest {
    type Error = crate::ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<RecordDigest> for String {
    fn from(digest: RecordDigest) -> Self {
        digest.to_string()
    }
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
        BucketApproval::Passkey { assertion, .. } => {
            let passkey = facts
                .trusted
                .passkey_approval(assertion, &bucket_challenge(text))?;
            Approver::Passkey(passkey.passkey.code())
        }
        BucketApproval::Signed(signed) => {
            let approvers = signed.approvers(facts.trusted)?;
            if signed.proposal.is_some() {
                return Err(AuthorityRefusal::Mismatch {
                    field: MismatchField::Proposal,
                });
            }
            the_signer(approvers, record.signer)?
        }
    };
    if !by.signs_as(record.signer) {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Signer,
        });
    }
    facts.trusted.covers(&by, Ask::Backups)?;
    let cluster = facts.cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    first_mismatch([(MismatchField::Cluster, record.cluster == cluster)])?;
    Ok(VerifiedBucket {
        digest: RecordDigest::of_body(text),
        record,
        by,
    })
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
