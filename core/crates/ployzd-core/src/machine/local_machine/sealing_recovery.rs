//! Backing up the Cluster's Sealing Key and recovering it onto this Machine after its
//! key file is lost.
//!
//! The Cluster's Sealing public key is the one this Machine enrolled under
//! ([`membership_cluster`](crate::machine::LocalMachineRecord::membership_cluster)). Recovery,
//! a recovery hand-off and Install keep only the key behind it, so none of them can found,
//! replace or rename the Cluster. [`keep`] decides that for all three.
//!
//! The code never comes through the Ployz Cloud management tunnel: Cloud stores
//! the backup, so a Machine refuses Wrap and Recover from a Cloud-routed caller.

use std::io;

use ployz_core::{
    CopyFrom, EnrollForRecoveryRequest, Enrolled, RECOVER_WITH_COPY_CAPABILITY,
    RecoverSealingKeyRequest, RecoverWithCopyRequest, RecoveryCode, SealingKeyBackup,
    SealingKeyRecovered, SealingKeyWrapped, SealingPublicKey, WRAP_RECOVERY_COPY_CAPABILITY,
    WrapRecoveryCopyRequest, WrapRecoveryCopyResponse, WrapSealingKeyRequest,
    authority::{
        AuthorityRefusal, Declared, RecoveryFacts, Timestamp, verify_declaration, verify_recover,
    },
    recovery_copy,
    sealing_backup::{self, BackupError},
};
use thiserror::Error as ThisError;

use super::LocalMachine;
use crate::sealing_key::{KeyFile, SealingKey};

/// Why Wrap or Recover refused. The RPC adapter maps these once.
#[derive(Debug, ThisError)]
pub enum Error {
    #[error("a recovery code is accepted only over a direct connection to this Machine")]
    CloudRouted,
    #[error("this Machine's Sealing Key could not be read")]
    Unreadable(#[source] io::Error),
    #[error("this Machine's Sealing Key could not be written")]
    Unwritable(#[source] io::Error),
    #[error("this Machine holds no Sealing Key")]
    NotHeld,
    #[error("the Cluster names no Sealing Key to recover")]
    NothingAwaited,
    #[error("no recovery backup was sent and this Machine was not founded with one")]
    NoBackup,
    #[error("the recovery backup is malformed")]
    Malformed,
    #[error("the recovery backup holds a different Sealing Key than {0}")]
    OtherKey(SealingPublicKey),
    #[error("the recovery code does not open this backup")]
    WrongCode,
    #[error("this Machine holds Sealing public key {held}, not {recovered}")]
    HeldAnother {
        held: SealingPublicKey,
        recovered: SealingPublicKey,
    },
    #[error(
        "this Server copies or recovers its Sealing Key only for a passkey or Device it trusts"
    )]
    Refused {
        capability: &'static str,
        #[source]
        refusal: AuthorityRefusal,
    },
    #[error("this key declared a newer recovery recipient for this Sealing Key")]
    Superseded,
    #[error("the declared recovery recipient is not one a Sealing Key can be copied to")]
    LowOrderRecipient,
    #[error("the Sealing Key handed to this Machine does not open as {0}")]
    HandOffUnopenable(SealingPublicKey),
}

/// The Sealing Key wrapped under a recovery code, so a Cluster that lost every holder can
/// open its sealed values again.
#[must_use]
pub fn back_up(key: &SealingKey, code: &RecoveryCode) -> SealingKeyBackup {
    sealing_backup::back_up(key.secret(), code)
}

/// Opens `backup` with `code`, only if it holds the key behind `expected`.
fn restore(
    backup: &SealingKeyBackup,
    code: &RecoveryCode,
    expected: SealingPublicKey,
) -> Result<SealingKey, Error> {
    let key = sealing_backup::open(backup, code)
        .map(|secret| SealingKey::from_secret(*secret))
        .map_err(|error| match error {
            BackupError::Malformed => Error::Malformed,
            BackupError::WrongCode => Error::WrongCode,
        })?;
    if key.public_key() == expected {
        Ok(key)
    } else {
        Err(Error::OtherKey(expected))
    }
}

/// What to do with a Sealing Key this Machine opened.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Keep {
    /// The key file already holds it.
    Held,
    /// No key file, or one that is not 32 bytes and so holds no key: write it.
    Write,
}

/// Why an opened Sealing Key may not be kept.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Conflict {
    /// This Machine enrolled under no Cluster Sealing key, so nothing names the key to keep.
    NoCluster,
    /// The opened key is not the Cluster's, named here.
    NotCluster(SealingPublicKey),
    /// The key file holds this other key, which is never overwritten.
    HeldAnother(SealingPublicKey),
}

