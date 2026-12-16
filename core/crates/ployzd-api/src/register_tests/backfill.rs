use super::*;
use ployz_core::{GenerateSealingKeyRequest, InstallSealingKeyRequest, ShareSealingKeyRequest};

#[tokio::test]
async fn legacy_share_releases_no_key_even_for_a_confirmed_member() {
    let (entry, _, dir) = participating();
    let joiner = request("member", WireGuardPublicKey([2; 32]));
    let assigned = register_published(&entry, &joiner)
        .await
        .unwrap()
        .assigned_machine;
    let stranger = request("stranger", WireGuardPublicKey([3; 32]));
    for (machine, public_key) in [
        (assigned.id, assigned.public_key),
        (assigned.id, stranger.public_key),
        (stranger.machine_id, stranger.public_key),
    ] {
        for join_approval in [None, assigned.join_approval.clone()] {
            let result = entry
                .share_sealing_key(ShareSealingKeyRequest {
                    machine,
                    public_key,
                    join_approval,
                })
                .await;
            assert!(matches!(result, Err(LocalMachineError::Unavailable(_))));
        }
    }
    entry
        .require_unused_join(stranger.machine_id)
        .await
        .unwrap();
    assert!(entry.record().accepts_machine(&assigned));
    drop(entry);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn legacy_backfill_cannot_create_or_replace_the_local_key() {
    let (entry, founder, dir) = participating();
    let key = SealingKey::generate();
    let request = InstallSealingKeyRequest {
        from: founder.id,
        sealed: key.seal_to(&founder.public_key).unwrap(),
        public_key: key.public_key(),
        replaces: None,
    };
    let path = dir.join("sealing.key");
    let original = std::fs::read(&path).unwrap();
    for bytes in [Some(original), Some(b"not a key".to_vec()), None] {
        if let Some(contents) = &bytes {
            std::fs::write(&path, contents).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
        assert!(matches!(
            entry
                .generate_sealing_key(GenerateSealingKeyRequest::default())
                .await,
            Err(LocalMachineError::Unavailable(_))
        ));
        assert!(matches!(
            entry.install_sealing_key(request.clone()).await,
            Err(LocalMachineError::Unavailable(_))
        ));
        assert_eq!(std::fs::read(&path).ok(), bytes);
    }
    std::fs::create_dir(&path).unwrap();
    assert_eq!(sealing(&entry).await, None);
    assert!(matches!(
        entry.install_sealing_key(request).await,
        Err(LocalMachineError::Unavailable(_))
    ));
    assert!(path.is_dir());
    drop(entry);
    std::fs::remove_dir_all(dir).unwrap();
}
