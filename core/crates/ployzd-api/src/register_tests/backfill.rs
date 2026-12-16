//! Backfilling one Sealing Key: Generate on a Machine, then Share and Install.

use ployz_core::authority::AuthorityRefusal;
use ployz_core::{
    GenerateSealingKeyRequest, InstallSealingKeyRequest, Machine, MachineRpc,
    RecoverSealingKeyRequest, RecoveryCode, RpcResponseBody, Sealing, SealingKeyRecovered,
    SealingPublicKey, SealingRefusal, ShareSealingKeyRequest, WireGuardPublicKey,
    WrapSealingKeyRequest, op,
};
use tonic::Request;

use super::*;
use ployzd_core::{
    corrosion::{ReplicatedStore, fake_cluster::FakeCluster},
    machine::{RecoveryError, SealingError},
};

struct Peer {
    local: LocalMachine,
    machine: Machine,
    dir: std::path::PathBuf,
}

impl Peer {
    async fn participating(prefix: &str, replicated: &ReplicatedStore) -> Self {
        let (dir, store, machine) = open_store(prefix);
        replicated.publish_local_machine(&machine).await.unwrap();
        let local = LocalMachine::new(store).with_cluster(Some((
            replicated.clone(),
            AdminClient::new("/no/such/ployz-admin.sock"),
        )));
        Self {
            local,
            machine,
            dir,
        }
    }

    async fn needing_access(prefix: &str, replicated: &ReplicatedStore) -> Self {
        let peer = Self::participating(prefix, replicated).await;
        SealingKey::set(&peer.dir, None).unwrap();
        peer
    }

    fn key(&self) -> Option<SealingKey> {
        SealingKey::load(&self.dir).unwrap()
    }

    fn held(&self) -> SealingPublicKey {
        self.key().expect("holds a Sealing Key").public_key()
    }

    /// Trust each of `others` as a Member, as a join approval or an activation would.
    async fn trust(&self, others: &[&Peer]) {
        let members = others.iter().map(|peer| (&peer.machine).into()).collect();
        self.local
            .owner()
            .mutate(move |store| store.trust_members(members).unwrap())
            .await
            .unwrap();
    }

    async fn share_to(&self, recipient: &Peer) -> ployz_core::SealedSealingKey {
        self.trust(&[recipient]).await;
        recipient.trust(&[self]).await;
        self.local
            .share_sealing_key(ShareSealingKeyRequest {
                join_approval: Some(approve_recipient(&self.local, &recipient.machine).await),
                machine: recipient.machine.id,
                public_key: recipient.machine.public_key,
            })
            .await
            .unwrap()
            .sealed
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn refusal(error: LocalMachineError) -> SealingError {
    let LocalMachineError::Sealing(error) = error else {
        panic!("not a Sealing refusal: {error}")
    };
    error
}

#[tokio::test]
async fn generate_makes_one_key_and_then_repeats_it() {
    let (replicated, server) = fake_cluster::store().await;
    let peer = Peer::needing_access("ployzd-backfill-generate", &replicated).await;
    assert_eq!(peer.key(), None);

    let first = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest::default())
        .await
        .unwrap();
    let again = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest::default())
        .await
        .unwrap();

    assert_eq!(first.public_key, peer.held());
    assert_eq!(again, first);
    assert_eq!(
        replicated.sealing_public_key().await.unwrap(),
        Some(first.public_key)
    );
    assert_eq!(
        sealing(&peer.local).await,
        Some(ployz_core::Sealing::Held {
            public_key: first.public_key
        })
    );
    server.abort();
}

#[tokio::test]
async fn generate_refuses_when_the_cluster_already_names_a_key() {
    let (replicated, server) = fake_cluster::store().await;
    let peer = Peer::needing_access("ployzd-backfill-published", &replicated).await;
    let elsewhere = SealingKey::generate().public_key();
    replicated
        .publish_sealing_public_key(elsewhere)
        .await
        .unwrap();

    let refused = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest::default())
        .await
        .unwrap_err();

    assert!(matches!(refusal(refused), SealingError::Published(key) if key == elsewhere));
    assert_eq!(peer.key(), None, "a refused Generate writes no key");
    server.abort();
}

#[tokio::test]
async fn generate_refuses_while_the_cluster_awaits_recovery() {
    let cluster = FakeCluster::start();
    let replicated = cluster.store();
    let awaited = SealingKey::generate().public_key();
    cluster.write_sealing_awaits_recovery(&awaited.to_string());
    let (dir, store, founder) = open_store("ployzd-backfill-awaits");
    SealingKey::set(&dir, None).unwrap();
    replicated.publish_local_machine(&founder).await.unwrap();
    let service = machine_service(store, replicated, None);

    let request = Request::new(
        op::GenerateSealingKey::into_request(GenerateSealingKeyRequest::default())
            .encode()
            .unwrap(),
    );
    let response = service
        .generate_sealing_key(request)
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();

    let RpcResponseBody::Error(error) = &response.body else {
        panic!("Generate over a recovery marker must refuse: {response:?}");
    };
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert_eq!(
        error.evidence::<SealingRefusal>(),
        Some(SealingRefusal::AwaitsRecovery)
    );
    assert_eq!(SealingKey::load(&dir).unwrap(), None);
    drop(service);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn generate_replacing_another_key_than_the_awaited_one_refuses() {
    let cluster = FakeCluster::start();
    let awaited = SealingKey::generate().public_key();
    cluster.write_sealing_awaits_recovery(&awaited.to_string());
    let peer = Peer::needing_access("ployzd-backfill-replaces-other", &cluster.store()).await;
    let other = SealingKey::generate().public_key();

    let refused = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest {
            replaces: Some(other),
        })
        .await;

    let Err(refused) = refused else {
        panic!("Generate replacing {other} while {awaited} is awaited answered {refused:?}");
    };
    let refused = refusal(refused);
    assert!(
        matches!(refused, SealingError::AwaitsRecovery(key) if key == awaited),
        "{refused:?}"
    );
    assert_eq!(peer.key(), None, "a refused Generate writes no key");
    assert_eq!(cluster.store().sealing_public_key().await.unwrap(), None);
}

