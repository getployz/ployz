use std::collections::BTreeMap;

use ployz_core::{
    AdvertisedEndpoint, DockerVolume, DockerVolumeId, DockerVolumeName, Machine,
    MembershipObservation, WireGuardPublicKey,
};
use serde_json::json;

use super::*;
use crate::connect::test_support;

#[test]
fn an_unanswered_call_names_the_machine_in_its_deepest_line() {
    let machine = machine_id('a');
    let silent = ConnectError::Rpc(crate::transport::TransportError::budget_expired(
        "deadline has elapsed",
    ));

    let error = answered_by(&machine, silent);

    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(
        error.message,
        format!("Machine {machine} did not answer: deadline has elapsed")
    );
    assert!(error.timed_out(), "{error:?}");
    assert!(error.cause.is_empty(), "{:?}", error.cause);
    assert!(error.target_unanswered());
    assert_eq!(error.details.get("machine_id"), Some(&json!(machine)));
}

#[test]
fn a_machine_answer_keeps_its_own_words() {
    let answered = unavailable("Docker Volume was created but could not be verified");

    let error = answered_by(&machine_id('a'), ConnectError::Remote(answered.clone()));

    assert_eq!(error, answered);
}

#[test]
fn a_call_whose_connection_dropped_may_still_have_done_the_work() {
    let dropped = answered_by(
        &machine_id('a'),
        ConnectError::from(tonic::Status::from_error(Box::new(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "connection lost",
        )))),
    );
    assert!(dropped.reply_lost(), "{dropped:?}");
    assert_eq!(
        dropped.details.get("machine_id"),
        Some(&json!(machine_id('a').to_string()))
    );

    let sent = answered_by(
        &machine_id('a'),
        ConnectError::from(tonic::Status::unavailable("Cluster is not available")),
    );
    assert!(!sent.reply_lost(), "the daemon answered: {sent:?}");
}

#[test]
fn a_machine_that_sends_unavailable_itself_is_not_called_silent() {
    let error = answered_by(
        &machine_id('a'),
        ConnectError::from(tonic::Status::unavailable("Cluster is not available")),
    );

    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(error.message, "Cluster is not available");
    assert!(!error.target_unanswered());
}

#[test]
fn a_lost_entry_does_not_blame_the_target() {
    let error = answered_by(
        &machine_id('a'),
        ConnectError::from(tonic::Status::deadline_exceeded(
            "entry Machine reconnect timed out",
        )),
    );

    assert_eq!(error.message, "entry Machine reconnect timed out");
}

