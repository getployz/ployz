use super::*;
use ployz_core::{IngressDoors, MachineRpc, RpcResponseBody, SetClusterDoorsRequest, op};

#[tokio::test]
async fn unavailable_door_declarations_do_not_change_enrollment() {
    let (dir, owner, _) = open_store("ployzd-register-doors");
    let service = machine_service(owner);
    for doors in [
        IngressDoors::closed(),
        IngressDoors::public(),
        IngressDoors::tunnel(),
        IngressDoors::both(),
    ] {
        let request = op::SetClusterDoors::into_request(SetClusterDoorsRequest { doors });
        let response = service
            .set_cluster_doors(tonic::Request::new(request.encode().unwrap()))
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap();
        assert!(
            matches!(response.body, RpcResponseBody::Error(error) if error.code == RpcErrorCode::Unavailable)
        );
    }
    let entry = service.local();
    let snapshot = entry
        .list_machines(None, ployz_core::ListMachinesRequest::default())
        .await
        .unwrap()
        .enrollment
        .unwrap();
    assert_eq!(snapshot.doors, None);
    let registered = register_published(&entry, &request("peer", WireGuardPublicKey([2; 32])))
        .await
        .unwrap();
    assert!(entry.record().accepts_machine(&registered.assigned_machine));
    drop((service, entry));
    std::fs::remove_dir_all(dir).unwrap();
}
