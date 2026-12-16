use std::io;

use ployz_core::{
    EnrollForRecoveryRequest, Enrolled, RecoverSealingKeyRequest, RecoverWithCopyRequest,
    RecoveryCode, SealingKeyBackup, SealingKeyRecovered, SealingKeyWrapped, SealingPublicKey,
    WRAP_RECOVERY_COPY_CAPABILITY, WrapRecoveryCopyRequest, WrapRecoveryCopyResponse,
    WrapSealingKeyRequest,
    authority::{AuthorityRefusal, Declared, RecoveryFacts, Timestamp, verify_declaration},
    recovery_copy, sealing_backup,
};
use thiserror::Error as ThisError;

use super::LocalMachine;
use crate::sealing_key::SealingKey;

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

impl LocalMachine {
    pub async fn enroll_for_recovery(
        &self,
        _: EnrollForRecoveryRequest,
    ) -> Result<Enrolled, super::Error> {
        Err(super::Error::Unavailable(
            "Enrollment with a recovery seed is unavailable.",
        ))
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

    pub async fn wrap_recovery_copy(
        &self,
        WrapRecoveryCopyRequest { declaration }: WrapRecoveryCopyRequest,
    ) -> Result<WrapRecoveryCopyResponse, super::Error> {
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

    pub async fn recover_with_copy(
        &self,
        _: RecoverWithCopyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        Err(super::Error::Unavailable(
            "Sealing Key recovery is unavailable.",
        ))
    }

    pub async fn recover_sealing_key(
        &self,
        _: RecoverSealingKeyRequest,
    ) -> Result<SealingKeyRecovered, super::Error> {
        Err(super::Error::Unavailable(
            "Sealing Key recovery is unavailable.",
        ))
    }
}