pub(super) fn machine(hex: char) -> MachineObservation {
    MachineObservation::new(
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: machine_id(hex),
            name: MachineName::parse(format!("machine-{hex}")).unwrap(),
            subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
                .parse()
                .unwrap(),
            public_key: WireGuardPublicKey([hex as u8; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::<AdvertisedEndpoint>::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        },
        MembershipObservation::Up,
    )
}

fn machine_id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

fn docker_volume(machine: char, name: &str) -> DockerVolume {
    DockerVolume {
        id: DockerVolumeId {
            machine_id: machine_id(machine),
            name: DockerVolumeName::parse(name).unwrap(),
        },
        options: BTreeMap::from([("type".into(), "none".into())]),
        labels: BTreeMap::from([("keep".into(), "out".into())]),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    }
}

fn unavailable(message: &str) -> RpcError {
    RpcError::unavailable(message)
}

#[test]
fn a_reset_does_not_report_the_builder_cache_as_lost() {
    let cache = format!("buildx_buildkit_{}0_state", ployz_build::builder_name());
    let lost = volumes_lost(VolumeInventory {
        volumes: vec![docker_volume('a', &cache), docker_volume('a', "app_data")],
        failures: Vec::new(),
        incarnations: Vec::new(),
    });
    assert_eq!(
        lost,
        [DataLoss::DockerVolume {
            id: docker_volume('a', "app_data").id.into()
        }]
    );
}

#[test]
fn an_ingress_off_wait_holds_only_once_the_role_is_off() {
    let mut observed = machine('a').machine;
    assert!(!RoleSetting::IngressOff.holds(&observed));
    observed.accepts_ingress = false;
    assert!(RoleSetting::IngressOff.holds(&observed));
    assert!(!RoleSetting::IngressOn.holds(&observed));
}

/// A Machine that drops `ListMachines` and refuses to describe itself, as a bare
/// endpoint now held by another daemon does.
async fn redialed_into_a_refusal(bounded: bool) -> Option<MachineId> {
    let (mut client, server) =
        test_support::rpc_client(|rpc: tonic::Request<OpaquePayload>| async move {
            let body = rpc.into_inner().decode_request().unwrap().body;
            if matches!(body, ployz_core::RpcRequestBody::DescribeContract(_)) {
                Err(tonic::Status::unauthenticated("not authorized"))
            } else {
                Err(tonic::Status::unavailable("restarting"))
            }
        })
        .await;
    client.enter_at(machine_id('a'));
    let refused = if bounded {
        client
            .call::<op::ListMachines>(
                ListMachinesRequest::default(),
                Call::target_read(&MachineTarget::from(&machine_id('a'))),
            )
            .await
    } else {
        client
            .call::<op::ListMachines>(ListMachinesRequest::default(), Call::read())
            .await
    };
    assert!(refused.is_err(), "{refused:?}");
    server.abort();
    client.entry_machine()
}

#[tokio::test(start_paused = true)]
async fn a_redial_the_new_daemon_refuses_forgets_the_machine_it_replaced() {
    assert_eq!(redialed_into_a_refusal(false).await, None);
    assert_eq!(redialed_into_a_refusal(true).await, None);
}

#[tokio::test]
async fn a_redial_whose_entry_fails_its_check_leaves_every_clone_on_the_old_channel() {
    let (mut client, _old) = test_support::rpc_client(|_| async {
        Err(tonic::Status::not_found("answered by the old daemon"))
    })
    .await;
    let (other, _new) =
        test_support::rpc_client(|_| async { Err(tonic::Status::unavailable("not ready")) }).await;
    client
        .session
        .use_connector(test_support::connector(other.session.channel()));
    let clone = client.clone();

    assert!(client.session.redial_shared().await.is_err());

    let answer = clone.entry_id().await.unwrap_err();
    assert!(format!("{answer:?}").contains("old daemon"), "{answer:?}");
}

#[tokio::test]
async fn a_redial_that_reaches_another_machine_is_refused_and_keeps_the_old_channel() {
    let (mut client, _old) = test_support::rpc_client(|_| async {
        Err(tonic::Status::not_found("answered by the old daemon"))
    })
    .await;
    let (other, _new) = test_support::rpc_client(|_| async {
        let described = ployz_core::RpcResponse::from(ployz_core::ContractDescription {
            attest: None,
            machine_id: machine_id('b'),
            protocol_major: ployz_core::PROTOCOL_MAJOR,
            daemon_version: "test".into(),
            capabilities: Default::default(),
            sealing: None,
        });
        Ok(tonic::Response::new(described.encode().unwrap()))
    })
    .await;
    client.enter_at(machine_id('a'));
    client
        .session
        .use_connector(test_support::connector(other.session.channel()));

    // A client whose last redial failed has forgotten its entry, and still refuses.
    let mut forgot = client.clone();
    forgot.session.lose_entry();
    for redialing in [client.clone(), forgot] {
        let refused = redialing.redial_shared().await;
        assert!(
            matches!(refused, Err(ConnectError::IdentityMismatch { .. })),
            "{refused:?}"
        );
    }

    let answer = client.clone().entry_id().await.unwrap_err();
    assert!(format!("{answer:?}").contains("old daemon"), "{answer:?}");
}

#[tokio::test]
async fn a_shared_redial_whose_daemon_will_not_say_which_machine_it_is_keeps_the_old_channel() {
    let (mut client, _old) = test_support::rpc_client(|_| async {
        Err(tonic::Status::not_found("answered by the old daemon"))
    })
    .await;
    let (other, _new) = test_support::rpc_client(|_| async {
        let refused = ployz_core::RpcResponse::from(unavailable("not this Machine's caller"));
        Ok(tonic::Response::new(refused.encode().unwrap()))
    })
    .await;
    client.enter_at(machine_id('a'));
    client
        .session
        .use_connector(test_support::connector(other.session.channel()));

    let refused = client.session.redial_shared().await;
    assert!(
        matches!(refused, Err(ConnectError::Remote(_))),
        "{refused:?}"
    );

    // A retry's redial forgets its entry before it dials, and still refuses.
    let refused = client.clone().session.redial().await;
    assert!(
        matches!(refused, Err(ConnectError::Remote(_))),
        "{refused:?}"
    );

    let answer = client.clone().entry_id().await.unwrap_err();
    assert!(format!("{answer:?}").contains("old daemon"), "{answer:?}");
}

#[tokio::test]
async fn a_retry_redial_that_reaches_another_machine_moves_only_that_client() {
    let (mut client, _old) = test_support::rpc_client(|_| async {
        Err(tonic::Status::not_found("answered by the old daemon"))
    })
    .await;
    let (other, _new) = test_support::rpc_client(|_| async {
        let described = ployz_core::RpcResponse::from(ployz_core::ContractDescription {
            attest: None,
            machine_id: machine_id('b'),
            protocol_major: ployz_core::PROTOCOL_MAJOR,
            daemon_version: "test".into(),
            capabilities: Default::default(),
            sealing: None,
        });
        Ok(tonic::Response::new(described.encode().unwrap()))
    })
    .await;
    client.enter_at(machine_id('a'));
    client
        .session
        .use_connector(test_support::connector(other.session.channel()));

    // As a Server reset under `server add` does, the endpoint now answers as another
    // Machine; the retry follows it. A clone whose last redial failed has forgotten
    // its entry, and still moves only itself.
    let mut forgot = client.clone();
    forgot.session.lose_entry();
    for mut retrying in [client.clone(), forgot] {
        retrying.session.redial().await.unwrap();
        assert_eq!(retrying.entry_machine(), Some(machine_id('b')));
        assert_eq!(retrying.entry_id().await.unwrap(), machine_id('b'));
    }

    let answer = client.clone().entry_id().await.unwrap_err();
    assert!(format!("{answer:?}").contains("old daemon"), "{answer:?}");
}

/// Machine `a`, whose dials confirm with each of `sealings` in turn, and whose Inspect
/// reports the same. Its runtime changes send what [`Self::changed`] gets. Any other call
/// drops, as a restarting daemon's does. It logs every call it is asked.
struct Resealing {
    sealings: std::sync::Mutex<std::collections::VecDeque<Option<ployz_core::Sealing>>>,
    calls: Arc<std::sync::Mutex<Vec<&'static str>>>,
    /// Holds the next dial's confirmation until notified.
    hold: std::sync::Mutex<Option<Arc<tokio::sync::Notify>>>,
    messages: Arc<std::sync::Mutex<Option<ChangeMessages>>>,
}

type ChangeMessages = tokio::sync::mpsc::UnboundedReceiver<Result<OpaquePayload, tonic::Status>>;

type Answer =
    futures_util::future::BoxFuture<'static, Result<tonic::Response<OpaquePayload>, tonic::Status>>;

impl Resealing {
    fn new(sealings: Vec<Option<ployz_core::Sealing>>) -> Arc<Self> {
        let (_changed, messages) = tokio::sync::mpsc::unbounded_channel();
        Arc::new(Self {
            sealings: std::sync::Mutex::new(sealings.into()),
            calls: Arc::default(),
            hold: std::sync::Mutex::default(),
            messages: Arc::new(std::sync::Mutex::new(Some(messages))),
        })
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    /// Hold the next dial's confirmation until the returned Notify lets it answer.
    fn hold_next_dial(&self) -> Arc<tokio::sync::Notify> {
        let hold = Arc::new(tokio::sync::Notify::new());
        *self.hold.lock().unwrap() = Some(hold.clone());
        hold
    }

    /// A client of Machine `a`, opened as a session expecting `expect` is.
    async fn open(
        self: &Arc<Self>,
        expect: Option<crate::transport::ClusterExpectation>,
    ) -> Client {
        let connector: Arc<dyn Connector> = self.clone();
        connect_one(
            &Connection::unix("/scripted/entry.sock").unwrap(),
            &ConnectionSource::Cloud,
            &connector,
            false,
            expect
                .map(crate::transport::ClusterDemand::Reports)
                .as_ref(),
        )
        .await
        .unwrap()
    }

    /// How Machine `a` answers a unary call, confirming with `sealing` once `held` lets it.
    fn unary(
        &self,
        sealing: Option<ployz_core::Sealing>,
        held: Option<Arc<tokio::sync::Notify>>,
    ) -> impl Fn(tonic::Request<OpaquePayload>) -> Answer + Clone + Send + Sync + 'static {
        let calls = self.calls.clone();
        move |rpc: tonic::Request<OpaquePayload>| {
            let calls = calls.clone();
            let held = held.clone();
            Box::pin(async move {
                let body = rpc.into_inner().decode_request().unwrap().body;
                let answer = if matches!(body, ployz_core::RpcRequestBody::DescribeContract(_)) {
                    calls.lock().unwrap().push("DescribeContract");
                    if let Some(held) = held {
                        held.notified().await;
                    }
                    ployz_core::RpcResponse::from(ployz_core::ContractDescription {
                        attest: None,
                        machine_id: machine_id('a'),
                        protocol_major: ployz_core::PROTOCOL_MAJOR,
                        daemon_version: "test".into(),
                        capabilities: [ployz_core::CapabilityName::parse(
                            ployz_core::RUNTIME_CHANGES_CAPABILITY,
                        )
                        .unwrap()]
                        .into(),
                        sealing,
                    })
                } else if matches!(body, ployz_core::RpcRequestBody::Inspect(_)) {
                    calls.lock().unwrap().push("Inspect");
                    let answering = machine('a').machine;
                    ployz_core::RpcResponse::from(ployz_core::MachineDetails {
                        devices: Vec::new(),
                        removed_keys: Vec::new(),
                        removed_grants: Vec::new(),
                        id: answering.id,
                        phase: ployz_core::LocalMachinePhase::Joining,
                        public_key: answering.public_key,
                        advertised_endpoints: Vec::new(),
                        machine: Some(answering),
                        rtts: Vec::new(),
                        passkeys: Vec::new(),
                        management_clients: Vec::new(),
                        telemetry: None,
                        storage: None,
                        upgrade: None,
                        token: None,
                        sealing,
                        recovery_holders: None,
                        founding: Default::default(),
                        grants: Vec::new(),
                    })
                } else {
                    calls.lock().unwrap().push("another call");
                    return Err(tonic::Status::unavailable("restarting"));
                };
                Ok(tonic::Response::new(answer.encode().unwrap()))
            }) as Answer
        }
    }
}

#[tonic::async_trait]
impl Connector for Resealing {
    async fn connect(&self, _: &Connection) -> Result<Channel, ConnectError> {
        let sealing = self
            .sealings
            .lock()
            .unwrap()
            .pop_front()
            .expect("a sealing for every dial");
        let held = self.hold.lock().unwrap().take();
        let calls = self.calls.clone();
        let messages = self.messages.clone();
        let (daemon, _server) = test_support::rpc_routes(
            self.unary(sealing, held),
            &[op::RuntimeChanges::PATH],
            move |_| {
                calls.lock().unwrap().push("RuntimeChanges");
                let messages = messages
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap_or_else(|| tokio::sync::mpsc::unbounded_channel().1);
                async move {
                    Ok(tonic::Response::new(
                        tokio_stream::wrappers::UnboundedReceiverStream::new(messages),
                    ))
                }
            },
        )
        .await;
        Ok(daemon.session.channel())
    }

    async fn dial_proxy(
        &self,
        _: &Connection,
        _: &str,
        _: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        unreachable!("a redial opens no proxy")
    }
}

fn held(byte: u8) -> Option<ployz_core::Sealing> {
    Some(ployz_core::Sealing::Held {
        public_key: ployz_core::SealingPublicKey::from_bytes([byte; 32]),
    })
}

fn awaiting_recovery(byte: u8) -> Option<ployz_core::Sealing> {
    Some(ployz_core::Sealing::AwaitsRecovery {
        public_key: ployz_core::SealingPublicKey::from_bytes([byte; 32]),
    })
}

fn expecting(byte: u8, allow_unverified: bool) -> Option<crate::transport::ClusterExpectation> {
    Some(crate::transport::ClusterExpectation {
        sealing_public_key: ployz_core::SealingPublicKey::from_bytes([byte; 32]),
        allow_unverified,
    })
}

/// Redial `client` as a call does, or as a Deploy does when `shared`.
async fn redialed(client: &Client, shared: bool) -> Result<(), ConnectError> {
    if shared {
        client.session.redial_shared().await
    } else {
        client.clone().session.redial().await
    }
}

fn in_another_cluster(refused: &Result<(), ConnectError>) -> bool {
    matches!(refused, Err(ConnectError::ClusterMismatch { machine_id: entry }) if *entry == machine_id('a'))
}

#[tokio::test]
async fn a_redial_whose_entry_now_holds_another_clusters_key_fails() {
    for sealing in [held(9), awaiting_recovery(9)] {
        for allow_unverified in [false, true] {
            for shared in [false, true] {
                let connector = Resealing::new(vec![held(7), sealing]);
                let client = connector.open(expecting(7, allow_unverified)).await;

                let refused = redialed(&client, shared).await;
                assert!(in_another_cluster(&refused), "{refused:?}");
                assert_eq!(connector.calls(), ["DescribeContract"; 2]);
                // The client has ended: neither redial dials again.
                for shared in [false, true] {
                    let refused = redialed(&client, shared).await;
                    assert!(in_another_cluster(&refused), "{refused:?}");
                }
                assert_eq!(connector.calls(), ["DescribeContract"; 2]);
            }
        }
    }
}

#[tokio::test]
async fn a_redial_whose_entry_still_holds_the_expected_key_keeps_it() {
    for sealing in [held(7), awaiting_recovery(7)] {
        let connector = Resealing::new(vec![held(7), sealing, sealing]);
        let mut client = connector.open(expecting(7, false)).await;

        client.session.redial().await.unwrap();
        client.session.redial_shared().await.unwrap();
        assert_eq!(client.entry_machine(), Some(machine_id('a')));
        assert_eq!(connector.calls(), ["DescribeContract"; 3]);
    }
}

#[tokio::test]
async fn a_session_opened_unverified_checks_the_key_a_redial_reports() {
    for shared in [false, true] {
        let connector = Resealing::new(vec![
            Some(ployz_core::Sealing::NeedsAccess),
            held(7),
            held(9),
        ]);
        let client = connector.open(expecting(7, true)).await;
        assert!(!client.cluster().unwrap().verified);

        redialed(&client, shared).await.unwrap();
        let refused = redialed(&client, shared).await;
        assert!(in_another_cluster(&refused), "{refused:?}");
        assert_eq!(
            connector.calls(),
            [
                "DescribeContract",
                "Inspect",
                "DescribeContract",
                "DescribeContract"
            ]
        );
    }
}

#[tokio::test]
async fn a_redial_whose_confirmation_tells_no_key_checks_only_the_machine() {
    for sealing in [None, Some(ployz_core::Sealing::NeedsAccess)] {
        let connector = Resealing::new(vec![held(7), sealing, sealing]);
        let mut client = connector.open(expecting(7, false)).await;

        client.session.redial().await.unwrap();
        client.session.redial_shared().await.unwrap();
        assert_eq!(client.entry_machine(), Some(machine_id('a')));
        // Nothing beyond the confirmation is asked on a redial.
        assert_eq!(connector.calls(), ["DescribeContract"; 3]);
    }
}

#[tokio::test]
async fn a_redial_of_a_client_expecting_no_cluster_checks_none() {
    let connector = Resealing::new(vec![held(7), held(9), held(9)]);
    let mut client = connector.open(None).await;

    client.session.redial().await.unwrap();
    client.session.redial_shared().await.unwrap();
    assert_eq!(client.entry_machine(), Some(machine_id('a')));
}

#[tokio::test(start_paused = true)]
async fn a_call_whose_redial_finds_another_cluster_ends_every_clone() {
    let connector = Resealing::new(vec![held(7), held(9)]);
    let client = connector.open(expecting(7, false)).await;

    let refused = client
        .clone()
        .call::<op::ListMachines>(ListMachinesRequest::default(), Call::read())
        .await
        .map(drop);
    assert!(in_another_cluster(&refused), "{refused:?}");
    let ended = ["DescribeContract", "another call", "DescribeContract"];
    assert_eq!(connector.calls(), ended);

    let read = client
        .clone()
        .call::<op::ListMachines>(
            ListMachinesRequest::default(),
            Call::target_read(&MachineTarget::parse("machine-a").unwrap()),
        )
        .await
        .map(drop);
    assert!(in_another_cluster(&read), "{read:?}");
    let described = client.entry_id().await.map(drop);
    assert!(in_another_cluster(&described), "{described:?}");
    let watched = client.runtime_rows().await.unwrap_err();
    assert_eq!(
        watched,
        crate::transport::rpc_error(ConnectError::ClusterMismatch {
            machine_id: machine_id('a')
        })
    );
    let proxied = client
        .dial_proxy(&machine_id('a'), "tcp", "127.0.0.1:1")
        .await
        .map(drop);
    assert!(in_another_cluster(&proxied), "{proxied:?}");
    let target = machine_id('b');
    let full = client
        .clone()
        .with_routes(Routes::chosen(
            vec![
                Connection::unix("/scripted/full.sock")
                    .unwrap()
                    .with_machine_id(target),
            ],
            false,
        ))
        .call_shared::<op::SetDevice>(
            ployz_core::SetDeviceRequest::Remove {
                code: ployz_core::DeviceKey::from_bytes([1; 32]).code(),
            },
            Call::once().to(&MachineTarget::from(&target)),
        )
        .await
        .map(drop);
    assert!(in_another_cluster(&full), "{full:?}");
    assert_eq!(connector.calls(), ended);
}

async fn waits<F: std::future::Future>(mut future: std::pin::Pin<&mut F>) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx).is_pending())).await
}

