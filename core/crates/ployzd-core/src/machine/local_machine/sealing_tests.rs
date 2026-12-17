use ployz_core::{
    InstallSealingKeyRequest, Machine, MachineId, RemovedMember, SealingPublicKey,
    ShareSealingKeyRequest, WaypostPublicKey, WireGuardPublicKey,
    authority::{KeyRef, Signer},
};

use super::super::sealing_recovery::{Conflict, Keep, keep};
use super::Error;
use crate::machine::{LocalMachine, LocalMachineError, LocalMachineStore, RecordOwner};
use crate::network::WireGuardPrivateKey;
use crate::sealing_key::{KeyFile, Removals, SealingKey};

/// A founder whose membership also assigns `peer`, a Member whose WireGuard key the test
/// holds.
struct Pair {
    dir: tempfile::TempDir,
    local: LocalMachine,
    peer: Machine,
    peer_key: WireGuardPrivateKey,
    cluster: SealingKey,
}

impl Pair {
    fn new(prepare: impl FnOnce(&mut LocalMachineStore, &Machine)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::machine::test_support::founder(dir.path(), "edge");
        let own = store.record().machine().unwrap().clone();
        let peer_key = WireGuardPrivateKey::generate();
        let peer = Machine {
            id: MachineId::random(),
            name: ployz_core::MachineName::parse("peer").unwrap(),
            subnet: "10.210.1.0/24".parse().unwrap(),
            public_key: peer_key.public_key(),
            waypost_key: WaypostPublicKey([8; 32]),
            ..own.clone()
        };
        store.set_assignments_for_test(vec![own, peer.clone()]);
        prepare(&mut store, &peer);
        let cluster = SealingKey::load(dir.path()).unwrap().unwrap();
        let local = LocalMachine::new(RecordOwner::spawn(store).unwrap());
        Self {
            dir,
            local,
            peer,
            peer_key,
            cluster,
        }
    }

    fn file(&self) -> KeyFile {
        SealingKey::read(self.dir.path()).unwrap()
    }

    fn lose_key(&self) {
        std::fs::remove_file(self.dir.path().join("sealing.key")).unwrap();
    }

    fn share(&self, machine: MachineId, public_key: WireGuardPublicKey) -> ShareSealingKeyRequest {
        ShareSealingKeyRequest {
            join_approval: None,
            machine,
            public_key,
        }
    }

    /// `key` sealed by the peer to this Machine, with `removals` beside it.
    fn sealed_by_peer(
        &self,
        key: &SealingKey,
        removals: Option<&Removals>,
    ) -> InstallSealingKeyRequest {
        let own = self.local.record().private_key().public_key();
        InstallSealingKeyRequest {
            from: self.peer.id,
            sealed: key.seal_from(&self.peer_key, &own, None, removals).unwrap(),
            public_key: key.public_key(),
            replaces: None,
        }
    }
}

fn key(seed: u8) -> SealingPublicKey {
    SealingPublicKey::from_bytes([seed; 32])
}

#[test]
fn only_the_clusters_own_key_is_kept_and_never_over_another() {
    let (cluster, other) = (key(1), key(2));
    for (enrolled, file, opened, kept) in [
        (None, KeyFile::Absent, cluster, Err(Conflict::NoCluster)),
        (
            Some(cluster),
            KeyFile::Absent,
            other,
            Err(Conflict::NotCluster(cluster)),
        ),
        (
            Some(cluster),
            KeyFile::Held(other),
            cluster,
            Err(Conflict::HeldAnother(other)),
        ),
        (
            Some(cluster),
            KeyFile::Held(cluster),
            cluster,
            Ok(Keep::Held),
        ),
        (Some(cluster), KeyFile::Absent, cluster, Ok(Keep::Write)),
        (Some(cluster), KeyFile::Unusable, cluster, Ok(Keep::Write)),
    ] {
        assert_eq!(keep(enrolled, file, opened), kept, "{file:?} {opened:?}");
    }
}