#[tokio::test]
async fn generate_replacing_the_awaited_key_publishes_a_new_one() {
    let cluster = FakeCluster::start();
    let replicated = cluster.store();
    let awaited = SealingKey::generate().public_key();
    cluster.write_sealing_awaits_recovery(&awaited.to_string());
    let peer = Peer::needing_access("ployzd-backfill-replaces", &replicated).await;

    let generated = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest {
            replaces: Some(awaited),
        })
        .await
        .unwrap();

    assert_ne!(generated.public_key, awaited);
    assert_eq!(peer.held(), generated.public_key);
    assert_eq!(
        replicated
            .cluster_sealing(peer.local.record().recovery_seed())
            .await
            .unwrap(),
        ployzd_core::corrosion::ClusterSealing::Published {
            key: generated.public_key,
            superseded: Some(awaited),
        }
    );
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::Held {
            public_key: generated.public_key
        })
    );
}

#[tokio::test]
async fn generate_never_replaces_a_lost_key_the_clusters_backups_need() {
    use ployz_core::authority::{BucketApproval, BucketRecord, Signed, Signer, Timestamp};
    let cluster = FakeCluster::start();
    let replicated = cluster.store();
    let awaited = SealingKey::generate().public_key();
    cluster.write_sealing_awaits_recovery(&awaited.to_string());
    let signer = Signer::from_seed(&[7; 32]);
    let record = BucketRecord {
        cluster: awaited,
        generation: 1,
        endpoint: "https://account.r2.cloudflarestorage.com".parse().unwrap(),
        bucket: "backups".into(),
        region: "auto".into(),
        credentials: ployz_core::Ciphertext::from_bytes(vec![3; 80]),
        issued_at: Timestamp::now(),
        signer: ployz_core::DeviceKey::from(signer.public()).into(),
    };
    replicated
        .publish_backup_bucket(
            1,
            ployz_core::authority::RecordDigest::of_body("1"),
            &BucketApproval::Signed(Signed::sign(&record, &signer).unwrap()),
        )
        .await
        .unwrap();
    let peer = Peer::needing_access("ployzd-backfill-replaces-backups", &replicated).await;

    let refused = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest {
            replaces: Some(awaited),
        })
        .await
        .unwrap_err();

    assert!(matches!(refusal(refused), SealingError::BackupsHeld));
    assert_eq!(peer.key(), None);
}

#[tokio::test]
async fn generate_replacing_the_awaited_key_publishes_a_new_key_saved_before() {
    let cluster = FakeCluster::start();
    let replicated = cluster.store();
    let awaited = SealingKey::generate().public_key();
    cluster.write_sealing_awaits_recovery(&awaited.to_string());
    let peer = Peer::needing_access("ployzd-backfill-replaces-saved", &replicated).await;
    let saved = SealingKey::generate();
    SealingKey::set(&peer.dir, Some(&saved)).unwrap();

    let generated = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest {
            replaces: Some(awaited),
        })
        .await
        .unwrap();

    assert_eq!(generated.public_key, saved.public_key());
    assert_eq!(
        replicated.sealing_public_key().await.unwrap(),
        Some(saved.public_key())
    );
}

#[tokio::test]
async fn install_replacing_the_awaited_key_lands_before_the_new_one_replicates() {
    let (here, there) = (FakeCluster::start(), FakeCluster::start());
    let awaited = SealingKey::generate().public_key();
    here.write_sealing_awaits_recovery(&awaited.to_string());
    there.write_sealing_awaits_recovery(&awaited.to_string());
    let holder = Peer::needing_access("ployzd-backfill-replaces-holder", &here.store()).await;
    let keyless = Peer::needing_access("ployzd-backfill-replaces-keyless", &there.store()).await;
    here.store()
        .publish_local_machine(&keyless.machine)
        .await
        .unwrap();
    there
        .store()
        .publish_local_machine(&holder.machine)
        .await
        .unwrap();
    let new = holder
        .local
        .generate_sealing_key(GenerateSealingKeyRequest {
            replaces: Some(awaited),
        })
        .await
        .unwrap()
        .public_key;
    let sealed = holder.share_to(&keyless).await;
    let install = |replaces| {
        keyless.local.install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed: sealed.clone(),
            public_key: new,
            replaces,
        })
    };

    let refused = install(None).await;
    assert!(
        matches!(
            &refused,
            Err(LocalMachineError::Sealing(SealingError::AwaitsRecovery(key))) if *key == awaited
        ),
        "Install without replaces answered {refused:?}"
    );
    let installed = install(Some(awaited)).await.unwrap();

    assert_eq!(installed.public_key, new);
    assert_eq!(keyless.held(), new);
    assert_eq!(there.store().sealing_public_key().await.unwrap(), Some(new));
}