/// Whether this Machine keeps `opened`, given the Cluster key it enrolled under and its key
/// file. The one decision Recover, a recovery hand-off and Install share: only the Cluster's
/// own key, and never over another key.
pub(super) fn keep(
    cluster: Option<SealingPublicKey>,
    file: KeyFile<SealingPublicKey>,
    opened: SealingPublicKey,
) -> Result<Keep, Conflict> {
    let cluster = cluster.ok_or(Conflict::NoCluster)?;
    if opened != cluster {
        return Err(Conflict::NotCluster(cluster));
    }
    match file {
        KeyFile::Held(held) if held == opened => Ok(Keep::Held),
        KeyFile::Held(held) => Err(Conflict::HeldAnother(held)),
        KeyFile::Absent | KeyFile::Unusable => Ok(Keep::Write),
    }
}

impl LocalMachine {
    /// Found a Cluster that holds no Sealing Key and waits for the one `recovery` names, its
    /// own installation with a fresh roster. Only a Full caller on a direct connection founds
    /// one, as only such a caller sends the code that ends the wait.
    ///
    /// # Errors
    ///
    /// Returns [`super::Error::NeedsFullScope`] for an Operator, [`Error::CloudRouted`]
    /// through the management tunnel, and otherwise as [`LocalMachine::enroll`] does.
    pub async fn enroll_for_recovery(
        &self,
        EnrollForRecoveryRequest { enroll, recovery }: EnrollForRecoveryRequest,
    ) -> Result<Enrolled, super::Error> {
        self.finish_mutation(move |local| async move {
            if local.full_caller()?.cloud_routed() {
                return Err(Error::CloudRouted.into());
            }
            local.enroll_admitted(enroll, Some(recovery)).await
        })
        .await
    }

    /// Wrap this Machine's Sealing Key under the caller's recovery code.
    ///
    /// # Errors
    ///
    /// Returns [`super::Error::NeedsFullScope`] for an Operator, [`Error::CloudRouted`]
    /// through the management tunnel and [`Error::NotHeld`] without a key.
    pub fn wrap_sealing_key(
        &self,
        WrapSealingKeyRequest { code }: WrapSealingKeyRequest,
    ) -> Result<SealingKeyWrapped, super::Error> {
        // Checked as the keys stand now, so a caller downgraded since it arrived gets no
        // backup; one removed after this read was served before its removal.
        if self.scope_now()?.full()?.cloud_routed() {
            return Err(Error::CloudRouted.into());
        }
        let key = self.held_cluster_key()?;
        let public_key = key.public_key();
        tracing::info!(
            machine = %self.record().id(),
            %public_key,
            "wrapped the Cluster's Sealing Key under a recovery code"
        );
        Ok(SealingKeyWrapped {
            public_key,
            backup: back_up(&key, &code),
        })
    }

    /// The key this Machine holds, only when it is the Cluster's: a key file that disagrees
    /// with the membership blocks every use that hands it out.
    pub(super) fn held_cluster_key(&self) -> Result<SealingKey, super::Error> {
        let key = SealingKey::load(self.owner.data_dir())
            .map_err(Error::Unreadable)?
            .ok_or(Error::NotHeld)?;
        match self.record().membership_cluster() {
            Some(cluster) if cluster != key.public_key() => Err(Error::HeldAnother {
                held: key.public_key(),
                recovered: cluster,
            }
            .into()),
            _ => Ok(key),
        }
    }

    pub async fn wrap_recovery_copy(
        &self,
        WrapRecoveryCopyRequest { declaration }: WrapRecoveryCopyRequest,
    ) -> Result<WrapRecoveryCopyResponse, super::Error> {
        let record = self.record();
        let key = self.held_cluster_key()?;
        let sealing_key = key.public_key();
        let now = self.approvals.observed_now(Timestamp::now).await?;
        let facts = RecoveryFacts {
            trusted: &record.trusted_keys(),
            sealing_key,
            now,
        };
        let Declared {
            declaration,
            holder,
        } = verify_declaration(&declaration, &facts).map_err(|refusal| Error::Refused {
            capability: WRAP_RECOVERY_COPY_CAPABILITY,
            refusal,
        })?;
        self.approvals
            .keep_newest_declaration(holder, sealing_key, declaration.issued_at)
            .await?;
        let copy = recovery_copy::copy(key.secret(), &sealing_key, &declaration.recipient)
            .map_err(|_| Error::LowOrderRecipient)?;
        tracing::info!(
            machine = %record.id(),
            %holder,
            %sealing_key,
            "copied the Cluster's Sealing Key to a recovery holder"
        );
        Ok(WrapRecoveryCopyResponse { copy })
    }