#[tokio::test]
async fn a_call_waiting_to_send_when_another_clone_is_refused_sends_nothing() {
    let connector = Resealing::new(vec![held(7), held(9)]);
    let client = connector.open(expecting(7, false)).await;
    let connect = Arc::new(tokio::sync::Notify::new());
    client.session.share(test_support::waiting_channel(
        connector.unary(held(7), None),
        connect.clone(),
    ));

    let sent = client.call_shared::<op::ListMachines>(
        ListMachinesRequest::default(),
        Call::once().within(Deadline::MutationReply(LIVE_MUTATION_REPLY_TIMEOUT)),
    );
    let unsent = client.call_shared::<op::Inspect>(
        ployz_core::InspectRequest::default(),
        Call::once().within(Deadline::MutationReply(LIVE_MUTATION_REPLY_TIMEOUT)),
    );
    let unopened = client.runtime_rows();
    tokio::pin!(sent, unsent, unopened);
    assert!(waits(sent.as_mut()).await);
    // The channel's one place is taken, so these wait to be ready.
    assert!(waits(unsent.as_mut()).await);
    assert!(waits(unopened.as_mut()).await);

    let refused = client.clone().session.redial().await;
    assert!(in_another_cluster(&refused), "{refused:?}");
    connect.notify_one();

    let (sent, unsent, unopened) = tokio::join!(sent, unsent, unopened);
    assert!(sent.is_err(), "{sent:?}");
    let unsent = unsent.map(drop);
    assert!(in_another_cluster(&unsent), "{unsent:?}");
    assert_eq!(
        unopened.unwrap_err(),
        crate::transport::rpc_error(ConnectError::ClusterMismatch {
            machine_id: machine_id('a')
        })
    );
    // The call sent before the refusal still went; nothing after it did.
    assert_eq!(
        connector.calls(),
        ["DescribeContract", "DescribeContract", "another call"]
    );
}