#[tokio::test]
async fn inspect_reports_the_awaited_key_until_the_cluster_publishes_one() {
    let cluster = FakeCluster::start();
    let replicated = cluster.store();
    let awaited = SealingKey::generate().public_key();
    cluster.write_sealing_awaits_recovery(&awaited.to_string());
    let peer = Peer::needing_access("ployzd-backfill-inspect-awaits", &replicated).await;
    assert_eq!(
        sealing(&peer.local).await,
        Some(ployz_core::Sealing::AwaitsRecovery {
            public_key: awaited
        })
    );

    replicated
        .publish_sealing_public_key(awaited)
        .await
        .unwrap();

    assert_eq!(
        sealing(&peer.local).await,
        Some(ployz_core::Sealing::NeedsAccess)
    );
}

#[tokio::test]
async fn share_and_install_carry_the_key_to_a_machine_needing_access() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-holder", &replicated).await;
    let joiner = Peer::needing_access("ployzd-backfill-joiner", &replicated).await;
    assert_eq!(
        sealing(&joiner.local).await,
        Some(ployz_core::Sealing::NeedsAccess)
    );

    let sealed = holder.share_to(&joiner).await;
    let install = InstallSealingKeyRequest {
        from: holder.machine.id,
        sealed,
        public_key: holder.held(),
        replaces: None,
    };
    let installed = joiner
        .local
        .install_sealing_key(install.clone())
        .await
        .unwrap();
    let again = joiner.local.install_sealing_key(install).await.unwrap();

    assert_eq!(installed.public_key, holder.held());
    assert_eq!(again, installed);
    assert_eq!(joiner.key(), holder.key());
    assert_eq!(
        replicated.sealing_public_key().await.unwrap(),
        Some(holder.held())
    );
    server.abort();
}

#[tokio::test]
async fn install_refuses_a_key_sealed_by_someone_other_than_the_named_sender() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-sender", &replicated).await;
    let other = Peer::participating("ployzd-backfill-other-sender", &replicated).await;
    let joiner = Peer::needing_access("ployzd-backfill-sender-joiner", &replicated).await;
    joiner.trust(&[&other]).await;
    let sealed = holder.share_to(&joiner).await;

    let wrong_sender = joiner
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: other.machine.id,
            sealed: sealed.clone(),
            public_key: holder.held(),
            replaces: None,
        })
        .await
        .unwrap_err();
    let unknown = MachineId::random();
    let unknown_sender = joiner
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: unknown,
            sealed,
            public_key: holder.held(),
            replaces: None,
        })
        .await
        .unwrap_err();

    assert!(matches!(
        refusal(wrong_sender),
        SealingError::Unopenable { from, .. } if from == other.machine.id
    ));
    assert!(matches!(
        refusal(unknown_sender),
        SealingError::UnknownMachine(id) if id == unknown
    ));
    assert_eq!(joiner.key(), None);
    server.abort();
}

#[tokio::test]
async fn install_refuses_a_key_that_is_not_the_one_named() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-named", &replicated).await;
    let joiner = Peer::needing_access("ployzd-backfill-named-joiner", &replicated).await;
    let sealed = holder.share_to(&joiner).await;
    let named = SealingKey::generate().public_key();

    let refused = joiner
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed,
            public_key: named,
            replaces: None,
        })
        .await
        .unwrap_err();

    assert!(matches!(
        refusal(refused),
        SealingError::SealedAnother { opened, requested }
            if opened == holder.held() && requested == named
    ));
    assert_eq!(joiner.key(), None);
    server.abort();
}

#[tokio::test]
async fn install_refuses_to_replace_a_key_this_machine_or_the_cluster_holds() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-replace", &replicated).await;
    let other_holder = Peer::participating("ployzd-backfill-replace-held", &replicated).await;
    let joiner = Peer::needing_access("ployzd-backfill-replace-joiner", &replicated).await;
    let own = other_holder.held();

    let held_another = other_holder
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed: holder.share_to(&other_holder).await,
            public_key: holder.held(),
            replaces: None,
        })
        .await
        .unwrap_err();
    replicated.publish_sealing_public_key(own).await.unwrap();
    let published = joiner
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed: holder.share_to(&joiner).await,
            public_key: holder.held(),
            replaces: None,
        })
        .await
        .unwrap_err();

    assert!(matches!(
        refusal(held_another),
        SealingError::HeldAnother { held, requested }
            if held == own && requested == holder.held()
    ));
    assert_eq!(other_holder.held(), own);
    assert!(matches!(
        refusal(published),
        SealingError::Published(key) if key == own
    ));
    assert_eq!(joiner.key(), None);
    server.abort();
}

