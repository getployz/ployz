use std::io;

use ployz_core::{
    GenerateSealingKeyRequest, InstallSealingKeyRequest, MachineId, SealingKeyHeld,
    SealingKeyShared, SealingPublicKey, ShareSealingKeyRequest,
};
use thiserror::Error as ThisError;

use super::LocalMachine;
use crate::sealing_key::{Floors, OpenError, SealingKey};

#[derive(Debug, ThisError)]
pub enum Error {
    #[error("this Machine's Sealing Key could not be read")]
    Unreadable(#[source] io::Error),
    #[error("this Machine's Sealing Key could not be written")]
    Unwritable(#[source] io::Error),
    #[error("the Cluster's Sealing public key is {0}")]
    Published(SealingPublicKey),
    #[error("the Cluster awaits recovery of Sealing public key {0}")]
    AwaitsRecovery(SealingPublicKey),
    #[error("this Machine holds no Sealing Key")]
    NotHeld,
    #[error("this Machine holds Sealing public key {held}, not {requested}")]
    HeldAnother {
        held: SealingPublicKey,
        requested: SealingPublicKey,
    },
    #[error("Machine {0} is not in the Cluster")]
    UnknownMachine(MachineId),
    #[error("Machine {0} is not published with that WireGuard key")]
    WireGuardKeyMismatch(MachineId),
    #[error("the sealed Sealing Key does not open as sent by Machine {from}")]
    Unopenable {
        from: MachineId,
        #[source]
        source: OpenError,
    },
    #[error(
        "this Cluster's backups open only with the Sealing Key it lost, so recover that key instead of replacing it"
    )]
    BackupsHeld,
    #[error("the sealed Sealing Key is {opened}, not {requested}")]
    SealedAnother {
        opened: SealingPublicKey,
        requested: SealingPublicKey,
    },
}

impl LocalMachine {
    /// The floors to seal beside `key` for a recipient that `opens_floors`. `None` for one
    /// that doesn't, since an older ployzd refuses a payload that carries them; it then
    /// misses them, as it would miss a forget sent before it joined.
    pub(super) async fn floors_for(
        &self,
        key: &SealingKey,
        opens_floors: bool,
    ) -> Result<Option<Floors>, super::Error> {
        if !opens_floors {
            return Ok(None);
        }
        self.approvals.floors_in(key.public_key()).await.map(Some)
    }

    pub async fn generate_sealing_key(
        &self,
        _: GenerateSealingKeyRequest,
    ) -> Result<SealingKeyHeld, super::Error> {
        Err(super::Error::Unavailable(
            "Only a fresh founder can generate a Sealing Key.",
        ))
    }

    pub async fn share_sealing_key(
        &self,
        _: ShareSealingKeyRequest,
    ) -> Result<SealingKeyShared, super::Error> {
        Err(super::Error::Unavailable(
            "Sealing Keys can only be shared during approved enrollment.",
        ))
    }

    pub async fn install_sealing_key(
        &self,
        _: InstallSealingKeyRequest,
    ) -> Result<SealingKeyHeld, super::Error> {
        Err(super::Error::Unavailable(
            "Sealing Keys can only be installed during approved enrollment.",
        ))
    }
}
