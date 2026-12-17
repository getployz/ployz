//! Write a Cluster setting through the same admission turn as received ones.

use ployz_core::{
    CertificateHost, ClusterName, IngressDoors,
    authority::{BucketApproval, bucket},
};

use super::{Error, LocalMachine, backup::BackupError};
use crate::machine::waypost::setting::{CertificateFingerprint, Value};

impl LocalMachine {
    /// Replaces every change to the same subject this Server holds, so an
    /// explicit write also settles a conflict. Returns whether anything changed.
    /// Runs in the caller's authorization turn, so a held request cannot
    /// write after its caller is revoked.
    async fn write_setting(&self, value: Value) -> Result<bool, Error> {
        self.finish_mutation(move |local| async move {
            Ok(local
                .owner
                .mutate(move |store| store.write_setting(value))
                .await??)
        })
        .await
    }

    pub(crate) async fn set_cluster_name(&self, name: ClusterName) -> Result<bool, Error> {
        self.write_setting(Value::Name(name)).await
    }

    /// `None` clears the declaration.
    pub(crate) async fn set_cluster_doors(
        &self,
        doors: Option<IngressDoors>,
    ) -> Result<bool, Error> {
        if doors.as_ref().is_some_and(|doors| !doors.is_known()) {
            return Err(Error::Unavailable(
                "This release doesn't know every Door in the change.",
            ));
        }
        self.write_setting(Value::Doors(doors)).await
    }

    /// Keep the customer's original approval. The credentials inside stay
    /// sealed to the Cluster's Sealing Key.
    pub(crate) async fn publish_bucket(&self, approval: BucketApproval) -> Result<(), Error> {
        let record = self.record();
        let verified = bucket::verify(
            &approval,
            &bucket::BucketFacts {
                cluster: record.membership_cluster,
                trusted: &record.trusted_keys(),
            },
        )
        .map_err(BackupError::Refused)?;
        if let (Ok(Some(held)), Some(cluster)) =
            (record.bucket_approval(), record.membership_cluster)
            && let Ok(held) = bucket::installed(&held, cluster)
            && held.digest != verified.digest
            && held.record.generation >= verified.record.generation
        {
            return Err(BackupError::Older {
                held: held.record.generation,
                offered: verified.record.generation,
            }
            .into());
        }
        // The caller already holds a turn. Take the record turn only.
        self.owner
            .mutate(move |store| store.write_setting(Value::Bucket(Box::new(approval))))
            .await??;
        Ok(())
    }

    /// `None` hands the hostname back to ACME.
    pub(crate) async fn set_certificate_policy(
        &self,
        host: CertificateHost,
        fingerprint: Option<CertificateFingerprint>,
    ) -> Result<bool, Error> {
        self.write_setting(Value::Certificate { host, fingerprint })
            .await
    }
}
