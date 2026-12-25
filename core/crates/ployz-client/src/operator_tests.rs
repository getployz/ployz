use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
    },
    task::{Context, Poll},
    time::Duration,
};

use futures_util::stream;
use ployz_core::{
    ContainerId, ContainerKind, ContainerObservation, ContainerObservationParts, ContainerRef,
    ContainerRuntimeObservation, ContainerSelector, FanoutSelector, HealthObservation,
    HookContainer, LogBody, LogMetadata, LogOrigin, MachineId, MachineName, MembershipObservation,
    Namespace, ResolvedServiceSpec, RestartPolicy, ServiceContainer, ServiceId, ServiceName,
    ServiceSelector,
};

use super::*;

pub(super) const MACHINE_ONE: u8 = 1;

/// A Cluster entered at machine-1, which holds `containers`, with a route to machine-2,
/// which holds none and answers only when `second_answers`. Each is its own daemon on its
/// own connection; aborting the returned task drops machine-1's.
async fn exec_cluster(
    containers: Vec<ContainerObservation>,
    second_answers: bool,
) -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    use crate::connect::test_support;
    use ployz_core::{ContainerList, MachineList, RpcRequestBody, RpcResponse};
    let first = machine_observation(MACHINE_ONE, "machine-1");
    let (first_id, second_id) = (
        first.machine.id,
        machine_observation(2, "machine-2").machine.id,
    );
    let machines = vec![first, machine_observation(2, "machine-2")];
    let lookup = move |containers: Vec<ContainerObservation>| {
        let machines = machines.clone();
        move |rpc: tonic::Request<OpaquePayload>| {
            let (machines, containers) = (machines.clone(), containers.clone());
            async move {
                #[expect(
                    clippy::wildcard_enum_match_arm,
                    reason = "fixture answers only the exec lookup"
                )]
                let response = match rpc.into_inner().decode_request().unwrap().body {
                    RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                        enrollment: None,
                        machines,
                    }),
                    RpcRequestBody::ListContainers(_) => {
                        RpcResponse::from(ContainerList { containers })
                    }
                    other => panic!("unexpected exec lookup RPC: {other:?}"),
                };
                Ok(tonic::Response::new(response.encode().unwrap()))
            }
        }
    };
    let second_lookup = lookup(Vec::new());
    let second = test_support::machine_channel(second_id, move |rpc| {
        let second_lookup = second_lookup.clone();
        async move {
            if !second_answers {
                std::future::pending::<()>().await;
            }
            second_lookup(rpc).await
        }
    })
    .await;
    let (client, server) = test_support::rpc_routes(
        lookup(containers),
        &[ployz_core::op::Exec::PATH],
        |_| async {
            let started = ployz_core::ExecResponseFrame::ExecId("exec-1".into()).encode();
            Ok(tonic::Response::new(
                stream::once(async { Ok(started.unwrap()) }).chain(stream::pending()),
            ))
        },
    )
    .await;
    let mut client = client.with_routes(crate::cluster::Routes::chosen(
        vec![
            crate::context::Connection::tcp(std::net::SocketAddr::from(([127, 0, 0, 1], 2)))
                .with_machine_id(second_id),
        ],
        false,
    ));
    client.enter_at(first_id);
    client.use_connector(test_support::connector(second));
    (client, server)
}

pub(super) fn api_on_machine_one(runtime: ContainerRuntimeObservation) -> ContainerObservation {
    let mut parts = ContainerObservationParts::from(container_on(
        &"a".repeat(64),
        "api",
        ServiceId::parse("1".repeat(32)).unwrap(),
        ContainerKind::ServiceContainer,
        machine_observation(MACHINE_ONE, "machine-1").machine.id,
        "api",
    ));
    parts.runtime = runtime;
    ContainerObservation::try_from(parts).unwrap()
}

pub(super) fn running() -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Running {
        health: HealthObservation::Healthy,
    }
}

/// Opens exec on `service`, returning the outcome and how long discovery waited.
async fn timed_exec(
    client: &mut Client,
    service: &str,
    container: Option<&str>,
) -> (Result<ExecSession, OperatorError>, Duration) {
    let started = tokio::time::Instant::now();
    let session = open_exec(
        client,
        &ServiceSelector::parse(service).unwrap(),
        container.map(container_selector).as_ref(),
        exec_options(Vec::new(), ExecMode::Attached { tty: false }),
    )
    .await;
    (session, started.elapsed())
}

#[tokio::test(start_paused = true)]
async fn exec_on_a_server_that_answers_does_not_wait_on_a_silent_one() {
    let (mut client, server) = exec_cluster(vec![api_on_machine_one(running())], false).await;
    let (session, waited) = timed_exec(&mut client, "app/api", None).await;
    server.abort();

    let session = session.expect("exec opens on the Server that answered");
    assert_eq!(
        session.target.machine_id,
        machine_observation(MACHINE_ONE, "machine-1").machine.id
    );
    assert!(
        waited < crate::connect::TARGET_RPC_TIMEOUT,
        "waited {waited:?} on the silent Server"
    );
}