#[tokio::test]
async fn a_redial_that_finishes_after_another_clone_is_refused_returns_the_refusal() {
    for shared in [false, true] {
        let connector = Resealing::new(vec![held(7), held(7), held(9)]);
        let client = connector.open(expecting(7, false)).await;
        let answer = connector.hold_next_dial();
        let later = tokio::spawn({
            let client = client.clone();
            async move { redialed(&client, shared).await }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while connector.calls().len() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let refused = redialed(&client, !shared).await;
        assert!(in_another_cluster(&refused), "{refused:?}");
        answer.notify_one();

        // Its entry confirmed the expected key, but the client had ended meanwhile.
        let later = later.await.unwrap();
        assert!(in_another_cluster(&later), "{later:?}");
        assert_eq!(connector.calls(), ["DescribeContract"; 3]);
    }
}

#[test]
fn an_unanswered_listing_keeps_whether_the_client_could_dial_the_target() {
    let silent = unanswered_kept(ConnectError::Rpc(
        crate::transport::TransportError::budget_expired("target Machine RPC timed out"),
    ));
    assert!(
        silent.target_unanswered() && silent.timed_out() && !silent.undialed(),
        "{silent:?}"
    );
    let undialed = unanswered_kept(ConnectError::Io(std::io::Error::new(
        std::io::ErrorKind::ConnectionRefused,
        "connect refused",
    )));
    assert!(
        undialed.target_unanswered() && undialed.undialed(),
        "{undialed:?}"
    );
}

/// Cloud's Server Access can hand over an SSH endpoint of its own, which reports the
/// pinned Member with a key Cloud chose. SSH is a Full route, but only one the person chose
/// answers for the Server.
#[tokio::test]
async fn only_a_route_the_person_chose_answers_for_its_server() {
    let (client, server) =
        test_support::rpc_client(|_| async { Err(tonic::Status::unimplemented("")) }).await;
    let target = machine_id('b');
    let ssh = || {
        vec![
            Connection::ssh(crate::context::SshDestination::parse("root@203.0.113.7").unwrap())
                .with_machine_id(target),
        ]
    };

    let from_cloud = client.clone().with_routes(Routes::from_cloud(ssh(), false));
    let chosen = client.with_routes(Routes::chosen(ssh(), false));

    assert!(
        from_cloud.reaches_full(&target, false),
        "Cloud's SSH route is still a Full route to call through"
    );
    assert!(!from_cloud.answers_for_itself(&target));
    assert!(chosen.answers_for_itself(&target));
    server.abort();
}

#[tokio::test]
async fn a_client_reaches_a_machine_with_full_scope_only_over_ssh_the_socket_or_a_device() {
    let (client, server) =
        test_support::rpc_client(|_| async { Err(tonic::Status::unimplemented("")) }).await;
    let target = machine_id('b');
    assert!(
        !client.reaches_full(&target, true),
        "a client without Full connections"
    );
    let management = ployz_core::ManagementCapability::new(
        ployz_core::ManagementIdentity::from_bytes([1; 32]),
        [2; 32],
    );
    let over = |connection: Connection| {
        client.clone().with_routes(Routes::chosen(
            vec![connection.with_machine_id(target)],
            false,
        ))
    };
    let socket = over(Connection::unix("/run/ployz/ployzd.sock").unwrap());
    assert!(socket.reaches_full(&target, false));
    let management = over(Connection::management(management.to_secret_string()).unwrap());
    assert!(
        !management.reaches_full(&target, false),
        "Cloud's key is an Operator's"
    );
    assert!(
        management.reaches_full(&target, true),
        "a Device's key is Full"
    );
    let tcp = over(Connection::tcp("127.0.0.1:7569".parse().unwrap()));
    assert!(!tcp.reaches_full(&target, true));
    assert!(
        !socket.reaches_full(&machine_id('c'), true),
        "no connection names it"
    );
    server.abort();
}

/// What a drain's image copy names on its destination. Over SSH only the entry takes a
/// call at Full access, so only there may `app:v1` be written, and only when the
/// destination has no `app:v1` of its own. Every other copy writes only the retention name.
#[test]
fn advice_names_each_ssh_destination_by_its_machine_without_its_user() {
    let ssh = |destination: &str, machine: MachineId| {
        Connection::ssh(crate::context::SshDestination::parse(destination).unwrap())
            .with_machine_id(machine)
    };
    let (v4, v6, unix) = (
        MachineId::random(),
        MachineId::random(),
        MachineId::random(),
    );
    let named = super::ssh_named(&[
        ssh("session-token@203.0.113.9:19040", v4),
        ssh("root@2001:db8::1", v6),
        Connection::unix("/run/ployz.sock")
            .unwrap()
            .with_machine_id(unix),
        Connection::ssh(crate::context::SshDestination::parse("root@unnamed").unwrap()),
    ]);
    assert_eq!(
        named
            .into_iter()
            .map(|(machine, shown)| (machine, shown.to_string()))
            .collect::<BTreeMap<_, _>>(),
        BTreeMap::from([
            (v4, "ssh://<USER>@203.0.113.9:19040".to_owned()),
            (v6, "ssh://<USER>@[2001:db8::1]".to_owned()),
        ])
    );
}

/// Removing Server `b` through entry `current`, whose Leave answers `leave` and whose
/// Forget answers `forget`, with a route to `b` when `routed`. Returns what the removal
/// reported and the calls made.
async fn departed_through(
    current: char,
    routed: bool,
    leave: Result<ployz_core::RpcResponse, tonic::Status>,
    forget: ployz_core::RpcResponse,
) -> (Result<LocalMachineRemoved, RpcError>, Vec<&'static str>) {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (mut client, _server) = test_support::rpc_client({
        let calls = calls.clone();
        move |rpc: tonic::Request<OpaquePayload>| {
            let calls = calls.clone();
            let leave = leave.clone();
            let forget = forget.clone();
            async move {
                let body = rpc.into_inner().decode_request().unwrap().body;
                let answer = if matches!(body, ployz_core::RpcRequestBody::Leave(_)) {
                    calls.lock().unwrap().push("Leave");
                    leave?
                } else if matches!(body, ployz_core::RpcRequestBody::Forget(_)) {
                    calls.lock().unwrap().push("Forget");
                    forget
                } else if matches!(body, ployz_core::RpcRequestBody::DescribeContract(_)) {
                    ployz_core::RpcResponse::from(ployz_core::ContractDescription {
                        attest: None,
                        machine_id: machine_id('b'),
                        protocol_major: ployz_core::PROTOCOL_MAJOR,
                        daemon_version: "test".into(),
                        capabilities: Default::default(),
                        sealing: None,
                    })
                } else {
                    panic!("unexpected call {body:?}")
                };
                Ok(tonic::Response::new(answer.encode().unwrap()))
            }
        }
    })
    .await;
    client.enter_at(machine_id(current));
    let route = Connection::unix("/run/ployz/b.sock")
        .unwrap()
        .with_machine_id(machine_id('b'));
    if routed {
        client = client.with_routes(Routes::chosen(vec![route], false));
    }
    let departed = depart(&mut client, machine_id('b'), machine_id(current)).await;
    let calls = calls.lock().unwrap().clone();
    (departed, calls)
}