#[tokio::test]
async fn share_refuses_a_recipient_the_cluster_does_not_publish_that_way() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-share", &replicated).await;
    let joiner = Peer::needing_access("ployzd-backfill-share-joiner", &replicated).await;
    holder.trust(&[&joiner]).await;
    joiner.trust(&[&holder]).await;
    let unknown = MachineId::random();

    let mismatch = holder
        .local
        .share_sealing_key(ShareSealingKeyRequest {
            join_approval: None,
            machine: joiner.machine.id,
            public_key: WireGuardPublicKey([7; 32]),
        })
        .await
        .unwrap_err();
    let unlisted = holder
        .local
        .share_sealing_key(ShareSealingKeyRequest {
            join_approval: None,
            machine: unknown,
            public_key: joiner.machine.public_key,
        })
        .await
        .unwrap_err();
    let not_held = joiner
        .local
        .share_sealing_key(ShareSealingKeyRequest {
            join_approval: None,
            machine: holder.machine.id,
            public_key: holder.machine.public_key,
        })
        .await
        .unwrap_err();

    assert!(matches!(
        refusal(mismatch),
        SealingError::WireGuardKeyMismatch(id) if id == joiner.machine.id
    ));
    assert!(matches!(
        unlisted,
        LocalMachineError::JoinRefused(AuthorityRefusal::Unsigned { .. })
    ));
    assert!(matches!(refusal(not_held), SealingError::NotHeld));
    server.abort();
}

/// A Member that lost its Sealing Key gets it back from a holder with no join approval: the
/// approval that admitted it already named its WireGuard key as a recipient of the key.
#[tokio::test]
async fn share_without_approval_gives_a_member_back_its_lost_key() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-member-holder", &replicated).await;
    let member = Peer::needing_access("ployzd-backfill-member", &replicated).await;
    replicated
        .publish_sealing_public_key(holder.held())
        .await
        .unwrap();
    holder.trust(&[&member]).await;
    member.trust(&[&holder]).await;

    let shared = holder
        .local
        .share_sealing_key(ShareSealingKeyRequest {
            join_approval: None,
            machine: member.machine.id,
            public_key: member.machine.public_key,
        })
        .await
        .unwrap();
    member
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed: shared.sealed,
            public_key: holder.held(),
            replaces: None,
        })
        .await
        .unwrap();

    assert_eq!(member.held(), holder.held());
    server.abort();
}

/// Without a join approval a holder seals only to a Member its own record trusts, with the
/// WireGuard key it trusts that Member under. A Machine it never trusted is refused, and so
/// is a Member's row republished with another key.
#[tokio::test]
async fn share_without_approval_refuses_a_machine_that_is_no_member() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-stranger-holder", &replicated).await;
    let member = Peer::needing_access("ployzd-backfill-stranger-member", &replicated).await;
    let stranger = Peer::needing_access("ployzd-backfill-stranger", &replicated).await;
    holder.trust(&[&member]).await;
    let rekeyed = Machine {
        public_key: WireGuardPublicKey([7; 32]),
        ..member.machine.clone()
    };
    let share = |machine: &Machine| ShareSealingKeyRequest {
        join_approval: None,
        machine: machine.id,
        public_key: machine.public_key,
    };

    let to_stranger = holder
        .local
        .share_sealing_key(share(&stranger.machine))
        .await
        .unwrap_err();
    replicated.publish_local_machine(&rekeyed).await.unwrap();
    let to_rekeyed = holder
        .local
        .share_sealing_key(share(&rekeyed))
        .await
        .unwrap_err();

    assert!(matches!(
        to_stranger,
        LocalMachineError::JoinRefused(AuthorityRefusal::Unsigned { .. })
    ));
    assert!(
        matches!(refusal(to_rekeyed), SealingError::WireGuardKeyMismatch(id) if id == member.machine.id)
    );
    assert!(
        holder
            .local
            .share_sealing_key(share(&member.machine))
            .await
            .is_ok()
    );
    server.abort();
}

fn recovery_refusal(error: LocalMachineError) -> RecoveryError {
    let LocalMachineError::Recovery(error) = error else {
        panic!("not a Recovery refusal: {error}")
    };
    error
}

/// Writes a key file that is not 32 bytes, as a hand edit or a damaged disk
/// could leave it. ployzd never writes one.
fn make_unusable(peer: &Peer) {
    std::fs::write(peer.dir.join("sealing.key"), b"not a key").unwrap();
}

fn key_file(peer: &Peer) -> Vec<u8> {
    std::fs::read(peer.dir.join("sealing.key")).unwrap()
}

#[tokio::test]
async fn install_replaces_an_unusable_key_file() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-unusable-install-holder", &replicated).await;
    let peer = Peer::needing_access("ployzd-backfill-unusable-install", &replicated).await;
    replicated
        .publish_sealing_public_key(holder.held())
        .await
        .unwrap();
    make_unusable(&peer);
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::NeedsAccess),
        "a founder whose key file is not 32 bytes reads as needing access"
    );

    let installed = peer
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed: holder.share_to(&peer).await,
            public_key: holder.held(),
            replaces: None,
        })
        .await;

    assert!(
        matches!(&installed, Ok(held) if held.public_key == holder.held()),
        "Install over a key file that is not 32 bytes answered {installed:?}"
    );
    assert_eq!(peer.key(), holder.key());
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::Held {
            public_key: holder.held()
        })
    );
    server.abort();
}

