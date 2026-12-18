use super::*;
use ployz_core::{IngressDoors, MachineRpc, RpcError, RpcResponseBody, op};
use serde_json::{Value, json};

/// Declare `doors` through the route, as JSON so a Door this release doesn't know reaches it.
async fn declare(
    service: &crate::machine_api::MachineService,
    doors: Value,
) -> Result<IngressDoors, RpcError> {
    let request = op::SetClusterDoors::into_request(
        serde_json::from_value(json!({ "doors": doors })).unwrap(),
    );
    let response = service
        .set_cluster_doors(tonic::Request::new(request.encode().unwrap()))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    if let RpcResponseBody::Error(error) = response.body {
        return Err(error);
    }
    Ok(response.decode::<op::SetClusterDoors>().unwrap().doors)
}

async fn enrolled_doors(entry: &LocalMachine) -> Option<IngressDoors> {
    entry
        .list_machines(None, ployz_core::ListMachinesRequest::default())
        .await
        .unwrap()
        .enrollment
        .unwrap()
        .doors
}

/// A joiner whose client opens the Public Door and can't follow any other declaration.
fn public_only_client(name: &str, key: u8, subnet: &str) -> RegisterRequest {
    RegisterRequest {
        assigned_subnet: Some(subnet.parse().unwrap()),
        capabilities: vec![ployz_core::JOIN_TRUST_CAPABILITY.to_owned()],
        ..request(name, WireGuardPublicKey([key; 32]))
    }
}

fn cannot_follow(refused: &RpcError) {
    assert_eq!(refused.code, RpcErrorCode::Unsupported, "{refused:?}");
    assert_eq!(
        refused.details.get("capability"),
        Some(&json!(ployz_core::SET_CLUSTER_DOORS_CAPABILITY))
    );
}

// Catches a declaration the route answers but never retains, an unknown Door that
// replaces the held one, a retry that changes what enrollment shows, and a joiner
// admitted on a client that would open the Public Door where the Cluster declared otherwise.
#[tokio::test]
async fn a_declared_door_set_is_what_enrollment_shows_and_whom_registration_admits() {
    let (dir, owner, _) = open_store("ployzd-register-doors");
    let service = machine_service(owner);
    let entry = service.local();
    let old = public_only_client("old", 1, "10.210.1.0/24");
    assert_eq!(enrolled_doors(&entry).await, None);
    cannot_follow(&rpc_register(&service, old.clone()).await.unwrap_err());

    assert_eq!(
        declare(&service, json!(["tunnel"])).await.unwrap(),
        IngressDoors::tunnel()
    );
    assert_eq!(enrolled_doors(&entry).await, Some(IngressDoors::tunnel()));
    cannot_follow(&rpc_register(&service, old.clone()).await.unwrap_err());
    let new = RegisterRequest {
        assigned_subnet: Some("10.210.2.0/24".parse().unwrap()),
        ..request("new", WireGuardPublicKey([2; 32]))
    };
    let joined = register_published(&entry, &new).await.unwrap();
    assert!(entry.record().accepts_machine(&joined.assigned_machine));

    let unknown = declare(&service, json!(["public", "window"]))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, RpcErrorCode::InvalidArgument, "{unknown:?}");
    assert_eq!(enrolled_doors(&entry).await, Some(IngressDoors::tunnel()));
    cannot_follow(&rpc_register(&service, old.clone()).await.unwrap_err());

    for _ in 0..2 {
        assert_eq!(
            declare(&service, json!(["public"])).await.unwrap(),
            IngressDoors::public()
        );
        assert_eq!(enrolled_doors(&entry).await, Some(IngressDoors::public()));
    }
    let admitted = register_published(&entry, &old).await.unwrap();
    assert_eq!(admitted.assigned_machine.name.as_str(), "old");
    assert!(entry.record().accepts_machine(&admitted.assigned_machine));
    drop((service, entry));
    std::fs::remove_dir_all(dir).unwrap();
}
