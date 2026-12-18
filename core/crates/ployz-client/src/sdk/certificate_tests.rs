use std::sync::{Arc, Mutex};

use ployz_core::{
    CertificateMaterialPublished, MachineId, MachineList, MachineObservation,
    MembershipObservation, OpaquePayload, PublishCertificateMaterialRequest, RpcError,
    RpcErrorCode, RpcRequestBody, RpcResponse,
};
use tonic::{Request, Response};

use super::Session;
use crate::global_fixtures::machine;

/// Publish a Clear through a Session entering at `entry` and holding a route to each of
/// `routed`, where each daemon refuses an upload unless `holders` names it, as the
/// Server's role check does. Returns the outcome and the Machines that were sent it.
async fn publish(
    entry: char,
    routed: &[char],
    holders: &[char],
) -> (
    Result<CertificateMaterialPublished, RpcError>,
    Vec<MachineId>,
) {
    let listed: Vec<_> = ['e', 'f', 'a']
        .into_iter()
        .map(|hex| {
            let mut row = machine(hex, &format!("server-{hex}"));
            row.accepts_ingress = holders.contains(&hex);
            MachineObservation::new(row, MembershipObservation::Up)
        })
        .collect();
    let holding: Vec<_> = holders.iter().copied().map(id).collect();
    let fleet: Vec<_> = std::iter::once(entry)
        .chain(routed.iter().copied())
        .map(id)
        .collect();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let asked = sent.clone();
    let client = crate::connect::test_support::fleet_client(
        crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
        &fleet,
        move |selected: MachineId, rpc: Request<OpaquePayload>| {
            let (listed, holding, asked) = (listed.clone(), holding.clone(), asked.clone());
            async move {
                #[expect(
                    clippy::wildcard_enum_match_arm,
                    reason = "fixture rejects unrelated operations"
                )]
                let response = match rpc.into_inner().decode_request().unwrap().body {
                    RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                        enrollment: None,
                        machines: listed,
                    }),
                    RpcRequestBody::PublishCertificateMaterial(_) => {
                        asked.lock().unwrap().push(selected);
                        if holding.contains(&selected) {
                            RpcResponse::from(CertificateMaterialPublished {})
                        } else {
                            RpcResponse::from(RpcError::conflict(
                                "this Server does not hold certificate keys",
                            ))
                        }
                    }
                    other => panic!("unexpected RPC: {other:?}"),
                };
                Ok(Response::new(response.encode().unwrap()))
            }
        },
    )
    .await;
    let request: PublishCertificateMaterialRequest = serde_json::from_value(
        serde_json::json!({ "hostname": "*.example.com", "change": { "action": "clear" } }),
    )
    .unwrap();
    let result = Session::connected(client)
        .publish_certificate_material(request)
        .await;
    let sent = sent.lock().unwrap().clone();
    (result, sent)
}

fn id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

// Catches an upload sent to an entry without web traffic, which refuses it, while a
// Server with web traffic was reachable directly.
#[tokio::test]
async fn an_upload_goes_to_the_entry_when_it_holds_the_role_else_to_a_reached_holder() {
    for (entry, routed, holders, to, why) in [
        (
            'e',
            &['f', 'a'][..],
            &['e', 'f'][..],
            'e',
            "the entry holds the role",
        ),
        (
            'e',
            &['f', 'a'],
            &['a'],
            'a',
            "only a routed Server holds it",
        ),
    ] {
        let (result, sent) = publish(entry, routed, holders).await;
        result.unwrap_or_else(|error| panic!("{why}: {error:?}"));
        assert_eq!(sent, vec![id(to)], "{why}");
    }
}

#[tokio::test]
async fn an_upload_no_reached_server_can_keep_is_refused_before_anything_is_sent() {
    for (routed, holders, why) in [
        (&['f'][..], &['a'][..], "the only holder has no route"),
        (&['f', 'a'], &[], "no Server holds the role"),
    ] {
        let (result, sent) = publish('e', routed, holders).await;
        let error = result.expect_err(why);
        assert_eq!(error.code, RpcErrorCode::Conflict, "{why}");
        assert!(
            error.message.contains("serves web traffic"),
            "{why}: {error:?}"
        );
        assert!(sent.is_empty(), "{why}: {sent:?}");
    }
}