#[tokio::test]
async fn recover_replaces_an_unusable_key_file() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-unusable-recover-holder", &replicated).await;
    let peer = Peer::needing_access("ployzd-backfill-unusable-recover", &replicated).await;
    let code = RecoveryCode::generate();
    let wrapped = holder
        .local
        .wrap_sealing_key(WrapSealingKeyRequest { code: code.clone() })
        .unwrap();
    replicated
        .publish_sealing_public_key(wrapped.public_key)
        .await
        .unwrap();
    make_unusable(&peer);
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::NeedsAccess),
        "a founder whose key file is not 32 bytes reads as needing access"
    );

    let recovered = peer
        .local
        .recover_sealing_key(RecoverSealingKeyRequest {
            code,
            from: ployz_core::CopyFrom::Sent {
                backup: wrapped.backup,
            },
        })
        .await;

    assert!(
        matches!(
            &recovered,
            Ok(SealingKeyRecovered { public_key }) if *public_key == wrapped.public_key
        ),
        "Recover over a key file that is not 32 bytes answered {recovered:?}"
    );
    assert_eq!(peer.key(), holder.key());
    server.abort();
}

#[tokio::test]
async fn generate_replaces_an_unusable_key_file_while_the_cluster_names_no_key() {
    let (replicated, server) = fake_cluster::store().await;
    let peer = Peer::needing_access("ployzd-backfill-unusable-generate", &replicated).await;
    make_unusable(&peer);
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::NeedsAccess),
        "a founder whose key file is not 32 bytes reads as needing access"
    );

    let generated = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest::default())
        .await;

    let Ok(generated) = generated else {
        panic!("Generate over a key file that is not 32 bytes answered {generated:?}");
    };
    assert_eq!(peer.held(), generated.public_key);
    assert_eq!(
        replicated.sealing_public_key().await.unwrap(),
        Some(generated.public_key)
    );
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::Held {
            public_key: generated.public_key
        })
    );
    server.abort();
}

#[tokio::test]
async fn generate_refuses_over_an_unusable_key_file_when_the_cluster_names_another_key() {
    let (replicated, server) = fake_cluster::store().await;
    let peer =
        Peer::needing_access("ployzd-backfill-unusable-generate-published", &replicated).await;
    let elsewhere = SealingKey::generate().public_key();
    replicated
        .publish_sealing_public_key(elsewhere)
        .await
        .unwrap();
    make_unusable(&peer);
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::NeedsAccess),
        "a founder whose key file is not 32 bytes reads as needing access"
    );

    let refused = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest::default())
        .await;

    let Err(refused) = refused else {
        panic!("Generate over a published key answered {refused:?}");
    };
    let refused = refusal(refused);
    assert!(
        matches!(refused, SealingError::Published(key) if key == elsewhere),
        "Generate over a key file that is not 32 bytes, with {elsewhere} published, refused {refused:?}"
    );
    assert_eq!(
        key_file(&peer),
        b"not a key",
        "a refused Generate leaves the file"
    );
    server.abort();
}

#[tokio::test]
async fn install_refuses_over_an_unusable_key_file_when_the_cluster_names_another_key() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating(
        "ployzd-backfill-unusable-install-published-holder",
        &replicated,
    )
    .await;
    let peer =
        Peer::needing_access("ployzd-backfill-unusable-install-published", &replicated).await;
    let elsewhere = SealingKey::generate().public_key();
    replicated
        .publish_sealing_public_key(elsewhere)
        .await
        .unwrap();
    make_unusable(&peer);
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::NeedsAccess),
        "a founder whose key file is not 32 bytes reads as needing access"
    );

    let refused = peer
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed: holder.share_to(&peer).await,
            public_key: holder.held(),
            replaces: None,
        })
        .await;

    let Err(refused) = refused else {
        panic!("Install of a key the Cluster does not publish answered {refused:?}");
    };
    let refused = refusal(refused);
    assert!(
        matches!(refused, SealingError::Published(key) if key == elsewhere),
        "Install over a key file that is not 32 bytes, with {elsewhere} published, refused {refused:?}"
    );
    assert_eq!(
        key_file(&peer),
        b"not a key",
        "a refused Install leaves the file"
    );
    server.abort();
}

#[tokio::test]
async fn routes_refuse_a_key_file_they_cannot_read_and_leave_it() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-backfill-unreadable-holder", &replicated).await;
    let peer = Peer::needing_access("ployzd-backfill-unreadable", &replicated).await;
    let code = RecoveryCode::generate();
    let wrapped = holder
        .local
        .wrap_sealing_key(WrapSealingKeyRequest { code: code.clone() })
        .unwrap();
    replicated
        .publish_sealing_public_key(wrapped.public_key)
        .await
        .unwrap();
    // Reading a directory fails with neither NotFound nor InvalidData, as root too.
    let file = peer.dir.join("sealing.key");
    std::fs::create_dir(&file).unwrap();

    let inspected = sealing(&peer.local).await;
    let generated = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest::default())
        .await;
    let installed = peer
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed: holder.share_to(&peer).await,
            public_key: holder.held(),
            replaces: None,
        })
        .await;
    let recovered = peer
        .local
        .recover_sealing_key(RecoverSealingKeyRequest {
            code,
            from: ployz_core::CopyFrom::Sent {
                backup: wrapped.backup,
            },
        })
        .await;

    assert_eq!(
        inspected, None,
        "Inspect names no Sealing for a key file it cannot read"
    );
    let Err(generated) = generated else {
        panic!("Generate over an unreadable key file answered {generated:?}");
    };
    let generated = refusal(generated);
    assert!(
        matches!(generated, SealingError::Unreadable(_)),
        "Generate over an unreadable key file refused {generated:?}"
    );
    let Err(installed) = installed else {
        panic!("Install over an unreadable key file answered {installed:?}");
    };
    let installed = refusal(installed);
    assert!(
        matches!(installed, SealingError::Unreadable(_)),
        "Install over an unreadable key file refused {installed:?}"
    );
    let Err(recovered) = recovered else {
        panic!("Recover over an unreadable key file answered {recovered:?}");
    };
    let recovered = recovery_refusal(recovered);
    assert!(
        matches!(recovered, RecoveryError::Unreadable(_)),
        "Recover over an unreadable key file refused {recovered:?}"
    );
    assert!(file.is_dir(), "no route replaces a key file it cannot read");
    server.abort();
}