#[tokio::test(start_paused = true)]
async fn exec_by_bare_name_or_container_waits_for_a_silent_server() {
    for (service, container) in [("api", None), ("app/api", Some("api"))] {
        let (mut client, server) = exec_cluster(vec![api_on_machine_one(running())], false).await;
        let (session, waited) = timed_exec(&mut client, service, container).await;
        server.abort();

        let session = session.expect("exec opens once the silent Server is given up");
        assert_eq!(
            session.target.machine_id,
            machine_observation(MACHINE_ONE, "machine-1").machine.id
        );
        assert!(
            waited >= crate::connect::TARGET_RPC_TIMEOUT,
            "{service} {container:?} opened after {waited:?}, before the silent Server could answer"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn exec_without_a_running_container_names_the_servers_that_did_not_answer() {
    for containers in [
        vec![api_on_machine_one(ContainerRuntimeObservation::Exited {
            code: 1,
        })],
        Vec::new(),
    ] {
        let found = !containers.is_empty();
        let (mut client, server) = exec_cluster(containers, false).await;
        let (session, _) = timed_exec(&mut client, "app/api", None).await;
        server.abort();

        let Err(error) = session else {
            panic!("exec opened with no running container (found: {found})");
        };
        assert_eq!(
            error.to_string(),
            "No running container of \"api\" on the Servers that answered; machine-2 did not answer.",
            "found: {found}"
        );
        let OperatorError::NotRunningOnAnswered { gaps, .. } = &error else {
            panic!("{error:?}");
        };
        assert_eq!(
            gaps.failures
                .iter()
                .map(|failure| failure.machine_id)
                .collect::<Vec<_>>(),
            [machine_observation(2, "machine-2").machine.id],
            "found: {found}"
        );
        let failure = crate::failure::Failure::from(error);
        let report = failure.report();
        assert_eq!(report.code, ployz_core::RpcErrorCode::Unavailable);
        assert_eq!(
            report.details.pointer("/failures/0/machine_id"),
            Some(&serde_json::json!(
                machine_observation(2, "machine-2").machine.id
            )),
            "found: {found}"
        );
        assert_eq!(
            report.details.get("omitted"),
            Some(&serde_json::json!([])),
            "found: {found}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn exec_that_loses_its_server_partway_names_it() {
    let (mut client, server) = exec_cluster(vec![api_on_machine_one(running())], true).await;
    let (session, _) = timed_exec(&mut client, "app/api", None).await;
    let mut session = session.expect("exec opens");
    session
        .output
        .next()
        .await
        .unwrap()
        .expect("the exec started");
    server.abort();

    let lost = crate::failure::Failure::from(
        tokio::time::timeout(Duration::from_secs(60), session.output.next())
            .await
            .expect("the dropped connection ends the stream")
            .expect("the dropped connection is reported")
            .unwrap_err(),
    );
    assert_eq!(
        lost.to_string(),
        "Lost the connection to machine-1; exec ended, but the command may still be running there."
    );
    assert_eq!(lost.printed_exit(), None, "a failure, exit 1");
    assert_eq!(lost.report().code, ployz_core::RpcErrorCode::Unavailable);
}

type Read = tokio::sync::mpsc::UnboundedReceiver<Option<OpaquePayload>>;
type Output = tokio::sync::mpsc::UnboundedSender<Result<OpaquePayload, tonic::Status>>;

/// A client of Machine `a` expecting the Cluster of key 7, whose daemon now confirms key 9,
/// so its first redial is refused. Its build or exec stream logs each input frame it reads,
/// and None once the input ends, and sends what the returned `Output` gives.
async fn refused_on_redial() -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
    Read,
    Output,
) {
    use ployz_core::{RpcRequestBody, RpcResponse};
    let (logged, read) = tokio::sync::mpsc::unbounded_channel();
    let (output, frames) = tokio::sync::mpsc::unbounded_channel();
    let frames = Arc::new(std::sync::Mutex::new(Some(frames)));
    let (mut client, server) = crate::connect::test_support::rpc_routes(
        |rpc: tonic::Request<OpaquePayload>| async move {
            let RpcRequestBody::DescribeContract(_) =
                rpc.into_inner().decode_request().unwrap().body
            else {
                panic!("only a redial's confirmation is asked")
            };
            let confirmed = RpcResponse::from(ployz_core::ContractDescription {
                attest: None,
                machine_id: machine_id('a'),
                protocol_major: ployz_core::PROTOCOL_MAJOR,
                daemon_version: "test".into(),
                capabilities: Default::default(),
                sealing: Some(ployz_core::Sealing::Held {
                    public_key: ployz_core::SealingPublicKey::from_bytes([9; 32]),
                }),
            });
            Ok(tonic::Response::new(confirmed.encode().unwrap()))
        },
        &[ployz_core::op::Build::PATH, ployz_core::op::Exec::PATH],
        move |rpc: tonic::Request<tonic::Streaming<OpaquePayload>>| {
            let logged = logged.clone();
            let frames = frames.lock().unwrap().take().expect("one stream");
            async move {
                let mut input = rpc.into_inner();
                tokio::spawn(async move {
                    while let Ok(Some(frame)) = input.message().await {
                        logged.send(Some(frame)).unwrap();
                    }
                    logged.send(None).unwrap();
                });
                Ok(tonic::Response::new(
                    tokio_stream::wrappers::UnboundedReceiverStream::new(frames),
                ))
            }
        },
    )
    .await;
    client.enter_at(machine_id('a'));
    client.expect_cluster(crate::connect::ExpectedCluster {
        demand: crate::connect::ClusterDemand::Reports(crate::connect::ClusterExpectation {
            sealing_public_key: ployz_core::SealingPublicKey::from_bytes([7; 32]),
            allow_unverified: false,
        }),
        check: crate::connect::ClusterCheck::default(),
    });
    (client, server, read, output)
}

fn frame(n: u8) -> OpaquePayload {
    OpaquePayload::from_json(&serde_json::json!({ "frame": n })).unwrap()
}

fn in_another_cluster(error: &ConnectError) -> bool {
    matches!(error, ConnectError::ClusterMismatch { machine_id: entry } if *entry == machine_id('a'))
}

#[tokio::test]
async fn a_build_or_exec_whose_client_is_refused_sends_no_more_input() {
    for build in [false, true] {
        let (client, _server, mut read, _output) = refused_on_redial().await;
        let (input, receiver) = mpsc::channel(4);
        let target = MachineTarget::from(&machine_id('a'));
        let receiver = tokio_stream::wrappers::ReceiverStream::new(receiver);
        let _frames = if build {
            client
                .open_stream::<op::Build>(Some(&target), receiver)
                .await
        } else {
            client
                .open_stream::<op::Exec>(Some(&target), receiver)
                .await
        }
        .unwrap();
        input.send(frame(1)).await.unwrap();
        assert_eq!(read.recv().await, Some(Some(frame(1))));

        let refused = client.redial_shared().await.unwrap_err();
        assert!(in_another_cluster(&refused), "{refused:?}");
        input.send(frame(2)).await.unwrap();

        // The input ends at the first frame after the refusal, which is never sent.
        assert_eq!(read.recv().await, Some(None), "build: {build}");
    }
}

#[tokio::test]
async fn exec_output_whose_client_is_refused_reads_no_more_frames() {
    let (client, _server, _read, output) = refused_on_redial().await;
    let (_input, receiver) = mpsc::channel(4);
    let frames = client
        .open_stream::<op::Exec>(
            Some(&MachineTarget::from(&machine_id('a'))),
            tokio_stream::wrappers::ReceiverStream::new(receiver),
        )
        .await
        .unwrap();
    let mut exec = ExecOutput {
        frames,
        server: "machine-a".into(),
        refused: client.refusal(),
    };
    output.send(Ok(frame(1))).unwrap();
    assert_eq!(exec.next().await.unwrap().unwrap(), frame(1));

    let read = {
        let reading = exec.next();
        tokio::pin!(reading);
        let waits =
            std::future::poll_fn(|cx| Poll::Ready(reading.as_mut().poll(cx).is_pending())).await;
        assert!(waits);
        let refused = client.redial_shared().await.unwrap_err();
        assert!(in_another_cluster(&refused), "{refused:?}");

        // A frame that comes after the refusal isn't yielded.
        output.send(Ok(frame(2))).unwrap();
        reading.await.unwrap().unwrap_err()
    };
    assert!(
        matches!(&read, OperatorError::Connect(error) if in_another_cluster(error)),
        "{read:?}"
    );
    // A later read ends at once, without waiting for a frame.
    let read = futures_util::FutureExt::now_or_never(exec.next())
        .expect("ends at once")
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(&read, OperatorError::Connect(error) if in_another_cluster(error)),
        "{read:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn exec_with_a_container_selector_keeps_its_own_error_beside_a_silent_server() {
    let (mut client, server) = exec_cluster(vec![api_on_machine_one(running())], false).await;
    let (session, _) = timed_exec(&mut client, "app/api", Some("missing")).await;
    server.abort();

    assert!(
        matches!(
            session,
            Err(OperatorError::Container(
                ployz_core::ContainerSelectorError::NotFound { .. }
            ))
        ),
        "{:?}",
        session.err()
    );
}

#[tokio::test(start_paused = true)]
async fn exec_with_every_server_answering_keeps_the_no_running_service_error() {
    let (mut client, server) = exec_cluster(Vec::new(), true).await;
    let (session, _) = timed_exec(&mut client, "app/api", None).await;
    server.abort();

    let Err(error) = session else {
        panic!("exec opened with no container");
    };
    assert_eq!(
        error.to_string(),
        "No running Service \"api\"; ployz ps lists what's running"
    );
}

#[test]
fn exec_without_a_container_picks_a_running_one() {
    let mut service = observed_service();
    // A failed Deploy's Container, exited, first in line.
    let mut exited = service.containers.remove(0).into_observation();
    exited
        .try_update(|parts| parts.runtime = ContainerRuntimeObservation::Exited { code: 0 })
        .unwrap();
    service
        .containers
        .insert(0, ServiceContainer::try_from(exited).unwrap());
    assert_eq!(
        select_exec_container(&service, None)
            .unwrap()
            .as_observation()
            .display_name,
        "api-two"
    );
}

#[test]
fn exec_mapping_and_container_selection_match_the_operator_contract() {
    let service = observed_service();
    assert_eq!(
        select_exec_container(&service, None)
            .unwrap()
            .as_observation()
            .display_name,
        "api-one"
    );
    assert_eq!(
        select_exec_container(&service, Some(&container_selector(&"b".repeat(64))))
            .unwrap()
            .as_observation()
            .display_name,
        "api-two"
    );
    assert_eq!(
        select_exec_container(&service, Some(&container_selector("b")))
            .unwrap()
            .as_observation()
            .display_name,
        "b"
    );
    assert!(matches!(
        select_exec_container(&service, Some(&container_selector("bb"))),
        Err(OperatorError::Container(ployz_core::ContainerSelectorError::Ambiguous { selector, .. }))
            if selector.as_str() == "bb"
    ));
    assert_eq!(
        select_log_containers(&service, &[container_selector("b")])
            .unwrap()
            .first()
            .unwrap()
            .as_observation()
            .display_name,
        "b"
    );
    let hook_id = service
        .hook_containers
        .first()
        .unwrap()
        .as_observation()
        .container_id
        .to_string();
    let hook_selector = container_selector(&hook_id);
    assert!(matches!(
        select_exec_container(&service, Some(&hook_selector)),
        Err(OperatorError::Container(
            ployz_core::ContainerSelectorError::NotFound { .. }
        ))
    ));
    assert!(matches!(
        select_exec_container(&service, Some(&container_selector("api-hook"))),
        Err(OperatorError::Container(ployz_core::ContainerSelectorError::NotFound { selector, .. }))
            if selector.as_str() == "api-hook"
    ));
    assert_eq!(
        select_proxy_container(&service)
            .unwrap()
            .as_observation()
            .display_name,
        "api-one"
    );
    assert_eq!(select_log_containers(&service, &[]).unwrap().len(), 4);
    assert!(matches!(
        select_log_containers(&service, &[hook_selector])
            .unwrap()
            .as_slice(),
        [ContainerRef::Hook(_)]
    ));
    let hook_only = ServiceObservation {
        identity: service.identity.clone(),
        service_id: service.service_id,
        containers: vec![],
        hook_containers: service.hook_containers.clone(),
    };
    assert!(matches!(
        select_exec_container(&hook_only, None),
        Err(OperatorError::NoRegularContainer)
    ));
    assert!(matches!(
        select_proxy_container(&hook_only),
        Err(OperatorError::NoServableContainer)
    ));
    let mut duplicate_names = service;
    if let Some(slot) = duplicate_names.containers.get_mut(1) {
        let mut observation = slot.clone().into_observation();
        observation
            .try_update(|parts| parts.display_name = "api-one".into())
            .unwrap();
        *slot = ServiceContainer::try_from(observation).unwrap();
    }
    assert!(matches!(
        select_exec_container(&duplicate_names, Some(&container_selector("api-one"))),
        Err(OperatorError::Container(ployz_core::ContainerSelectorError::Ambiguous { selector, .. }))
            if selector.as_str() == "api-one"
    ));
}

#[test]
fn exec_mode_resolves_cli_flags_without_detach_plus_tty() {
    assert_eq!(
        ExecMode::resolve(true, false, true, true).unwrap(),
        ExecMode::Detached
    );
    assert_eq!(
        ExecMode::resolve(true, true, true, true).unwrap(),
        ExecMode::Detached
    );
    let detached = exec_options(vec!["true".into()], ExecMode::Detached);
    assert!(!detached.tty);
    assert!(!detached.attach_stdin);
    assert!(!detached.attach_stdout);
    assert!(!detached.attach_stderr);
    assert!(detached.detach);

    assert!(matches!(
        ExecMode::resolve(false, false, true, false),
        Err(InputError::TtyRequiresStdin)
    ));

    let attached = exec_options(vec!["true".into()], ExecMode::Attached { tty: false });
    assert!(!attached.tty);
    assert!(attached.attach_stdin && attached.attach_stdout && attached.attach_stderr);
    assert!(!attached.detach);

    let tty = exec_options(Vec::new(), ExecMode::Attached { tty: true });
    assert_eq!(
        tty.command,
        DEFAULT_EXEC_COMMAND
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    );
    assert!(tty.tty && tty.attach_stdin && tty.attach_stdout && tty.attach_stderr);
    assert!(!tty.detach);

    assert_eq!(
        ExecMode::resolve(false, true, true, true).unwrap(),
        ExecMode::Attached { tty: false }
    );
    assert_eq!(
        ExecMode::resolve(false, false, false, false).unwrap(),
        ExecMode::Attached { tty: false }
    );
    assert_eq!(
        ExecMode::resolve(false, false, true, true).unwrap(),
        ExecMode::Attached { tty: true }
    );
}

#[test]
fn log_stream_status_prints_the_message_not_transport_metadata() {
    let error = LogError::from(tonic::Status::invalid_argument(
        "invalid log time \"notatime\"",
    ));
    assert_eq!(error.to_string(), "invalid log time \"notatime\"");
}

#[tokio::test(start_paused = true)]
async fn log_merger_orders_after_watermarks_and_surfaces_zero_errors_and_stalls() {
    let first_metadata = metadata("first");
    let first = vec![
        Ok(log(first_metadata.clone(), 2, b"two")),
        Ok(LogEntry::heartbeat(first_metadata, 4)),
    ];
    let second_metadata = metadata("second");
    let second = vec![
        Ok(log(second_metadata.clone(), 1, b"one")),
        Ok(log(second_metadata, 0, b"raw")),
    ];
    let mut output = merge_logs_with_options(
        vec![input("first", first), input("second", second)],
        CancellationToken::new(),
        Duration::from_secs(1),
        Duration::from_millis(10),
    );
    let mut entries = Vec::new();
    while let Some(entry) = output.recv().await {
        entries.push(entry.unwrap());
    }
    assert_eq!(
        entries
            .iter()
            .map(|entry| output_bytes(entry).to_vec())
            .collect::<Vec<_>>(),
        [b"one".to_vec(), b"raw".to_vec(), b"two".to_vec()]
    );
    assert_eq!(entries.first().unwrap().metadata, metadata("second"));

    let cancel = CancellationToken::new();
    let mut stalled = merge_logs_with_options(
        vec![
            LogInput {
                identity: "quiet".into(),
                machine: machine_id('c'),
                stream: Box::pin(stream::pending()),
            },
            LogInput {
                identity: "buffered".into(),
                machine: machine_id('b'),
                stream: Box::pin(stream::once(async {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    Ok(log(metadata("buffered"), 7, b"released"))
                })),
            },
        ],
        cancel.clone(),
        Duration::from_millis(15),
        Duration::from_millis(2),
    );
    assert_eq!(
        stalled.recv().await.unwrap().unwrap_err(),
        LogFault::Stalled(machine_id('c'))
    );
    assert_eq!(
        output_bytes(&stalled.recv().await.unwrap().unwrap()),
        b"released"
    );
    cancel.cancel();

    let mut stalled_then_closed = merge_logs_with_options(
        vec![
            LogInput {
                identity: "quiet".into(),
                machine: machine_id('c'),
                stream: Box::pin(stream::unfold((), |()| async {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    None::<(Result<LogEntry, LogError>, ())>
                })),
            },
            input("buffered", vec![Ok(log(metadata("buffered"), 9, b"nine"))]),
        ],
        CancellationToken::new(),
        Duration::from_millis(15),
        Duration::from_millis(2),
    );
    assert_eq!(
        stalled_then_closed.recv().await.unwrap().unwrap_err(),
        LogFault::Stalled(machine_id('c'))
    );
    assert_eq!(
        output_bytes(&stalled_then_closed.recv().await.unwrap().unwrap()),
        b"nine"
    );
    assert!(stalled_then_closed.recv().await.is_none());
}

#[tokio::test]
async fn a_followed_server_whose_stream_breaks_stopped_answering() {
    // What a daemon restart leaves on its open log streams: the client's stream fails, no status.
    let broken = tonic::Status::from_error(Box::new(std::io::Error::other(
        "h2 protocol error: error reading a body from connection",
    )));
    let mut follow = merge_logs(
        vec![
            input(
                "ok-1-production/lg/lg-e89a",
                vec![Err(LogError::from(broken))],
            ),
            LogInput {
                machine: machine_id('b'),
                ..input(
                    "ok-1-production/db/db-0b5c",
                    vec![Ok(log(metadata("db"), 9, b"nine"))],
                )
            },
        ],
        CancellationToken::new(),
    );
    assert_eq!(
        follow.recv().await.unwrap().unwrap_err(),
        LogFault::Stalled(machine_id('a'))
    );
    assert_eq!(
        output_bytes(&follow.recv().await.unwrap().unwrap()),
        b"nine"
    );
    assert!(follow.recv().await.is_none());

    // A status the client made itself names its own failure and ends the follow.
    let too_large = tonic::Status::out_of_range("Error, encoded message length too large");
    let mut decode = merge_logs(
        vec![input(
            "ok-1-production/lg/lg-e89a",
            vec![Err(LogError::from(too_large))],
        )],
        CancellationToken::new(),
    );
    let Err(LogFault::Error(error)) = decode.recv().await.unwrap() else {
        panic!("expected the decode error")
    };
    assert!(
        error.contains("encoded message length too large"),
        "{error}"
    );
}

#[tokio::test]
async fn log_merger_closes_empty_flushes_and_surfaces_stream_errors() {
    let mut empty = merge_logs(Vec::new(), CancellationToken::new());
    assert!(empty.recv().await.is_none());

    let mut errors = merge_logs(
        vec![input(
            "broken",
            vec![
                Err(LogError::Message("transport failed".into())),
                Ok(LogEntry::error(metadata("broken"), "remote failed")),
            ],
        )],
        CancellationToken::new(),
    );
    let Err(LogFault::Error(transport)) = errors.recv().await.unwrap() else {
        panic!("expected the transport error")
    };
    assert!(transport.contains("transport failed"));
    let Err(LogFault::Error(remote)) = errors.recv().await.unwrap() else {
        panic!("expected the remote error")
    };
    assert!(remote.contains("remote failed"));

    let mut empty_error = merge_logs(
        vec![input(
            "broken",
            vec![Ok(LogEntry::error(metadata("broken"), ""))],
        )],
        CancellationToken::new(),
    );
    assert_eq!(
        empty_error.recv().await.unwrap().unwrap_err(),
        LogFault::Error("broken: ".into())
    );

    let mut closing = merge_logs(
        vec![
            input("buffered", vec![Ok(log(metadata("buffered"), 9, b"nine"))]),
            input("empty", vec![]),
        ],
        CancellationToken::new(),
    );
    assert_eq!(
        output_bytes(&closing.recv().await.unwrap().unwrap()),
        b"nine"
    );
    assert!(closing.recv().await.is_none());
}

#[tokio::test]
async fn partial_open_streams_survive_until_parent_cancellation() {
    for boundary in ["Service", "Machine"] {
        let dropped = Arc::new(AtomicBool::new(false));
        let cancellation = CancellationToken::new();
        let mut inputs = Vec::new();
        open_log_input(&mut inputs, &cancellation, async {
            Ok(LogInput {
                identity: boundary.into(),
                machine: machine_id('a'),
                stream: Box::pin(TrackedPending(dropped.clone())),
            })
        })
        .await
        .unwrap();
        assert!(
            open_log_input(&mut inputs, &cancellation, async {
                Err(crate::connect::TransportError::from(
                    tonic::Status::unavailable(format!("later {boundary} failed")),
                ))
            })
            .await
            .unwrap_err()
            .message()
            .contains(boundary)
        );
        assert!(inputs.is_empty());
        tokio::task::yield_now().await;
        assert!(!dropped.load(AtomicOrdering::SeqCst));
        cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(1), async {
            while !dropped.load(AtomicOrdering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}

/// Opens the logs of the Services `named`, in that order, on one Server that runs a, b and c,
/// takes 2, 1 and 3 seconds to answer for them, and refuses the ones in `gone`.
async fn open_logs(
    named: &[&str],
    gone: &'static [&'static str],
) -> Result<Vec<String>, OperatorError> {
    use ployz_core::{ContainerList, MachineList, RpcRequestBody, RpcResponse};
    let machine = machine_observation(MACHINE_ONE, "machine-1");
    let machine_id = machine.machine.id;
    let container_id = |name: &str| name.repeat(64);
    let containers = ["a", "b", "c"].map(|name| {
        container_on(
            &container_id(name),
            &format!("{name}-1"),
            ServiceId::parse(name.repeat(32)).unwrap(),
            ContainerKind::ServiceContainer,
            machine_id,
            name,
        )
    });
    let (mut client, server) = crate::connect::test_support::rpc_routes(
        move |rpc: tonic::Request<OpaquePayload>| {
            let (machine, containers) = (machine.clone(), containers.to_vec());
            async move {
                #[expect(
                    clippy::wildcard_enum_match_arm,
                    reason = "fixture answers only the log lookup"
                )]
                let response = match rpc.into_inner().decode_request().unwrap().body {
                    RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                        enrollment: None,
                        machines: vec![machine],
                    }),
                    RpcRequestBody::ListContainers(_) => {
                        RpcResponse::from(ContainerList { containers })
                    }
                    other => panic!("unexpected log lookup RPC: {other:?}"),
                };
                Ok(tonic::Response::new(response.encode().unwrap()))
            }
        },
        &[op::TailLogs::PATH],
        move |rpc: tonic::Request<Streaming<OpaquePayload>>| async move {
            let asked = rpc.into_inner().message().await?.unwrap();
            let RpcRequestBody::TailLogs(TailLogsRequest {
                target: LiveLogTarget::Container(asked),
                ..
            }) = asked.decode_request().unwrap().body
            else {
                panic!("expected a Container's logs");
            };
            let (name, seconds) = [("c", 3), ("a", 2), ("b", 1)]
                .into_iter()
                .find(|(name, _)| asked.as_str() == container_id(name))
                .unwrap();
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            if gone.contains(&name) {
                return Err(tonic::Status::not_found("No such container"));
            }
            Ok(tonic::Response::new(stream::pending()))
        },
    )
    .await;
    client.enter_at(machine_id);
    let scope = observe_service_logs(&mut client, &[]).await?;
    let args: Vec<_> = named
        .iter()
        .map(|service| ServiceArg {
            service: service_selector(&format!("app/{service}")),
            containers: Vec::new(),
        })
        .collect();
    let options = LogsOptions {
        follow: true,
        tail: 10,
        since_nanos: None,
        until_unix_seconds: None,
    };
    let started = tokio::time::Instant::now();
    let opened = open_service_logs(
        &mut client,
        &scope,
        &args,
        None,
        options,
        CancellationToken::new(),
        None,
    )
    .await;
    server.abort();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "one slow Container held up asking for the others: {:?}",
        started.elapsed()
    );
    Ok(opened?.into_iter().map(|input| input.identity).collect())
}

#[tokio::test(start_paused = true)]
async fn logs_open_together_and_keep_the_order_they_were_named_in() {
    assert_eq!(
        open_logs(&["c", "a", "b"], &[]).await.unwrap(),
        ["app/c/c-1", "app/a/a-1", "app/b/b-1"]
    );
    for (named, gone, told) in [
        (["c", "a", "b"], &["a", "b"][..], "a-1"),
        (["c", "a", "b"], &["a", "b", "c"], "c-1"),
        (["c", "a", "b"], &["b"], "b-1"),
        (["c", "a", "missing"], &["a"], "a-1"),
    ] {
        assert_eq!(
            open_logs(&named, gone).await.unwrap_err().to_string(),
            format!("Could not open logs for {told} on machine-1."),
            "named: {named:?}, gone: {gone:?}"
        );
    }
    let missing = open_logs(&["b", "missing"], &[]).await.unwrap_err();
    assert!(missing.to_string().contains("missing"), "{missing}");
}

struct TrackedPending(Arc<AtomicBool>);

impl Stream for TrackedPending {
    type Item = Result<LogEntry, LogError>;

    fn poll_next(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Pending
    }
}

impl Drop for TrackedPending {
    fn drop(&mut self) {
        self.0.store(true, AtomicOrdering::SeqCst);
    }
}

fn input(identity: &str, entries: Vec<Result<LogEntry, LogError>>) -> LogInput {
    LogInput {
        identity: identity.into(),
        machine: machine_id('a'),
        stream: Box::pin(stream::iter(entries)),
    }
}

fn machine_id(seed: char) -> MachineId {
    MachineId::parse(seed.to_string().repeat(32)).unwrap()
}

fn log(metadata: LogMetadata, timestamp: i64, message: &[u8]) -> LogEntry {
    LogEntry {
        metadata,
        timestamp_unix_nanos: timestamp,
        body: LogBody::Stdout(message.to_vec()),
    }
}

fn output_bytes(entry: &LogEntry) -> &[u8] {
    match &entry.body {
        LogBody::Stdout(bytes) | LogBody::Stderr(bytes) => bytes,
        LogBody::Heartbeat | LogBody::Error(_) => panic!("expected output body, got {entry:?}"),
    }
}

fn metadata(name: &str) -> LogMetadata {
    LogMetadata {
        origin: LogOrigin::Service {
            service_id: ServiceId::parse("1".repeat(32)).unwrap(),
            service_name: ServiceName::parse(name).unwrap(),
            container_id: ContainerId::parse("f".repeat(64)).unwrap(),
            hook: None,
        },
        machine_id: MachineId::parse("a".repeat(32)).unwrap(),
        machine_name: MachineName::parse("machine").unwrap(),
    }
}

#[test]
fn machine_selection_treats_star_as_all_and_all_as_a_name() {
    let machines = [
        machine_observation(1, "edge"),
        machine_observation(2, "all"),
    ];
    assert_eq!(select_machines(&machines, &[]).unwrap().len(), 2);
    assert_eq!(
        select_machines(&machines, &[FanoutSelector::parse("*").unwrap()])
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        select_machines(&machines, &[FanoutSelector::parse("all").unwrap()])
            .unwrap()
            .first()
            .unwrap()
            .machine
            .name
            .as_str(),
        "all"
    );
    assert!(select_machines(&machines, &[FanoutSelector::parse("missing").unwrap()]).is_err());
    let mut down = machine_observation(3, "down");
    down.membership = MembershipObservation::Down;
    let mut unknown = machine_observation(4, "unknown");
    unknown.membership = MembershipObservation::Unknown;
    let mixed = [
        machine_observation(1, "edge"),
        machine_observation(2, "all"),
        down,
        unknown,
    ];
    assert_eq!(select_machines(&mixed, &[]).unwrap().len(), 2);
    assert!(select_machines(&mixed, &[FanoutSelector::parse("down").unwrap()]).is_err());
}

#[test]
fn logs_ask_a_down_server_so_it_can_be_named_as_a_gap() {
    let mut down = machine_observation(3, "down");
    down.membership = MembershipObservation::Down;
    let down_id = down.machine.id;
    let machines = [machine_observation(1, "edge"), down];
    assert_eq!(asked_machines(&machines, &[]).unwrap().len(), 2);
    assert_eq!(
        asked_machines(&machines, &[FanoutSelector::parse("down").unwrap()]).unwrap(),
        HashSet::from([down_id])
    );
    assert!(asked_machines(&machines, &[FanoutSelector::parse("missing").unwrap()]).is_err());
    assert_eq!(
        asked_machines(
            &machines,
            &[FanoutSelector::parse(down_id.to_string()).unwrap()]
        )
        .unwrap(),
        HashSet::from([down_id])
    );
    let ambiguous = [
        machine_observation(1, "edge"),
        machine_observation(2, "edge"),
    ];
    assert!(matches!(
        asked_machines(&ambiguous, &[FanoutSelector::parse("edge").unwrap()]),
        Err(OperatorError::MachineSelector(_))
    ));
}

#[test]
fn names_keep_the_server_listing_order() {
    // Listed alpha then zulu; zulu has the lower id, so id order would flip them.
    let alpha = machine_observation(2, "alpha");
    let zulu = machine_observation(1, "zulu");
    let listed = [alpha.clone(), zulu.clone()];
    let names = MachineNames::of(&listed);
    let expected = vec![
        (alpha.machine.id, alpha.machine.name),
        (zulu.machine.id, zulu.machine.name.clone()),
    ];
    assert_eq!(
        names
            .iter()
            .map(|(id, name)| (id, name.clone()))
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(names.name_of(zulu.machine.id), "zulu");
    let unlisted = MachineId::parse(format!("{:032x}", 9)).unwrap();
    assert_eq!(names.name_of(unlisted), unlisted.to_string());
}

#[test]
fn every_service_logs_skip_a_service_with_nothing_on_the_asked_servers() {
    let edge = machine_observation(1, "edge");
    let core = machine_observation(2, "core");
    let placed = |id: char, service: &str, seed: u8, machine: &MachineObservation| {
        let container = container_on(
            &id.to_string().repeat(64),
            service,
            ServiceId::parse(seed.to_string().repeat(32)).unwrap(),
            ContainerKind::ServiceContainer,
            machine.machine.id,
            service,
        );
        ployz_core::MachineSuccess {
            machine_id: machine.machine.id,
            value: vec![container],
        }
    };
    let live =
        ployz_core::derive_live_services::<ployz_core::RpcError>(ployz_core::PartialResult {
            successes: vec![placed('a', "api", 3, &edge), placed('b', "web", 4, &core)],
            failures: Vec::new(),
            omissions: Vec::new(),
        });
    let services = live.services();
    let asked = HashSet::from([edge.machine.id]);

    let summary =
        |targets: Vec<Result<(ServiceSelector, Vec<ContainerRef<'_>>), OperatorError>>| {
            targets
                .into_iter()
                .map(|target| {
                    target.map(|(service, containers)| (service.to_string(), containers.len()))
                })
                .collect::<Vec<_>>()
        };
    let named = |names: &[&str]| {
        names
            .iter()
            .map(|name| ServiceArg {
                service: service_selector(name),
                containers: Vec::new(),
            })
            .collect::<Vec<_>>()
    };

    assert!(matches!(
        summary(log_targets(&services, &asked, &[], None, None)).as_slice(),
        [Ok((service, 1))] if service == "app/api"
    ));
    assert!(matches!(
        summary(log_targets(&services, &asked, &named(&["app/api", "app/web"]), None, None))
            .as_slice(),
        [Ok((service, 1)), Err(OperatorError::NoContainersOnMachines { .. })]
            if service == "app/api"
    ));
    assert!(matches!(
        summary(log_targets(&services, &HashSet::new(), &[], None, None)).as_slice(),
        [Err(OperatorError::NoServices)]
    ));
    assert!(matches!(
        summary(log_targets(
            &services,
            &HashSet::new(),
            &[],
            None,
            Some("d1")
        ))
        .as_slice(),
        [Err(OperatorError::NoDeploymentContainers)]
    ));
    // Two Services that share a name are each read, by ID, and shown by name.
    let shared =
        ployz_core::derive_live_services::<ployz_core::RpcError>(ployz_core::PartialResult {
            successes: vec![placed('a', "api", 3, &edge), placed('c', "api", 5, &edge)],
            failures: Vec::new(),
            omissions: Vec::new(),
        });
    let shared = shared.services();
    assert!(matches!(
        summary(log_targets(&shared, &asked, &[], None, None)).as_slice(),
        [Ok((first, 1)), Ok((second, 1))] if first == "app/api" && second == "app/api"
    ));
}

pub(super) fn service_selector(value: &str) -> ServiceSelector {
    ServiceSelector::parse(value).unwrap()
}

fn container_selector(value: &str) -> ContainerSelector {
    ContainerSelector::parse(value).unwrap()
}

pub(super) fn machine_observation(seed: u8, name: &str) -> MachineObservation {
    MachineObservation::new(
        ployz_core::Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse(format!("{seed:032x}")).unwrap(),
            name: MachineName::parse(name).unwrap(),
            subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
            public_key: ployz_core::WireGuardPublicKey([seed; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        },
        MembershipObservation::Up,
    )
}

fn observed_service() -> ServiceObservation {
    let service_id = ServiceId::parse("1".repeat(32)).unwrap();
    let containers = vec![
        service_container(&"a".repeat(64), "api-one", service_id),
        service_container(&"b".repeat(64), "api-two", service_id),
        service_container(&format!("{}c", "b".repeat(63)), "b", service_id),
    ];
    ServiceObservation {
        identity: containers
            .first()
            .expect("fixture Service has a container")
            .as_observation()
            .identity(),
        service_id,
        containers,
        hook_containers: vec![hook_container(&"c".repeat(64), "api-hook", service_id)],
    }
}

fn service_container(id: &str, name: &str, service_id: ServiceId) -> ServiceContainer {
    ServiceContainer::try_from(container(
        id,
        name,
        service_id,
        ContainerKind::ServiceContainer,
    ))
    .unwrap()
}

fn hook_container(id: &str, name: &str, service_id: ServiceId) -> HookContainer {
    HookContainer::try_from(container(
        id,
        name,
        service_id,
        ContainerKind::PreDeployHook,
    ))
    .unwrap()
}

fn container(
    id: &str,
    name: &str,
    service_id: ServiceId,
    kind: ContainerKind,
) -> ContainerObservation {
    container_on(
        id,
        name,
        service_id,
        kind,
        MachineId::parse("2".repeat(32)).unwrap(),
        "api",
    )
}

fn container_on(
    id: &str,
    name: &str,
    service_id: ServiceId,
    kind: ContainerKind,
    machine_id: MachineId,
    service: &str,
) -> ContainerObservation {
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ContainerId::parse(id).unwrap(),
        display_name: name.into(),
        created_at_unix_nanos: 0,
        machine_id,
        namespace: Namespace::parse("app").unwrap(),
        kind,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec: ResolvedServiceSpec {
            service_id,
            name: ServiceName::parse(service).unwrap(),
            mode: ployz_core::ServiceMode::Replicated {
                replicas: std::num::NonZeroU32::new(1).unwrap(),
            },
            container: ployz_core::ServiceContainerSpec {
                shared_writes: Default::default(),
                image: "api".into(),
                command: vec![],
                entrypoint: vec![],
                environment: Default::default(),
                sealed_identity: None,
                labels: Default::default(),
                hostname: None,
                extra_hosts: vec![],
                cap_add: vec![],
                cap_drop: vec![],
                healthcheck: None,
                pull_policy: ployz_core::PullPolicy::Missing,
                init: None,
                user: None,
                working_directory: None,
                tty: false,
                open_stdin: false,
                privileged: false,
                pid_mode: None,
                resources: Default::default(),
                stop_timeout_secs: None,
                stop_signal: None,
                sysctls: Default::default(),
                network: None,
                restart: RestartPolicy::default(),
            },
            placement: Default::default(),
            regions: Default::default(),
            rows: Default::default(),
            preferences: None,
            ports: vec![],
            mount_graph: Default::default(),
            pre_deploy: None,
            update: Default::default(),
        },
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}
