use super::harness::{machine_service, open_store, participating};
use crate::machine_api::MachineApi;
use ployz_core::{
    MachineRpc, RecoverSealingKeyRequest, RecoveryCode, RecoveryRefusal, RpcErrorCode,
    RpcResponseBody, SealingPublicKey, WrapSealingKeyRequest, op,
};
use ployzd_core::machine::{LocalMachine, LocalMachineError};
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
async fn recovery_cannot_replace_the_founders_key() {
    let (holder, _, dir) = participating();
    let (other, _, other_dir) = participating();
    let code = RecoveryCode::generate();
    let own = held(&dir).unwrap();
    let wrapped = wrap(&other, &code);
    assert_ne!(wrapped.public_key, own);
    for from in [
        ployz_core::CopyFrom::Seed,
        ployz_core::CopyFrom::Sent {
            backup: wrapped.backup,
        },
    ] {
        let result = holder
            .recover_sealing_key(RecoverSealingKeyRequest {
                code: code.clone(),
                from,
            })
            .await;
        assert!(matches!(result, Err(LocalMachineError::Unavailable(_))));
        assert_eq!(held(&dir), Some(own));
    }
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

    let response = service
        .recover_sealing_key(routed(recover(), true))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    assert!(
        matches!(response.body,RpcResponseBody::Error(error) if error.code == RpcErrorCode::Unavailable)
    );
    let response = service.wrap_sealing_key(routed(wrap(), true)).await;
    let response = response.unwrap().into_inner().decode_response().unwrap();
    let RpcResponseBody::Error(error) = response.body else {
        panic!("a Cloud-routed recovery code was accepted");
    };
    assert_eq!(error.code, RpcErrorCode::Unsupported, "{error:?}");
    assert_eq!(
        error.evidence::<RecoveryRefusal>(),
        Some(RecoveryRefusal::CloudRouted)
    );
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