#[tokio::test]
async fn a_machine_holding_its_key_answers_inspect_and_generate_without_reading_the_cluster() {
    let cluster = FakeCluster::start();
    let peer = Peer::participating("ployzd-backfill-held-unread", &cluster.store()).await;
    // With no key published, this marker decides, and it is not a key: any
    // read of the Cluster's Sealing fails.
    cluster.write_sealing_awaits_recovery("not a key");

    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::Held {
            public_key: peer.held()
        }),
        "Inspect on a Machine holding its key reads no Cluster row"
    );
    let generated = peer
        .local
        .generate_sealing_key(GenerateSealingKeyRequest::default())
        .await;
    assert!(
        matches!(&generated, Ok(held) if held.public_key == peer.held()),
        "Generate on a Machine holding its key answered {generated:?}"
    );
}

#[tokio::test]
async fn a_confirmation_names_no_key_for_an_unusable_key_file() {
    let (replicated, server) = fake_cluster::store().await;
    let peer = Peer::needing_access("ployzd-backfill-unusable-confirmation", &replicated).await;
    make_unusable(&peer);

    assert_eq!(
        peer.local.held_sealing(LocalMachinePhase::Participating),
        None
    );
    server.abort();
}

#[tokio::test]
async fn install_refuses_to_publish_a_held_key_while_the_cluster_awaits_another() {
    let cluster = FakeCluster::start();
    let awaited = SealingKey::generate().public_key();
    cluster.write_sealing_awaits_recovery(&awaited.to_string());
    let peer = Peer::participating("ployzd-backfill-held-awaits-another", &cluster.store()).await;
    let held = peer.held();
    let sealed = peer.share_to(&peer).await;

    let installed = peer
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: peer.machine.id,
            sealed,
            public_key: held,
            replaces: None,
        })
        .await;

    assert!(
        matches!(
            &installed,
            Err(LocalMachineError::Sealing(SealingError::AwaitsRecovery(key))) if *key == awaited
        ),
        "Install of held key {held} while this Machine reads its Cluster awaiting {awaited} \
         answered {installed:?}",
    );
    assert_eq!(cluster.store().sealing_public_key().await.unwrap(), None);
    assert_eq!(peer.held(), held);
    assert_eq!(
        sealing(&peer.local).await,
        Some(Sealing::Held { public_key: held })
    );
}

#[tokio::test]
async fn install_publishes_a_held_key_the_cluster_awaits() {
    let cluster = FakeCluster::start();
    let peer = Peer::participating("ployzd-backfill-held-awaited", &cluster.store()).await;
    let held = peer.held();
    cluster.write_sealing_awaits_recovery(&held.to_string());
    let sealed = peer.share_to(&peer).await;

    let installed = peer
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: peer.machine.id,
            sealed,
            public_key: held,
            replaces: None,
        })
        .await
        .unwrap();

    assert_eq!(installed.public_key, held);
    assert_eq!(
        cluster.store().sealing_public_key().await.unwrap(),
        Some(held)
    );
}

#[tokio::test]
async fn install_publishes_a_held_key_over_a_malformed_marker() {
    let cluster = FakeCluster::start();
    let peer = Peer::participating("ployzd-backfill-held-malformed", &cluster.store()).await;
    let held = peer.held();
    // With no key published, this marker decides, and it is not a key: any
    // read of the Cluster's Sealing fails.
    cluster.write_sealing_awaits_recovery("not a key");
    let sealed = peer.share_to(&peer).await;

    let installed = peer
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: peer.machine.id,
            sealed,
            public_key: held,
            replaces: None,
        })
        .await
        .unwrap();

    assert_eq!(installed.public_key, held);
    assert_eq!(
        cluster.store().sealing_public_key().await.unwrap(),
        Some(held)
    );
}

#[tokio::test]
async fn install_answers_a_held_key_beside_another_published_key() {
    let (replicated, server) = fake_cluster::store().await;
    let peer = Peer::participating("ployzd-backfill-held-beside-another", &replicated).await;
    let held = peer.held();
    let elsewhere = SealingKey::generate().public_key();
    replicated
        .publish_sealing_public_key(elsewhere)
        .await
        .unwrap();
    let sealed = peer.share_to(&peer).await;

    // This pins main's answer. Whether Install should refuse a held key the
    // Cluster does not publish is a later question.
    let installed = peer
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: peer.machine.id,
            sealed,
            public_key: held,
            replaces: None,
        })
        .await
        .unwrap();

    assert_eq!(installed.public_key, held);
    assert_eq!(
        replicated.sealing_public_key().await.unwrap(),
        Some(elsewhere)
    );
    server.abort();
}

