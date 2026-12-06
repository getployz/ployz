//! Backing up the Cluster's Sealing Key under a recovery code, and recovering it
//! onto this Machine after every holder is gone.
//!
//! The code never comes through the Ployz Cloud management tunnel: Cloud stores
//! the backup, so a Machine refuses Wrap and Recover from a Cloud-routed caller.

use std::io;

use ployz_core::{
    EnrollForRecoveryRequest, Enrolled, RECOVER_SEALING_KEY_WITH_PASSKEY_CAPABILITY,
    RecoverSealingKeyRequest, RecoverSealingKeyWithPasskeyRequest, RecoveryCode, SealingKeyBackup,
    SealingKeyRecovered, SealingKeyWrapped, SealingPublicKey,
    WRAP_SEALING_KEY_FOR_PASSKEY_CAPABILITY, WrapSealingKeyForPasskeyRequest,
    WrapSealingKeyForPasskeyResponse, WrapSealingKeyRequest,
    authority::{
        AuthorityRefusal, RecoveryFacts, Timestamp, trusted_key::Base64Url, verify_declaration,
        verify_recover,
    },
    passkey_recovery,
    sealing_backup::{self, BackupError},
};
use thiserror::Error as ThisError;

use super::LocalMachine;
use crate::{
    corrosion::ClusterSealing,
    sealing_key::{KeyFile, SealingKey},
};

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
        "this Server copies or recovers its Sealing Key only for a passkey it trusts: {refusal}"
    )]
    Refused {
        capability: &'static str,
        #[source]
        refusal: AuthorityRefusal,
    },
    #[error("this passkey declared a newer recovery key for this Sealing Key")]
    Superseded,
    #[error("the passkey's recovery key is not one a Sealing Key can be copied to")]
    LowOrderRecipient,
    #[error("the Sealing Key handed to this Machine does not open as {0}")]
    HandOffUnopenable(SealingPublicKey),
}