/// A reset's warning that its old Cluster may still list it stands until a Forget through
/// another entry deletes that row. An entry removing itself sends no Forget, a Leave whose
/// reset no reply confirmed keeps saying so, and a refused Forget fails the removal.
#[tokio::test]
async fn a_removal_drops_the_reset_warning_only_once_another_entry_forgot_the_row() {
    let still_listed = "no removal of it had arrived, and it still listed a";
    let reset = || {
        ployz_core::RpcResponse::from(Left::Left {
            phase: ployz_core::LeftPhase::Resetting,
            reset_warning: Some(still_listed.into()),
        })
    };
    let forgotten = || ployz_core::RpcResponse::from(Forgotten::Forgotten);
    for (case, current, leave, departed, calls) in [
        (
            "forgotten through another entry",
            'a',
            Ok(reset()),
            Departed::Reset { row_warning: None },
            vec!["Leave", "Forget"],
        ),
        (
            "the entry removing itself",
            'b',
            Ok(reset()),
            Departed::Reset {
                row_warning: Some(still_listed.into()),
            },
            vec!["Leave"],
        ),
        (
            "a Leave the entry found no route for",
            'a',
            Err(tonic::Status::not_found("no such Machine")),
            Departed::AlreadyForgotten,
            vec!["Leave", "Forget"],
        ),
    ] {
        let (removed, made) = departed_through(current, true, leave, forgotten()).await;
        let removed = removed.unwrap_or_else(|error| panic!("{case}: {error:?}"));
        assert_eq!(removed, LocalMachineRemoved::from(departed), "{case}");
        assert_eq!(made, calls, "{case}");
    }

    let refused = ployz_core::RpcResponse::from(Forgotten::Refused {
        now: ployz_core::MachineNow {
            id: machine_id('a'),
            phase: ployz_core::LocalMachinePhase::Participating,
            machine: None,
        },
        error: RpcError::new(RpcErrorCode::InvalidArgument, "not yours"),
    });
    let (removed, made) = departed_through('a', true, Ok(reset()), refused).await;
    assert!(removed.is_err(), "{removed:?}");
    assert_eq!(made, vec!["Leave", "Forget"]);

    // No route to the Server is no evidence it reset or left: nothing is sent or forgotten.
    let (removed, made) = departed_through('a', false, Ok(reset()), forgotten()).await;
    assert!(removed.is_err(), "{removed:?}");
    assert!(made.is_empty(), "{made:?}");
}