#[tokio::test]
async fn a_member_gets_the_clusters_key_with_the_removals_held_here() {
    let removed = RemovedMember {
        id: MachineId::random(),
        public_key: Some(WireGuardPrivateKey::generate().public_key()),
    };
    let pair = Pair::new(|store, _| store.remove_members(&[removed]).unwrap());
    let own = pair.local.record().private_key().public_key();
    let shared = pair
        .local
        .share_sealing_key(pair.share(pair.peer.id, pair.peer.public_key))
        .await
        .unwrap();
    let (opened, _, removals) =
        SealingKey::open_from(&shared.sealed, &pair.peer_key, &own).unwrap();
    assert_eq!(opened, pair.cluster);
    assert!(removals.removed_members.contains(&removed), "{removals:?}");
}

#[tokio::test]
async fn share_refuses_anyone_but_an_exact_current_member() {
    let pair = Pair::new(|_, _| {});
    let stranger = MachineId::random();
    let other_key = WireGuardPrivateKey::generate().public_key();
    // A joiner's key travels only in its approved Register answer, its join's one use.
    let with_approval = ShareSealingKeyRequest {
        join_approval: crate::machine::test_support::approved(pair.peer.clone()).join_approval,
        ..pair.share(pair.peer.id, pair.peer.public_key)
    };
    assert!(with_approval.join_approval.is_some());
    assert!(matches!(
        pair.local.share_sealing_key(with_approval).await,
        Err(LocalMachineError::Unavailable(_))
    ));
    assert!(matches!(
        pair.local
            .share_sealing_key(pair.share(stranger, other_key))
            .await,
        Err(LocalMachineError::JoinRefused(_))
    ));
    assert!(matches!(
        pair.local
            .share_sealing_key(pair.share(pair.peer.id, other_key))
            .await,
        Err(LocalMachineError::Sealing(Error::WireGuardKeyMismatch(_)))
    ));
    remove(&pair.local, pair.peer.id).await;
    assert!(matches!(
        pair.local
            .share_sealing_key(pair.share(pair.peer.id, pair.peer.public_key))
            .await,
        Err(LocalMachineError::MemberRemoved(_))
    ));
}