#[tokio::test]
async fn a_keyless_machine_beside_a_holder_of_another_key_awaits_recovery_and_refuses_that_key() {
    let cluster = FakeCluster::start();
    let awaited = SealingKey::generate().public_key();
    cluster.write_sealing_awaits_recovery(&awaited.to_string());
    let holder = Peer::participating("ployzd-backfill-other-holder", &cluster.store()).await;
    let keyless = Peer::needing_access("ployzd-backfill-keyless-beside", &cluster.store()).await;
    let held = holder.held();
    // The held arm of Install on the holder itself inserts what its
    // publisher's Held publish would.
    let own = holder.share_to(&holder).await;
    let _ = holder
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed: own,
            public_key: held,
            replaces: None,
        })
        .await;

    assert_eq!(
        sealing(&keyless.local).await,
        Some(Sealing::AwaitsRecovery {
            public_key: awaited
        })
    );
    let sealed = holder.share_to(&keyless).await;
    let installed = keyless
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed,
            public_key: held,
            replaces: None,
        })
        .await;
    assert!(
        matches!(
            &installed,
            Err(LocalMachineError::Sealing(SealingError::AwaitsRecovery(key))) if *key == awaited
        ),
        "Install of {held} on a Machine reading its Cluster awaiting {awaited} answered {installed:?}",
    );
    assert_eq!(keyless.key(), None);
    assert_eq!(cluster.store().sealing_public_key().await.unwrap(), None);
}

/// A Member that takes the Sealing Key over Share takes the holder's floors with it, so it
/// refuses a version signed before a forget that was never sent to it.
#[tokio::test]
async fn a_member_given_the_key_takes_its_floors_and_refuses_a_version_below_them() {
    use ployz_core::authority::{
        AuthorityRefusal, PayloadDigest, ServiceVersion, Signed, SignerKey, Timestamp,
    };
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-floors-holder", &replicated).await;
    let mut joiner = Peer::needing_access("ployzd-floors-joiner", &replicated).await;
    joiner
        .machine
        .runtime
        .capabilities
        .insert(ployz_core::FORGET_VERSIONS_CAPABILITY.to_owned());
    replicated
        .publish_local_machine(&joiner.machine)
        .await
        .unwrap();
    let signer = join_signer();
    let mut want: ployz_core::ContainerWant = serde_json::from_value(serde_json::json!({
        "state": "running", "rotation": "pending", "container": {"new": {
            "slot": {"namespace": "app", "service": "api", "kind": "service_container",
                     "creation_key": "k1"},
            "resolved_spec": {
                "service_id": ployz_core::ServiceId::random(),
                "name": "api",
                "mode": {"mode": "replicated", "replicas": 1},
                "container": {"image": format!("nginx@sha256:{}", "a".repeat(64)),
                              "pull_policy": "missing"},
            },
            "gen": 1}}}))
    .unwrap();
    let ployz_core::ContainerWant::Running {
        container: ployz_core::RunTarget::New(new),
        ..
    } = &mut want
    else {
        unreachable!()
    };
    // A Sealed value, so the spec runs only under a signature.
    new.resolved_spec.container.environment.insert(
        "TOKEN".into(),
        ployz_core::EnvValue::Sealed(ployz_core::SealedValue {
            sealed: ployz_core::Ciphertext::from_bytes(vec![1; 48]),
            scope: ployz_core::SealedScope::Shared,
            key: "TOKEN".into(),
        }),
    );
    let new = new.clone();
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let digest = PayloadDigest::of(&new.resolved_spec.to_requested(), &namespace).unwrap();
    let version = |signed_at: Timestamp, forget_older| {
        let body = ServiceVersion {
            forget_older,
            cluster: holder.held(),
            namespace: namespace.clone(),
            service: new.resolved_spec.name.clone(),
            digest,
            signed_at,
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
            parent: None,
            from: None,
        };
        Signed::sign(&body, &signer).unwrap()
    };
    let now = Timestamp::now();
    let older = version(
        Timestamp::from_millis(now.as_millis() - 60_000).unwrap(),
        false,
    );
    trust_device(&holder.local, &signer).await;
    holder
        .local
        .forget_versions(ployz_core::ForgetVersionsRequest {
            versions: vec![version(now, true)],
        })
        .await
        .unwrap();

    let sealed = holder.share_to(&joiner).await;
    joiner
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed,
            public_key: holder.held(),
            replaces: None,
        })
        .await
        .unwrap();
    trust_device(&joiner.local, &signer).await;
    let refused = joiner
        .local
        .clone()
        .at_operator_scope()
        .admit_spec(&want, None, &[older], ployzd_core::machine::Admit::Record)
        .await;

    assert!(
        matches!(
            refused,
            Err(LocalMachineError::DeployRefused(
                AuthorityRefusal::Forgotten { .. }
            ))
        ),
        "{:?}",
        refused.err()
    );
    server.abort();
}