/// The Sealing Key wrapped under a recovery code, so a Cluster that lost every holder can
/// open its sealed values again.
pub(crate) fn back_up(key: &SealingKey, code: &RecoveryCode) -> SealingKeyBackup {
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

impl LocalMachine {
    /// Found a Cluster whose Sealing Key comes from a recovery backup.
    ///
    /// # Errors
    ///
    /// Returns as [`LocalMachine::enroll`] does, and refuses a seed on a join.
    pub async fn enroll_for_recovery(
        &self,
        EnrollForRecoveryRequest { enroll, recovery }: EnrollForRecoveryRequest,
    ) -> Result<Enrolled, super::Error> {
        self.finish_mutation(move |local| async move {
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
    pub(crate) fn wrap_sealing_key(
        &self,
        WrapSealingKeyRequest { code }: WrapSealingKeyRequest,
    ) -> Result<SealingKeyWrapped, super::Error> {
        // Checked as the keys stand now, so a caller downgraded since it arrived gets no
        // backup; one removed after this read was served before its removal.
        if self.scope_now()?.full()?.cloud_routed() {
            return Err(Error::CloudRouted.into());
        }
        let key = SealingKey::load(self.owner.data_dir())
            .map_err(Error::Unreadable)?
            .ok_or(Error::NotHeld)?;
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

    /// Copy this Machine's Sealing Key to the recovery key a trusted passkey declares, and
    /// keep the declaration as that passkey's newest for the key.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotHeld`] without a key, [`Error::Refused`] for a declaration that
    /// isn't one trusted passkey's own for this key now, [`Error::Superseded`] for one older
    /// than the newest kept, and [`Error::LowOrderRecipient`] for an unusable recovery key.
    pub(crate) async fn wrap_sealing_key_for_passkey(
        &self,
        WrapSealingKeyForPasskeyRequest { declaration }: WrapSealingKeyForPasskeyRequest,
    ) -> Result<WrapSealingKeyForPasskeyResponse, super::Error> {
        let record = self.record();
        let key = SealingKey::load(self.owner.data_dir())
            .map_err(Error::Unreadable)?
            .ok_or(Error::NotHeld)?;
        let sealing_key = key.public_key();
        let now = self.approvals.observed_now(Timestamp::now).await?;
        let facts = RecoveryFacts {
            trusted: &record.trusted_keys(),
            sealing_key,
            now,
        };
        let body = verify_declaration(&declaration, &facts).map_err(|refusal| Error::Refused {
            capability: WRAP_SEALING_KEY_FOR_PASSKEY_CAPABILITY,
            refusal,
        })?;
        self.approvals
            .keep_newest_declaration(&body.passkey, sealing_key, body.issued_at)
            .await?;
        let copy = passkey_recovery::copy(key.secret(), &sealing_key, &body.recipient)
            .map_err(|_| Error::LowOrderRecipient)?;
        tracing::info!(
            machine = %record.id(),
            passkey = %String::from(Base64Url::from(body.passkey)),
            %sealing_key,
            "copied the Cluster's Sealing Key to a passkey"
        );
        Ok(WrapSealingKeyForPasskeyResponse { copy })
    }

    /// Keep the Sealing Key a trusted passkey's holder hands this Machine, as Recover keeps
    /// one opened from a backup.
    ///
    /// # Errors
    ///
    /// Returns as Recover does, [`Error::Refused`] for a statement that isn't one trusted
    /// passkey's own naming this Machine, its WireGuard key and the awaited key now, and
    /// [`Error::HandOffUnopenable`] for a hand-off that doesn't open as the awaited key.
    pub(crate) async fn recover_sealing_key_with_passkey(
        &self,
        request: RecoverSealingKeyWithPasskeyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        self.finish_mutation(move |local| async move {
            local.recover_with_passkey_admitted(request).await
        })
        .await
    }

    async fn recover_with_passkey_admitted(
        &self,
        RecoverSealingKeyWithPasskeyRequest { statement, sealed }: RecoverSealingKeyWithPasskeyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        let expected = self.awaited_key().await?;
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
            capability: RECOVER_SEALING_KEY_WITH_PASSKEY_CAPABILITY,
            refusal,
        })?;
        let key =
            passkey_recovery::open_hand_off(&sealed, &expected, record.private_key().as_bytes())
                .map(|secret| SealingKey::from_secret(*secret))
                .map_err(|_| Error::HandOffUnopenable(expected))?;
        if key.public_key() != expected {
            return Err(Error::HandOffUnopenable(expected).into());
        }
        self.keep_recovered(key, expected).await
    }

    /// Open a recovery backup with its code and keep the Sealing Key the Cluster
    /// names, then insert its public half as the Cluster's (a no-op when a key is
    /// already published there).
    ///
    /// The code is checked even when this Machine already holds that key, so a
    /// caller learns a wrong code before it needs one. A key file that is not 32
    /// bytes holds no key, so Recover writes the recovered key over it.
    ///
    /// # Errors
    ///
    /// Returns [`super::Error::NeedsFullScope`] for an Operator, [`Error::CloudRouted`]
    /// through the management tunnel, [`super::Error::NotParticipating`] before
    /// participation,
    /// [`Error::NothingAwaited`] or [`Error::NoBackup`] without a key to recover or
    /// a backup to open, a restore refusal, [`Error::HeldAnother`] when this
    /// Machine holds a different key, [`Error::Unreadable`] when its key file
    /// exists but cannot be read, and [`Error::Unwritable`] when the recovered key
    /// cannot be written.
    pub(crate) async fn recover_sealing_key(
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

    /// Recover reads the Cluster's Sealing and opens the backup first, then
    /// answers from this Machine's key file:
    ///
    /// - the recovered key: keeps the file;
    /// - another key: refuses [`Error::HeldAnother`];
    /// - no file, or a file that is not 32 bytes: writes the recovered key over
    ///   the file;
    /// - a file that cannot be read: refuses [`Error::Unreadable`].
    ///
    /// Short of a refusal, it inserts the recovered public key as the Cluster's
    /// (a no-op when a key is already published there) and answers it.
    async fn recover_admitted(
        &self,
        RecoverSealingKeyRequest { code, backup }: RecoverSealingKeyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        let expected = self.awaited_key().await?;
        let backup = backup
            .or_else(|| {
                self.record()
                    .recovery_seed()
                    .and_then(|seed| seed.backup.clone())
            })
            .ok_or(Error::NoBackup)?;
        let key = restore(&backup, &code, expected)?;
        self.keep_recovered(key, expected).await
    }

    async fn awaited_key(&self) -> Result<SealingPublicKey, super::Error> {
        let record = self.record();
        record.require_participating()?;
        match self
            .replicated()?
            .cluster_sealing(record.recovery_seed())
            .await?
        {
            ClusterSealing::Published { key: published, .. } => Ok(published),
            // The marker names the awaited key, or, before the publisher
            // replicates it, a founder's seed does.
            ClusterSealing::AwaitsRecovery(awaited) => Ok(awaited),
            ClusterSealing::Unsealed => Err(Error::NothingAwaited.into()),
        }
    }

    async fn keep_recovered(
        &self,
        key: SealingKey,
        expected: SealingPublicKey,
    ) -> Result<SealingKeyRecovered, super::Error> {
        let record = self.record();
        let replicated = self.replicated()?;
        let data_dir = self.owner.data_dir();
        match SealingKey::read(data_dir).map_err(Error::Unreadable)? {
            KeyFile::Held(held) if held.public_key() != expected => {
                return Err(Error::HeldAnother {
                    held: held.public_key(),
                    recovered: expected,
                }
                .into());
            }
            KeyFile::Held(_) => {}
            file @ (KeyFile::Absent | KeyFile::Unusable) => {
                self.owner
                    .mutate(move |store| store.set_sealing_key(Some(&key)))
                    .await?
                    .map_err(Error::Unwritable)?;
                if file == KeyFile::Unusable {
                    tracing::warn!(
                        machine = %record.id(),
                        public_key = %expected,
                        "replaced a Sealing Key file that was not 32 bytes"
                    );
                }
            }
        }
        replicated.publish_sealing_public_key(expected).await?;
        tracing::info!(
            machine = %record.id(),
            public_key = %expected,
            "recovered the Cluster's Sealing Key"
        );
        Ok(SealingKeyRecovered {
            public_key: expected,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_restores_with_its_code() {
        let key = SealingKey::generate();
        let public_key = key.public_key();
        let code = RecoveryCode::generate();
        let backup = back_up(&key, &code);

        assert!(matches!(
            restore(&backup, &RecoveryCode::generate(), public_key),
            Err(Error::WrongCode)
        ));
        assert_eq!(restore(&backup, &code, public_key).unwrap(), key);
    }

    #[test]
    fn backup_of_another_key_is_refused() {
        let code = RecoveryCode::generate();
        let backup = back_up(&SealingKey::generate(), &code);
        let other = SealingKey::generate().public_key();

        assert!(matches!(
            restore(&backup, &code, other),
            Err(Error::OtherKey(named)) if named == other
        ));
    }

    #[test]
    fn malformed_backup_is_refused() {
        let key = SealingKey::generate();

        assert!(matches!(
            restore(
                &SealingKeyBackup::from_bytes(Vec::new()),
                &RecoveryCode::generate(),
                key.public_key()
            ),
            Err(Error::Malformed)
        ));
    }
}
