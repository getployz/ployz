use ployz_core::{CLOUD_ROUTED_HEADER, LOCAL_RELAY_HEADER, OPERATOR_SCOPE_HEADER, Rpc, op};
use tonic::{body::Body, codegen::http};

use super::{Listener, refuse_local};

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

#[test]
fn a_set_device_from_the_local_socket_is_marked_for_peers() {
    let mut asked = request(op::SetDevice::PATH, true, &[]);
    assert!(refuse_local(&mut asked, Listener::Mesh).is_none());
    assert!(asked.headers().contains_key(LOCAL_RELAY_HEADER));
}

#[test]
fn a_peer_takes_a_relayed_set_device_at_full_scope() {
    let mut relayed = request(op::SetDevice::PATH, false, &[LOCAL_RELAY_HEADER]);
    assert!(refuse_local(&mut relayed, Listener::Mesh).is_none());
    assert!(full(&relayed));
    assert!(!relayed.headers().contains_key(LOCAL_RELAY_HEADER));
}

#[test]
fn a_relay_mark_lifts_nothing_cloud_routed_or_other_than_set_device() {
    let mut routed = request(
        op::SetDevice::PATH,
        false,
        &[LOCAL_RELAY_HEADER, CLOUD_ROUTED_HEADER],
    );
    assert!(refuse_local(&mut routed, Listener::Mesh).is_some());
    let mut other = request(op::SetManagementClient::PATH, false, &[LOCAL_RELAY_HEADER]);
    assert!(refuse_local(&mut other, Listener::Mesh).is_some());
    let mut unmarked = request(op::SetDevice::PATH, false, &[]);
    assert!(refuse_local(&mut unmarked, Listener::Mesh).is_some());
}

#[test]
fn an_operator_on_the_local_socket_relays_nothing() {
    let mut asked = request(
        op::SetDevice::PATH,
        true,
        &[OPERATOR_SCOPE_HEADER, LOCAL_RELAY_HEADER],
    );
    let _ = refuse_local(&mut asked, Listener::Mesh);
    assert!(!asked.headers().contains_key(LOCAL_RELAY_HEADER));
}

#[test]
fn a_listener_off_the_mesh_takes_no_relay() {
    let mut relayed = request(op::SetDevice::PATH, false, &[LOCAL_RELAY_HEADER]);
    assert!(refuse_local(&mut relayed, Listener::Open).is_some());
}
