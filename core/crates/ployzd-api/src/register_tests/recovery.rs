use super::harness::{machine_service, open_store, participating};
use crate::machine_api::MachineApi;
use ployz_core::{
    MachineRpc, RecoverSealingKeyRequest, RecoveryCode, RecoveryRefusal, RpcErrorCode,
    RpcResponseBody, SealingPublicKey, WrapSealingKeyRequest, op,
};
use ployzd_core::machine::{LocalMachine, LocalMachineError, RecoveryError};
use ployzd_core::sealing_key::SealingKey;
use tonic::{Code, Request};

fn wrap(local: &LocalMachine, code: &RecoveryCode) -> ployz_core::SealingKeyWrapped {
    local
        .wrap_sealing_key(WrapSealingKeyRequest { code: code.clone() })
        .unwrap()
}

fn held(data_dir: &std::path::Path) -> Option<SealingPublicKey> {
    SealingKey::load(data_dir)
        .unwrap()
        .map(|key| key.public_key())
}

#[tokio::test]
async fn recovery_restores_only_the_clusters_own_key() {
    let (holder, _, dir) = participating();
    let (other, _, other_dir) = participating();
    let code = RecoveryCode::generate();
    let own = held(&dir).unwrap();
    let backup = wrap(&holder, &code).backup;
    let foreign = wrap(&other, &code);
    assert_ne!(foreign.public_key, own);
    let recover = |code: &RecoveryCode, from| {
        holder.recover_sealing_key(RecoverSealingKeyRequest {
            code: code.clone(),
            from,
        })
    };
    let sent = |backup: &ployz_core::SealingKeyBackup| ployz_core::CopyFrom::Sent {
        backup: backup.clone(),
    };
    std::fs::remove_file(dir.join("sealing.key")).unwrap();
    // An ordinary founder that lost its file has no seed: it needs access, it awaits nothing.
    assert_eq!(
        super::sealing(&holder).await,
        Some(ployz_core::Sealing::NeedsAccess)
    );

    // Another Cluster's key, a seed this founder never had, a bucket and a wrong code all
    // leave the lost key lost: nothing here founds, replaces or renames the Cluster.
    assert!(matches!(
        recover(&code, sent(&foreign.backup)).await,
        Err(LocalMachineError::Recovery(RecoveryError::OtherKey(cluster))) if cluster == own
    ));
    assert!(matches!(
        recover(&code, ployz_core::CopyFrom::Seed).await,
        Err(LocalMachineError::Recovery(RecoveryError::NoBackup))
    ));
    assert!(matches!(
        recover(&RecoveryCode::generate(), sent(&backup)).await,
        Err(LocalMachineError::Recovery(RecoveryError::WrongCode))
    ));
    assert_eq!(held(&dir), None);

    let recovered = recover(&code, sent(&backup)).await.unwrap();
    assert_eq!(recovered.public_key, own);
    assert_eq!(held(&dir), Some(own));
    // A lost reply: recovering again answers the same.
    assert_eq!(recover(&code, sent(&backup)).await.unwrap(), recovered);
    assert_eq!(holder.record().membership_cluster(), Some(own));

    // A key file holding another key is never overwritten.
    let stray = SealingKey::generate();
    SealingKey::set(&dir, Some(&stray)).unwrap();
    assert!(matches!(
        recover(&code, sent(&backup)).await,
        Err(LocalMachineError::Recovery(
            RecoveryError::HeldAnother { .. }
        ))
    ));
    assert_eq!(held(&dir), Some(stray.public_key()));
    drop((holder, other));
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_dir_all(other_dir).unwrap();
}

fn routed<T>(body: T, cloud_routed: bool) -> Request<T> {
    let mut request = Request::new(body);
    if cloud_routed {
        request
            .metadata_mut()
            .insert(ployz_core::CLOUD_ROUTED_HEADER, "1".parse().unwrap());
    }
    request
}

#[tokio::test]
async fn the_management_tunnel_never_carries_a_recovery_code() {
    let (dir, store, _) = open_store("ployzd-recover-routed");
    let service = machine_service(store);
    let code = RecoveryCode::generate();
    let wrap = || {
        op::WrapSealingKey::into_request(WrapSealingKeyRequest { code: code.clone() })
            .encode()
            .unwrap()
    };
    let recover = || {
        op::RecoverSealingKey::into_request(RecoverSealingKeyRequest {
            code: code.clone(),
            from: ployz_core::CopyFrom::Seed,
        })
        .encode()
        .unwrap()
    };

    let founding = op::EnrollForRecovery::into_request(ployz_core::EnrollForRecoveryRequest {
        enroll: super::found("edge"),
        recovery: ployz_core::RecoverySeed {
            expected_public_key: SealingKey::generate().public_key(),
            backup: None,
        },
    })
    .encode()
    .unwrap();

    let recovered = service.recover_sealing_key(routed(recover(), true)).await;
    let wrapped = service.wrap_sealing_key(routed(wrap(), true)).await;
    let founded = service.enroll_for_recovery(routed(founding, true)).await;
    for response in [recovered, wrapped, founded] {
        let response = response.unwrap().into_inner().decode_response().unwrap();
        let RpcResponseBody::Error(error) = response.body else {
            panic!("a Cloud-routed recovery code was accepted");
        };
        assert_eq!(error.code, RpcErrorCode::Unsupported, "{error:?}");
        assert_eq!(
            error.evidence::<RecoveryRefusal>(),
            Some(RecoveryRefusal::CloudRouted)
        );
    }
    let direct = service
        .wrap_sealing_key(routed(wrap(), false))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap()
        .decode::<op::WrapSealingKey>()
        .unwrap();
    assert_eq!(Some(direct.public_key), held(&dir));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_cloud_slot_needs_full_access_to_wrap_or_recover() {
    let (dir, store, _) = open_store("ployzd-recover-scope");
    let api = MachineApi::from_local(machine_service(store));
    let socket_dir = tempfile::tempdir().unwrap();
    let (mut client, server) = crate::machine_api::test_socket::served(
        api,
        &crate::machine_api::test_socket::socket_in(socket_dir.path()),
    )
    .await;
    let code = RecoveryCode::generate();
    let operator = |body| {
        let mut request = Request::new(body);
        request
            .metadata_mut()
            .insert(ployz_core::OPERATOR_SCOPE_HEADER, "1".parse().unwrap());
        request
    };

    let wrap = client
        .wrap_sealing_key(operator(
            op::WrapSealingKey::into_request(WrapSealingKeyRequest { code: code.clone() })
                .encode()
                .unwrap(),
        ))
        .await
        .expect_err("the cloud slot must not wrap the Sealing Key");
    let recover = client
        .recover_sealing_key(operator(
            op::RecoverSealingKey::into_request(RecoverSealingKeyRequest {
                code,
                from: ployz_core::CopyFrom::Seed,
            })
            .encode()
            .unwrap(),
        ))
        .await
        .expect_err("the cloud slot must not recover the Sealing Key");

    for (status, capability) in [
        (wrap, "ployz.sealing.wrap.v1"),
        (recover, "ployz.sealing.recover.v1"),
    ] {
        assert_eq!(status.code(), Code::PermissionDenied, "{status:?}");
        assert!(
            status
                .message()
                .contains(&format!("{capability} needs Full access")),
            "{status:?}"
        );
    }
    server.abort();
    let _ = std::fs::remove_dir_all(dir);
}
