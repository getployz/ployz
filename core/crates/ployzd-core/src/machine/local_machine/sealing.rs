//! Sharing the Cluster's Sealing Key between Members, so one that lost its key file gets
//! it back from another that holds it.
//!
//! Both sides are exact current assignments of this Machine's membership, and the key is
//! the Cluster's own: Install keeps it only as [`keep`] decides. A joiner gets the key in
//! its approved Register answer, the one use of its join, so Share never takes a join
//! approval.

use std::io;

use ployz_core::{
    GenerateSealingKeyRequest, InstallSealingKeyRequest, Machine, MachineId, SealingKeyHeld,
    SealingKeyShared, SealingPublicKey, ShareSealingKeyRequest,
};
use thiserror::Error as ThisError;

use super::sealing_recovery::{Conflict, Keep, keep};
use super::{KeyChangeHeld, LocalMachine};
use crate::machine::LocalMachineRecord;
use crate::sealing_key::{Floors, KeyFile, OpenError, Removals, SealingKey};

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

    /// Seal the Cluster's Sealing Key to a Member that lost its own, with this Machine's
    /// floors and removals beside it.
    ///
    /// # Errors
    ///
    /// Refuses a join approval, a recipient that is not an exact current assignment with
    /// that WireGuard key, a removed one, and a key file that is not the Cluster's.
    pub async fn share_sealing_key(
        &self,
        request: ShareSealingKeyRequest,
    ) -> Result<SealingKeyShared, super::Error> {
        self.finish_mutation(move |local| async move { local.share_admitted(request).await })
            .await
    }

    async fn share_admitted(
        &self,
        request: ShareSealingKeyRequest,
    ) -> Result<SealingKeyShared, super::Error> {
        if request.join_approval.is_some() {
            return Err(super::Error::Unavailable(
                "A joining Server gets the Sealing Key in its approved registration.",
            ));
        }
        self.record().require_participating()?;
        // Sharing to anyone but a Member would need a person's approval, which a caller
        // can't stand in for.
        let found = self.assigned(request.machine, Some(request.public_key));
        if let Err(super::Error::Sealing(Error::UnknownMachine(_))) = &found {
            return Err(super::Error::JoinRefused(
                ployz_core::authority::AuthorityRefusal::Unsigned {
                    purpose: ployz_core::authority::Purpose::Join,
                },
            ));
        }
        let recipient = found?;
        let key = self.held_cluster_key()?;
        let floors = self.floors_for(&key, true).await?;
        // Read again after the floors, so a Member removed meanwhile gets nothing.
        let record = self.record();
        let recipient = assigned_in(&record, recipient.id, Some(recipient.public_key))?;
        let sealed = key.seal_from(
            record.private_key(),
            &recipient.public_key,
            floors.as_ref(),
            Some(&removals(&record)),
        )?;
        tracing::info!(
            machine = %record.id(),
            recipient = %recipient.id,
            public_key = %key.public_key(),
            "shared the Cluster's Sealing Key with a Member"
        );
        Ok(SealingKeyShared { sealed })
    }

    /// `machine` as an exact current assignment, with `public_key` when given.
    fn assigned(
        &self,
        machine: MachineId,
        public_key: Option<ployz_core::WireGuardPublicKey>,
    ) -> Result<Machine, super::Error> {
        assigned_in(&self.record(), machine, public_key)
    }

    /// Keep the Cluster's Sealing Key another Member sealed to this Machine, and take the
    /// floors and removals sealed beside it.
    ///
    /// # Errors
    ///
    /// Refuses a replacement key, a sender that is not an exact current assignment, a blob
    /// that does not open from it as the requested key, and anything [`keep`] refuses.
    pub async fn install_sealing_key(
        &self,
        request: InstallSealingKeyRequest,
    ) -> Result<SealingKeyHeld, super::Error> {
        // The removals it takes stop trusting keys, so it runs as a key change: a Volume
        // step a removed key asked for ends first.
        self.finish_key_change(move |local, key_change| {
            Box::pin(async move { local.install_admitted(request, key_change).await })
        })
        .await
    }

    async fn install_admitted(
        &self,
        request: InstallSealingKeyRequest,
        key_change: &KeyChangeHeld,
    ) -> Result<SealingKeyHeld, super::Error> {
        let record = self.record();
        record.require_participating()?;
        let cluster = record
            .membership_cluster()
            .ok_or(super::Error::Unavailable(
                "This Server enrolled under no Cluster Sealing key to install.",
            ))?;
        // The Cluster's key is the one this Machine enrolled under; nothing replaces it.
        if request.replaces.is_some() {
            return Err(Error::Published(cluster).into());
        }
        let sender = self.assigned(request.from, None)?;
        let (key, floors, removals) =
            SealingKey::open_from(&request.sealed, record.private_key(), &sender.public_key)
                .map_err(|source| Error::Unopenable {
                    from: request.from,
                    source,
                })?;
        let public_key = key.public_key();
        if public_key != request.public_key {
            return Err(Error::SealedAnother {
                opened: public_key,
                requested: request.public_key,
            }
            .into());
        }
        let file = SealingKey::read(self.owner.data_dir()).map_err(Error::Unreadable)?;
        let kept =
            keep(Some(cluster), file.public(), public_key).map_err(|conflict| match conflict {
                Conflict::NoCluster | Conflict::NotCluster(_) => Error::Published(cluster),
                Conflict::HeldAnother(held) => Error::HeldAnother {
                    held,
                    requested: public_key,
                },
            })?;
        // Restrictions land before the key, so an Install cut off after either write leaves
        // a Machine that already enforces them, and a retry finds it holding the key.
        self.approvals.install_floors(cluster, floors).await?;
        self.take_removals(key_change, removals).await?;
        if kept == Keep::Write {
            // The sender may have been removed while this ran: keep nothing it sent then.
            self.assigned(sender.id, Some(sender.public_key))?;
            self.owner
                .mutate(move |store| store.set_sealing_key(Some(&key)))
                .await?
                .map_err(Error::Unwritable)?;
            if file == KeyFile::Unusable {
                tracing::warn!(
                    machine = %record.id(),
                    %public_key,
                    "replaced a Sealing Key file that was not 32 bytes"
                );
            }
        }
        tracing::info!(
            machine = %record.id(),
            from = %request.from,
            %public_key,
            "installed the Cluster's Sealing Key"
        );
        Ok(SealingKeyHeld { public_key })
    }

    /// Stop trusting each key the sender removed and hold each Member it removed. These only
    /// add restrictions, so they go over this Machine's own record and never replace its keys.
    async fn take_removals(
        &self,
        key_change: &KeyChangeHeld,
        removals: Removals,
    ) -> Result<(), super::Error> {
        if removals == Removals::default() {
            return Ok(());
        }
        let grants = removals.removed_grants;
        let set = ployz_core::JoinRestrictionSet {
            removed_keys: removals.removed_keys,
            removed_members: removals.removed_members,
            floors: Default::default(),
        };
        key_change
            .mutate(&self.owner, move |store, key_change| {
                store.apply_join_restrictions(key_change, &set)?;
                store.hold_removed_grants(&grants)
            })
            .await??;
        Ok(())
    }
}

/// `machine` as an exact current assignment of `record`, not disputed and not removed, with
/// `public_key` when given.
fn assigned_in(
    record: &LocalMachineRecord,
    machine: MachineId,
    public_key: Option<ployz_core::WireGuardPublicKey>,
) -> Result<Machine, super::Error> {
    if record.removes_member(machine, public_key) {
        return Err(super::Error::MemberRemoved(machine));
    }
    let row = record
        .assignments()
        .iter()
        .find(|row| row.id == machine)
        .filter(|row| {
            record.conflicts().all(|rival| rival.id != machine) && record.accepts_machine(row)
        })
        .ok_or(Error::UnknownMachine(machine))?;
    if public_key.is_some_and(|key| key != row.public_key) {
        return Err(Error::WireGuardKeyMismatch(machine).into());
    }
    Ok(row.clone())
}

/// The removals this Machine holds, for a Member to take beside the key.
fn removals(record: &LocalMachineRecord) -> Removals {
    Removals {
        removed_keys: record.removed_keys().to_vec(),
        removed_grants: record.removed_grants().to_vec(),
        removed_members: record.removed_members().to_vec(),
    }
}

#[cfg(test)]
#[path = "sealing_tests.rs"]
mod tests;