/// A recipient whose row doesn't claim the floors may run an older ployzd, which takes only
/// the 32-byte key over Share, so it gets the key alone.
#[tokio::test]
async fn a_member_that_does_not_claim_the_floors_is_shared_a_key_an_older_ployzd_opens() {
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-older-holder", &replicated).await;
    let mut recipient = Peer::needing_access("ployzd-older-recipient", &replicated).await;
    recipient
        .machine
        .runtime
        .capabilities
        .remove(ployz_core::FORGET_VERSIONS_CAPABILITY);
    replicated
        .publish_local_machine(&recipient.machine)
        .await
        .unwrap();
    forget_api(&holder.local).await;

    let sealed = holder.share_to(&recipient).await;
    let private = recipient.local.record().wireguard_private_key.clone();
    let opened =
        SealingKey::open_from_before_floors(&sealed, &private, &holder.machine.public_key).unwrap();
    assert!(Some(opened) == holder.key());
    server.abort();
}

/// A recovery founder already participates when a holder shares it the Sealing Key, so it
/// was never sealed the holder's removals as a joiner is. It takes them over Share, so a key
/// the holder removed stops working on it too, and it keeps the keys it trusts.
#[tokio::test]
async fn a_member_given_the_key_takes_the_holders_removals() {
    use ployz_core::authority::{KeyRef, Signer};
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-removals-holder", &replicated).await;
    let mut founder = Peer::needing_access("ployzd-removals-founder", &replicated).await;
    founder
        .machine
        .runtime
        .capabilities
        .insert(ployz_core::JOIN_TRUST_CAPABILITY.to_owned());
    replicated
        .publish_local_machine(&founder.machine)
        .await
        .unwrap();
    let kept = join_signer();
    let removed = Signer::from_seed(&[2; 32]);
    for peer in [&holder, &founder] {
        trust_device(&peer.local, &kept).await;
        trust_device(&peer.local, &removed).await;
    }
    let removed_key = KeyRef::Signing {
        key: removed.public().into(),
    };
    let gone = ployz_core::RemovedMember {
        id: MachineId::random(),
        public_key: None,
    };
    holder
        .local
        .owner()
        .mutate(move |store| {
            store
                .remove_key(
                    &ployzd_core::machine::KeyChangeHeld::for_test(),
                    removed_key,
                )
                .unwrap();
            store.remove_members(&[gone]).unwrap();
        })
        .await
        .unwrap();

    let sealed = holder.share_to(&founder).await;
    founder
        .local
        .install_sealing_key(InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed,
            public_key: holder.held(),
            replaces: None,
        })
        .await
        .unwrap();

    let record = founder.local.record();
    assert_eq!(
        record.devices().collect::<Vec<_>>(),
        [ployz_core::DeviceKey::from(kept.public())]
    );
    assert_eq!(record.removed_keys(), [removed_key]);
    assert_eq!(record.removed_members(), [gone]);
    server.abort();
}

/// A Device's Volume step holds the switch, mid-destroy, when a holder shares the Sealing
/// Key with removals that remove that Device. The install waits for the step to end before
/// it stops trusting the Device, so once it returns no step the Device asked for still runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_sealing_key_install_that_removes_a_device_waits_out_its_volume_step() {
    use ployz_core::authority::{KeyRef, Signer};
    let (replicated, server) = fake_cluster::store().await;
    let holder = Peer::participating("ployzd-install-waits-holder", &replicated).await;
    let mut founder = Peer::needing_access("ployzd-install-waits-founder", &replicated).await;
    founder
        .machine
        .runtime
        .capabilities
        .insert(ployz_core::JOIN_TRUST_CAPABILITY.to_owned());
    replicated
        .publish_local_machine(&founder.machine)
        .await
        .unwrap();
    let kept = join_signer();
    let removed = Signer::from_seed(&[2; 32]);
    for peer in [&holder, &founder] {
        trust_device(&peer.local, &kept).await;
        trust_device(&peer.local, &removed).await;
    }
    let device = ployz_core::DeviceKey::from(removed.public());
    let removed_key = KeyRef::Signing { key: device };
    holder
        .local
        .owner()
        .mutate(move |store| {
            store
                .remove_key(
                    &ployzd_core::machine::KeyChangeHeld::for_test(),
                    removed_key,
                )
                .unwrap()
        })
        .await
        .unwrap();
    let sealed = holder.share_to(&founder).await;

    let mut asked = founder.local.switch_asked();
    let step = founder
        .local
        .clone()
        .with_management_client(device.into())
        .lock_switch()
        .await
        .unwrap();
    let before = *asked.borrow();
    let mut installing = tokio::spawn({
        let local = founder.local.clone();
        let request = InstallSealingKeyRequest {
            from: holder.machine.id,
            sealed,
            public_key: holder.held(),
            replaces: None,
        };
        async move { local.install_sealing_key(request).await }
    });
    let early = tokio::select! {
        installed = &mut installing => Some(installed.unwrap()),
        queued = asked.wait_for(|asked| *asked > before) => {
            queued.unwrap();
            None
        }
    };
    assert!(
        early.is_none(),
        "the install removed the Device while its Volume step held the switch: {early:?}"
    );
    assert!(
        founder
            .local
            .record()
            .accepts_management_client(&device.into())
    );
    drop(step);
    installing.await.unwrap().unwrap();
    assert!(
        !founder
            .local
            .record()
            .accepts_management_client(&device.into())
    );
    server.abort();
}