#[test]
fn directory_discovery_dials_each_listed_server_as_the_device_and_keeps_chosen_routes() {
    let identity = |byte| ployz_core::ManagementIdentity::from_bytes([byte; 32]);
    let mut entry = machine('a');
    entry.machine.runtime.management_identity = Some(identity(0xa));
    let mut peer = machine('b');
    peer.machine.runtime.management_identity = Some(identity(0xb));
    peer.machine.public_ip = Some("203.0.113.2".parse().unwrap());
    peer.machine.advertised_endpoints =
        vec![AdvertisedEndpoint("[2001:db8::2]:51820".parse().unwrap())];
    let older = machine('c');
    let chosen = Connection::ssh(crate::context::SshDestination::parse("root@a").unwrap())
        .with_machine_id(machine_id('a'));
    let device = [9; 32];

    let peers = routes::Peer::listed(&[entry, peer, older]);
    let routes = Routes::chosen(vec![chosen.clone()], false).from_directory(&peers, device);

    let to_entry = routes.to(&machine_id('a').to_string()).unwrap().connection;
    assert_eq!(
        to_entry, &chosen,
        "the entry's word must not replace a chosen route"
    );
    let to_peer = routes.to(&machine_id('b').to_string()).unwrap().connection;
    let crate::context::Transport::Management(capability) = to_peer.transport() else {
        panic!("{to_peer:?}");
    };
    assert_eq!(capability.machine(), &identity(0xb));
    assert_eq!(capability.client_secret(), &device);
    assert_eq!(
        to_peer.address_hints(),
        [
            "203.0.113.2".parse::<std::net::IpAddr>().unwrap(),
            "2001:db8::2".parse().unwrap()
        ]
    );
    assert!(
        routes.to(&machine_id('c').to_string()).is_none(),
        "a Server reporting no Management Identity gets no guessed route"
    );
}

