//! The Sealing Key's copies for each passkey and Device that declared where its copy is
//! sealed to, kept beside the backups so whoever holds the backups and one of those
//! holders can bring the key back. Each copy opens only with its holder's secret.

use ployz_core::{
    DeviceCode, RecoveryCopy, RecoveryRecipient, SealingPublicKey, authority::HolderRef,
    recovery_copy,
};
use serde::{Deserialize, Serialize};

use super::backup::BackupError;
use super::consumption::DeclaredHolder;
use super::{Error, LocalMachine};
use crate::bucket::{Bucket, holder_copy_key};
use crate::sealing_key::SealingKey;

/// One holder's copy as the bucket keeps it.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BucketHolderCopy {
    pub(crate) public_key: SealingPublicKey,
    pub(crate) holder: HolderRef,
    pub(crate) recipient: RecoveryRecipient,
    pub(crate) copy: RecoveryCopy,
}

/// The declared holders this Machine still trusts as a Device or passkey. A CI or agent
/// key never declares one, and a holder removed since is left out.
pub(crate) fn still_trusted(
    declared: Vec<DeclaredHolder>,
    trusted: &[DeviceCode],
) -> Vec<DeclaredHolder> {
    declared
        .into_iter()
        .filter(|holder| trusted.contains(&holder.code))
        .collect()
}

impl LocalMachine {
    /// The passkeys and Devices that hold a copy of this Cluster's Sealing Key, as this
    /// Machine was told. Empty before the Machine joins a Cluster.
    pub(crate) async fn recovery_holders(&self) -> Result<Vec<DeclaredHolder>, Error> {
        let record = self.record();
        let Some(cluster) = record.membership_cluster() else {
            return Ok(Vec::new());
        };
        let trusted: Vec<DeviceCode> = record
            .devices()
            .map(|device| device.code())
            .chain(record.passkeys().iter().map(|held| held.passkey.code()))
            .collect();
        Ok(still_trusted(
            self.approvals.declared_holders(cluster).await?,
            &trusted,
        ))
    }

    /// Write each holder's copy the bucket lacks. A copy already there for the same key
    /// and recipient is left as it is, so running this again writes nothing.
    pub(super) async fn keep_holder_copies(
        &self,
        bucket: &Bucket,
        key: &SealingKey,
    ) -> Result<usize, Error> {
        let mut written = 0;
        for holder in self.recovery_holders().await? {
            if keep_copy(bucket, key, holder).await? {
                written += 1;
            }
        }
        Ok(written)
    }
}

async fn keep_copy(
    bucket: &Bucket,
    key: &SealingKey,
    DeclaredHolder {
        code,
        holder,
        recipient,
    }: DeclaredHolder,
) -> Result<bool, BackupError> {
    let path = holder_copy_key(code);
    let public_key = key.public_key();
    let held = bucket.read(&path).await?;
    if let Some(held) = &held {
        let same = serde_json::from_slice::<BucketHolderCopy>(&held.bytes).is_ok_and(|kept| {
            kept.public_key == public_key && kept.recipient == recipient && kept.holder == holder
        });
        if same {
            return Ok(false);
        }
    }
    let Ok(copy) = recovery_copy::copy(key.secret(), &public_key, &recipient) else {
        tracing::warn!(%code, "a holder declared a recipient no copy can be sealed to");
        return Ok(false);
    };
    let bytes = serde_json::to_vec(&BucketHolderCopy {
        public_key,
        holder,
        recipient,
        copy,
    })
    .map_err(|error| BackupError::File(std::io::Error::other(error)))?;
    bucket.put(&path, bytes).await?;
    Ok(true)
}

#[cfg(test)]
#[path = "holder_copies_tests.rs"]
mod tests;
