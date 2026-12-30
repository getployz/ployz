use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use ts_rs::TS;

use super::{
    bucket::{BucketFacts, BucketRecord, signed_by},
    canonical::{self, Timestamp},
    keys::{Purpose, Signed, SignerKey, Statement, signing_input},
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    trusted_key::PasskeyAssertion,
};
use crate::backup::RecordDigest;
use crate::{Namespace, SealingPublicKey, VolumeOrigin};

/// Where a bucket is. Its record's region and credentials can change without it becoming
/// another bucket.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BucketPlace {
    #[ts(type = "string")]
    pub endpoint: url::Url,
    pub bucket: String,
}

impl BucketRecord {
    #[must_use]
    pub fn place(&self) -> BucketPlace {
        BucketPlace {
            endpoint: self.endpoint.clone(),
            bucket: self.bucket.clone(),
        }
    }
}

/// A Volume as the person who signed saw it. Only `volume` says which data it is.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct NamedOrigin {
    pub volume: VolumeOrigin,
    pub namespace: Namespace,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum BackupEdit {
    /// Back these Volumes up to `bucket`, or stop with `None`.
    Volumes {
        volumes: Vec<NamedOrigin>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        bucket: Option<BucketPlace>,
    },
    RemoveBucket(BucketPlace),
}

/// A person's choice of which Volumes a bucket backs up, or that the Cluster stops using a
/// bucket. For one Volume or one bucket, the highest generation stands.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BackupChange {
    pub cluster: SealingPublicKey,
    #[ts(type = "number")]
    pub generation: u64,
    pub edit: BackupEdit,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
}

impl Statement for BackupChange {
    const PURPOSE: Purpose = Purpose::Workflow;
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum BackupApproval {
    Signed(Signed<BackupChange>),
    Passkey {
        body: String,
        assertion: PasskeyAssertion,
    },
}

impl BackupApproval {
    fn body(&self) -> &str {
        match self {
            Self::Signed(signed) => &signed.body,
            Self::Passkey { body, .. } => body,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadChange {
    pub change: BackupChange,
    pub digest: RecordDigest,
}

/// # Errors
/// As [`super::bucket::verify`], and as [`read`].
pub fn verify(
    approval: &BackupApproval,
    facts: &BucketFacts<'_>,
) -> Result<ReadChange, AuthorityRefusal> {
    let cluster = facts.cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    let read = read_unverified(approval, cluster)?;
    let signer = read.change.signer;
    match approval {
        BackupApproval::Signed(signed) => signed_by(signed, signer, facts.trusted)?,
        BackupApproval::Passkey { body, assertion } => {
            let challenge = sha2::Sha256::digest(signing_input(Purpose::Workflow, body)).into();
            super::bucket::answered_by(assertion, &challenge, signer, facts.trusted)?
        }
    };
    Ok(read)
}

/// The change `approval` holds, with its signature unchecked.
///
/// # Errors
/// Returns [`AuthorityRefusal::Malformed`] for a malformed body or one that names no Volume or
/// one twice, and a mismatch for a change to another Cluster.
pub fn read_unverified(
    approval: &BackupApproval,
    cluster: SealingPublicKey,
) -> Result<ReadChange, AuthorityRefusal> {
    let text = approval.body();
    let malformed = |problem: String| AuthorityRefusal::Malformed {
        purpose: Purpose::Workflow,
        problem,
    };
    let change: BackupChange =
        canonical::from_canonical(text).map_err(|error| malformed(error.to_string()))?;
    if let BackupEdit::Volumes { volumes, .. } = &change.edit {
        let distinct: BTreeSet<_> = volumes.iter().map(|named| named.volume).collect();
        if volumes.is_empty() || distinct.len() != volumes.len() {
            return Err(malformed("it must name each Volume once".to_owned()));
        }
    }
    first_mismatch([(MismatchField::Cluster, change.cluster == cluster)])?;
    Ok(ReadChange {
        digest: RecordDigest::of_body(text),
        change,
    })
}

#[cfg(test)]
#[path = "backups_tests.rs"]
mod tests;
