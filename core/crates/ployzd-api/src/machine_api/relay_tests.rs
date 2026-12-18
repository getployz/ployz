use ployz_core::{CLOUD_ROUTED_HEADER, OPERATOR_SCOPE_HEADER, Rpc, op};
use tonic::{body::Body, codegen::http};

use super::refuse_local;

fn request(path: &str, socket: bool, marks: &[&'static str]) -> http::Request<Body> {
    let mut request = http::Request::builder()
        .uri(path)
        .body(Body::empty())
        .unwrap();
    if socket {
        request
            .extensions_mut()
            .insert(tonic::transport::server::UdsConnectInfo {
                peer_addr: None,
                peer_cred: None,
            });
    }
    for mark in marks {
        request
            .headers_mut()
            .insert(*mark, http::HeaderValue::from_static("1"));
    }
    request
}

fn full(request: &http::Request<Body>) -> bool {
    !request.headers().contains_key(OPERATOR_SCOPE_HEADER)
}

/// The mark an entry Server once set on a Full `SetDevice` it forwarded from its own socket
/// lifts nothing now: a mesh caller that sends it stays an Operator.
#[test]
fn a_relay_mark_lifts_nothing() {
    const RETIRED_RELAY_MARK: &str = "ployz-local-relay";
    for marks in [
        &[RETIRED_RELAY_MARK][..],
        &[RETIRED_RELAY_MARK, CLOUD_ROUTED_HEADER],
    ] {
        let mut relayed = request(op::SetDevice::PATH, false, marks);
        let refused = refuse_local(&mut relayed).expect("a mesh SetDevice is refused");
        let status = tonic::Status::from_header_map(refused.headers()).unwrap();
        assert_eq!(status.code(), tonic::Code::PermissionDenied, "{marks:?}");
        assert!(!full(&relayed), "{marks:?}");
    }
}

#[tokio::test]
async fn a_previous_line_service_is_refused_before_target_resolution() {
    use tonic::codegen::Service as _;
    let dir = tempfile::tempdir().unwrap();
    let store = ployzd_core::machine::test_support::founder(dir.path(), "entry");
    let owner = ployzd_core::machine::RecordOwner::spawn(store).unwrap();
    let mut api = super::MachineApi::builder(owner).build();
    for method in ["SetDevice", "Exec", "Build"] {
        let path = format!("/ployz.rpc.v1.MachineRpc/{method}");
        let mut asked = request(&path, true, &[]);
        asked
            .headers_mut()
            .insert("machine", http::HeaderValue::from_static("absent"));
        let response = api.call(asked).await.unwrap();
        let status = tonic::Status::from_header_map(response.headers()).unwrap();
        assert_eq!(status.code(), tonic::Code::Unimplemented);
        assert_eq!(
            ployz_core::status_details(status.details()),
            Some(serde_json::json!({"protocol_major": ployz_core::PROTOCOL_MAJOR}))
        );
    }
}