    /// Keep the Cluster's Sealing Key a trusted passkey or Device handed to this Machine.
    ///
    /// # Errors
    ///
    /// Refuses as [`keep`] does, a statement no trusted key signed for this Machine, its
    /// WireGuard key and the Cluster's key, and a hand-off that does not open as that key.
    pub async fn recover_with_copy(
        &self,
        request: RecoverWithCopyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        self.finish_mutation(
            move |local| async move { local.recover_with_copy_admitted(request).await },
        )
        .await
    }

    async fn recover_with_copy_admitted(
        &self,
        RecoverWithCopyRequest { statement, sealed }: RecoverWithCopyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        let expected = self.awaited_key()?;
        let record = self.record();
        let now = self.approvals.observed_now(Timestamp::now).await?;
        let facts = RecoveryFacts {
            trusted: &record.trusted_keys(),
            sealing_key: expected,
            now,
        };
        verify_recover(
            &statement,
            record.id(),
            record.private_key().public_key(),
            &facts,
        )
        .map_err(|refusal| Error::Refused {
            capability: RECOVER_WITH_COPY_CAPABILITY,
            refusal,
        })?;
        let key = recovery_copy::open_hand_off(&sealed, &expected, record.private_key().as_bytes())
            .map(|secret| SealingKey::from_secret(*secret))
            .map_err(|_| Error::HandOffUnopenable(expected))?;
        if key.public_key() != expected {
            return Err(Error::HandOffUnopenable(expected).into());
        }
        self.keep_recovered(key).await
    }

    /// Open a recovery backup with its code and keep the Sealing Key it holds, only when that
    /// is the Cluster's. The code is checked even when this Machine already holds that key,
    /// so a caller learns a wrong code before it needs one.
    ///
    /// # Errors
    ///
    /// Returns [`super::Error::NeedsFullScope`] for an Operator, [`Error::CloudRouted`]
    /// through the management tunnel, [`super::Error::NotParticipating`] before
    /// participation, [`Error::NothingAwaited`] without a Cluster key, [`Error::NoBackup`]
    /// without a backup to open, a restore refusal, [`Error::HeldAnother`] when this
    /// Machine holds a different key, [`Error::Unreadable`] when its key file exists but
    /// cannot be read, and [`Error::Unwritable`] when the recovered key cannot be written.
    pub async fn recover_sealing_key(
        &self,
        request: RecoverSealingKeyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        self.finish_mutation(move |local| async move {
            if local.full_caller()?.cloud_routed() {
                return Err(Error::CloudRouted.into());
            }
            local.recover_admitted(request).await
        })
        .await
    }

    async fn recover_admitted(
        &self,
        RecoverSealingKeyRequest { code, from }: RecoverSealingKeyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        let expected = self.awaited_key()?;
        let backup = match from {
            CopyFrom::Sent { backup } => backup,
            CopyFrom::Seed => self
                .record()
                .recovery_seed()
                .and_then(|seed| seed.backup.clone())
                .ok_or(Error::NoBackup)?,
            CopyFrom::Bucket { bucket } => {
                let bucket = crate::bucket::Bucket::reach(&bucket)
                    .map_err(super::backup::BackupError::from)?;
                super::backup::read_key_copy(&bucket)
                    .await?
                    .ok_or(Error::NoBackup)?
                    .backup
            }
        };
        let key = restore(&backup, &code, expected)?;
        self.keep_recovered(key).await
    }

    /// The Cluster key this participating Machine enrolled under.
    fn awaited_key(&self) -> Result<SealingPublicKey, super::Error> {
        let record = self.record();
        record.require_participating()?;
        Ok(record.membership_cluster().ok_or(Error::NothingAwaited)?)
    }

    async fn keep_recovered(&self, key: SealingKey) -> Result<SealingKeyRecovered, super::Error> {
        let record = self.record();
        let public_key = key.public_key();
        let file = SealingKey::read(self.owner.data_dir()).map_err(Error::Unreadable)?;
        let unusable = file == KeyFile::Unusable;
        match keep(record.membership_cluster(), file.public(), public_key) {
            Ok(Keep::Held) => {}
            Ok(Keep::Write) => {
                self.owner
                    .mutate(move |store| store.set_sealing_key(Some(&key)))
                    .await?
                    .map_err(Error::Unwritable)?;
                if unusable {
                    tracing::warn!(
                        machine = %record.id(),
                        %public_key,
                        "replaced a Sealing Key file that was not 32 bytes"
                    );
                }
            }
            Err(Conflict::NoCluster) => return Err(Error::NothingAwaited.into()),
            Err(Conflict::NotCluster(cluster)) => return Err(Error::OtherKey(cluster).into()),
            Err(Conflict::HeldAnother(held)) => {
                return Err(Error::HeldAnother {
                    held,
                    recovered: public_key,
                }
                .into());
            }
        }
        tracing::info!(
            machine = %record.id(),
            %public_key,
            "recovered the Cluster's Sealing Key"
        );
        Ok(SealingKeyRecovered { public_key })
    }
}