async fn remove(local: &LocalMachine, id: MachineId) {
    local
        .owner()
        .mutate(move |store| {
            store.remove_members(&[RemovedMember {
                id,
                public_key: None,
            }])
        })
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn share_refuses_a_key_file_that_is_not_the_clusters() {
    let pair = Pair::new(|_, _| {});
    let other = SealingKey::generate();
    SealingKey::set(pair.dir.path(), Some(&other)).unwrap();
    assert!(matches!(
        pair.local
            .share_sealing_key(pair.share(pair.peer.id, pair.peer.public_key))
            .await,
        Err(LocalMachineError::Recovery(super::super::RecoveryError::HeldAnother { held, recovered }))
            if held == other.public_key() && recovered == pair.cluster.public_key()
    ));
}

#[tokio::test]
async fn install_restores_the_lost_key_after_its_removals_and_a_retry_replays() {
    let removed = KeyRef::Signing {
        key: Signer::from_seed(&[5; 32]).public().into(),
    };
    let pair = Pair::new(|_, _| {});
    pair.lose_key();
    let request = pair.sealed_by_peer(
        &pair.cluster,
        Some(&Removals {
            removed_keys: vec![removed],
            ..Removals::default()
        }),
    );
    let held = pair
        .local
        .install_sealing_key(request.clone())
        .await
        .unwrap();
    assert_eq!(held.public_key, pair.cluster.public_key());
    assert_eq!(pair.file(), KeyFile::Held(pair.cluster.clone()));
    assert!(pair.local.record().removes_key(&removed));
    // A lost reply: the same Install again answers the same and changes nothing.
    let again = pair.local.install_sealing_key(request).await.unwrap();
    assert_eq!(again, held);
    assert_eq!(pair.file(), KeyFile::Held(pair.cluster.clone()));
    assert_eq!(
        pair.local.record().membership_cluster(),
        Some(pair.cluster.public_key())
    );
}

#[tokio::test]
async fn install_writes_over_a_file_that_holds_no_key() {
    let pair = Pair::new(|_, _| {});
    std::fs::write(pair.dir.path().join("sealing.key"), b"torn").unwrap();
    pair.local
        .install_sealing_key(pair.sealed_by_peer(&pair.cluster, None))
        .await
        .unwrap();
    assert_eq!(pair.file(), KeyFile::Held(pair.cluster.clone()));
}

#[tokio::test]
async fn install_never_takes_a_new_identity_or_another_key() {
    let pair = Pair::new(|_, _| {});
    pair.lose_key();
    let cluster = pair.cluster.public_key();
    let other = SealingKey::generate();

    // A Member can seal any key; only the Cluster's is kept, so none founds or renames it.
    let replacement = pair.sealed_by_peer(&other, None);
    assert!(matches!(
        pair.local.install_sealing_key(replacement.clone()).await,
        Err(LocalMachineError::Sealing(Error::Published(named))) if named == cluster
    ));
    // Even the Cluster's own key is refused when sent as a rotation of it.
    let rotation = InstallSealingKeyRequest {
        replaces: Some(other.public_key()),
        ..pair.sealed_by_peer(&pair.cluster, None)
    };
    assert!(matches!(
        pair.local.install_sealing_key(rotation).await,
        Err(LocalMachineError::Sealing(Error::Published(_)))
    ));
    let mut mislabelled = pair.sealed_by_peer(&pair.cluster, None);
    mislabelled.public_key = other.public_key();
    assert!(matches!(
        pair.local.install_sealing_key(mislabelled).await,
        Err(LocalMachineError::Sealing(Error::SealedAnother { .. }))
    ));
    assert_eq!(pair.file(), KeyFile::Absent);

    // A file holding another key is never overwritten, even with the Cluster's.
    SealingKey::set(pair.dir.path(), Some(&other)).unwrap();
    assert!(matches!(
        pair.local
            .install_sealing_key(pair.sealed_by_peer(&pair.cluster, None))
            .await,
        Err(LocalMachineError::Sealing(Error::HeldAnother { .. }))
    ));
    assert_eq!(pair.file(), KeyFile::Held(other));
    assert_eq!(pair.local.record().membership_cluster(), Some(cluster));
}

#[tokio::test]
async fn install_takes_nothing_from_a_stranger_forger_or_removed_member() {
    let pair = Pair::new(|_, _| {});
    pair.lose_key();
    let own = pair.local.record().private_key().public_key();

    let forged = InstallSealingKeyRequest {
        sealed: pair
            .cluster
            .seal_from(&WireGuardPrivateKey::generate(), &own, None, None)
            .unwrap(),
        ..pair.sealed_by_peer(&pair.cluster, None)
    };
    assert!(matches!(
        pair.local.install_sealing_key(forged).await,
        Err(LocalMachineError::Sealing(Error::Unopenable { .. }))
    ));
    let stranger = InstallSealingKeyRequest {
        from: MachineId::random(),
        ..pair.sealed_by_peer(&pair.cluster, None)
    };
    assert!(matches!(
        pair.local.install_sealing_key(stranger).await,
        Err(LocalMachineError::Sealing(Error::UnknownMachine(_)))
    ));
    // Sealed while the peer was a Member, delivered after its removal.
    let stale = pair.sealed_by_peer(&pair.cluster, None);
    remove(&pair.local, pair.peer.id).await;
    assert!(matches!(
        pair.local.install_sealing_key(stale).await,
        Err(LocalMachineError::MemberRemoved(_))
    ));
    assert_eq!(pair.file(), KeyFile::Absent);
}
