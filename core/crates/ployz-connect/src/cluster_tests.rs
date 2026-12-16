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
    let lost = ployz_core::target_unanswered_status(&std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "deadline has elapsed",
    ));

    let error = answered_by(&machine, ConnectError::from(lost));

    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(
        error.message,
        format!("Machine {machine} did not answer: deadline has elapsed")
    );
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

fn machine(hex: char) -> MachineObservation {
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
                Call::target_read(&MachineTarget::parse("machine-a").unwrap()),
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
            expect.as_ref(),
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
                        store_version: Default::default(),
                        rtts: Vec::new(),
                        passkeys: Vec::new(),
                        management_clients: Vec::new(),
                        telemetry: None,
                        storage: None,
                        upgrade: None,
                        token: None,
                        sealing,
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
    let proxied = client.dial_proxy("tcp", "127.0.0.1:1").await.map(drop);
    assert!(in_another_cluster(&proxied), "{proxied:?}");
    let target = machine_id('b');
    let full = client
        .clone()
        .with_full_routes(FullRoutes::chosen(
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

#[tokio::test(start_paused = true)]
async fn a_forget_whose_entry_reconnect_fails_says_to_run_it_again() {
    let (mut client, server) =
        test_support::rpc_client(|rpc: tonic::Request<OpaquePayload>| async move {
            let body = rpc.into_inner().decode_request().unwrap().body;
            if matches!(body, ployz_core::RpcRequestBody::DescribeContract(_)) {
                tokio::time::sleep(std::time::Duration::from_millis(4900)).await;
            }
            Err(tonic::Status::unavailable("restarting"))
        })
        .await;
    client.enter_at(machine_id('a'));

    let error = client.reply(&machine('b')).await.unwrap_err();

    assert_eq!(
        error.message,
        "Couldn't check whether Server machine-b answers. No changes made. Run the command \
         again, one Server at a time if you're removing several."
    );
    assert_eq!(error.cause, ["entry Machine reconnect timed out"]);
    server.abort();
}

/// A forget racing Cloud's finished removal, #3612: the entry no longer lists the Server
/// by the time it is read, so it is gone rather than unchecked.
#[tokio::test]
async fn a_server_the_entry_no_longer_lists_reads_gone() {
    let (client, server) =
        test_support::rpc_client(|rpc: tonic::Request<OpaquePayload>| async move {
            let body = rpc.into_inner().decode_request().unwrap().body;
            assert!(
                matches!(body, ployz_core::RpcRequestBody::InspectStorage(_)),
                "{body:?}"
            );
            let id = machine_id('b').to_string();
            Err(ployz_core::hinted_status(
                tonic::Code::NotFound,
                &std::io::Error::other(format!("No Server named {id:?}")),
                json!({
                    "inspect": ["ployz server ls"],
                    "reason": ployz_core::NO_SUCH_SERVER_REASON,
                    "targets": [id],
                }),
            ))
        })
        .await;

    let held = client.reply(&machine('b')).await;

    assert!(matches!(held, Ok(Reply::Gone(_))), "{held:?}");
    server.abort();
}

/// Parallel forgets through one busy entry, #2934: the entry's router says the Server didn't
/// answer, so the entry itself answered, and reconnecting to it would outlast the read.
#[tokio::test(start_paused = true)]
async fn a_server_the_entry_reports_silent_reads_dead_without_reconnecting_to_the_entry() {
    let reconnects = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counted = std::sync::Arc::clone(&reconnects);
    let (mut client, server) =
        test_support::rpc_client(move |rpc: tonic::Request<OpaquePayload>| {
            let counted = std::sync::Arc::clone(&counted);
            async move {
                let body = rpc.into_inner().decode_request().unwrap().body;
                if matches!(body, ployz_core::RpcRequestBody::DescribeContract(_)) {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    tokio::time::sleep(std::time::Duration::from_millis(4900)).await;
                    return Err(tonic::Status::unavailable("busy"));
                }
                Err(ployz_core::target_unanswered_status(&std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "deadline has elapsed",
                )))
            }
        })
        .await;
    client.enter_at(machine_id('a'));

    let held = client.reply(&machine('b')).await;

    assert!(matches!(held, Ok(Reply::Dead)), "{held:?}");
    assert_eq!(reconnects.load(std::sync::atomic::Ordering::SeqCst), 0);
    server.abort();
}

#[test]
fn an_unanswered_listing_keeps_whether_the_router_could_dial_the_target() {
    let timed_out = std::io::Error::new(std::io::ErrorKind::TimedOut, "deadline has elapsed");
    let silent = unanswered_kept(ConnectError::from(ployz_core::target_unanswered_status(
        &timed_out,
    )));
    assert!(
        silent.target_unanswered() && !silent.undialed(),
        "{silent:?}"
    );
    let refused = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "connect refused");
    let undialed = unanswered_kept(ConnectError::from(ployz_core::target_unreached_status(
        &refused,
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

    let from_cloud = client
        .clone()
        .with_full_routes(FullRoutes::from_cloud(ssh(), false));
    let chosen = client.with_full_routes(FullRoutes::chosen(ssh(), false));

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
        client.clone().with_full_routes(FullRoutes::chosen(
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