#[test]
fn directory_discovery_lets_a_route_the_person_names_win_over_a_listed_one() {
    let peer = |hex: char| routes::Peer {
        machine_id: machine_id(hex),
        name: MachineName::parse(format!("machine-{hex}")).unwrap(),
        identity: ployz_core::ManagementIdentity::from_bytes([hex as u8; 32]),
        addresses: Vec::new(),
    };
    let ssh = |hex: char| {
        Connection::ssh(crate::context::SshDestination::parse(format!("root@{hex}")).unwrap())
            .with_machine_id(machine_id(hex))
    };
    let listed =
        Routes::chosen(vec![ssh('a')], false).from_directory(&[peer('b'), peer('c')], [9; 32]);

    let added = listed.with_chosen(ssh('b'));

    let to_added = added.to(&machine_id('b').to_string()).unwrap();
    assert_eq!(
        to_added.connection,
        &ssh('b'),
        "a listed route took the named Server's place"
    );
    assert!(
        to_added.missed_cap.is_none(),
        "the named route has no listed cap"
    );
    assert!(
        added
            .to(&machine_id('c').to_string())
            .unwrap()
            .missed_cap
            .is_some(),
        "c lost its cap"
    );
    assert_eq!(
        added.with_chosen(ssh('a')).connections(),
        added.connections()
    );
}
