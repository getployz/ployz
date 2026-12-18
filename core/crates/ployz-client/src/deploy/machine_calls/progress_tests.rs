use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ployz_core::{
    ContainerKind, ContainerLocator, ContainerNow, ContainerWant, EnsuredContainer, MachineId,
    MachineTarget, NewContainer, OpaquePayload, ProgressFrame, PullImageRequest, PullPolicy,
    RpcResponse, RunRotation, RunTarget, ServerPhase, ServerWork, SlotKey, op,
};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use super::{CopyLifecycle, RESTART_WAIT, RestartTolerant};
use crate::cluster::Call;
use crate::connect::{Client, PROGRESS_IDLE_WINDOW, test_support::rpc_stream_client};

type Frames = ReceiverStream<Result<OpaquePayload, tonic::Status>>;

fn machine() -> MachineId {
    MachineId::parse("a".repeat(32)).unwrap()
}

fn slot() -> SlotKey {
    SlotKey {
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        service: ployz_core::ServiceName::parse("api").unwrap(),
        kind: ContainerKind::ServiceContainer,
        creation_key: "run:test:0".to_owned().try_into().unwrap(),
    }
}

fn create() -> ContainerWant {
    let resolved_spec = serde_json::from_value(serde_json::json!({
        "service_id": "f".repeat(32),
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "alpine:3.23.3", "pull_policy": "missing" },
        "update": { "order": "start_first" },
    }))
    .unwrap();
    ContainerWant::Running {
        container: RunTarget::New(NewContainer {
            r#gen: ployz_core::Gen::FIRST,
            slot: slot(),
            resolved_spec,
            deployment_id: None,
            registry_auth: None,
            registry_login: None,
            image_prepared: true,
            image_id: None,
            answer: ployz_core::AnswerWhen::Started,
            replaces: None,
            source_built: None,
        }),
        rotation: RunRotation::Pending,
        run: None,
    }
}

fn frame(phase: ServerPhase) -> OpaquePayload {
    ProgressFrame::Progress(ServerWork {
        phase,
        busy_ms: None,
    })
    .encode()
    .unwrap()
}

fn created() -> OpaquePayload {
    RpcResponse::from(EnsuredContainer::Ensured {
        now: ContainerNow::Absent {
            of: ContainerLocator::Key(slot()),
        },
        health: None,
        verified: None,
        rotation_written: false,
    })
    .encode()
    .unwrap()
}

async fn server(
    frames: usize,
    every: Duration,
    answer: Option<OpaquePayload>,
) -> (Client, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let (mut client, server) = rpc_stream_client(move |request: tonic::Request<OpaquePayload>| {
        assert!(request.get_ref().asks_progress());
        counted.fetch_add(1, Ordering::SeqCst);
        let answer = answer.clone();
        async move {
            let (sender, receiver) = mpsc::channel(4);
            tokio::spawn(async move {
                for _ in 0..frames {
                    tokio::time::sleep(every).await;
                    if sender.send(Ok(frame(ServerPhase::Creating))).await.is_err() {
                        return;
                    }
                }
                match answer {
                    Some(answer) => {
                        let _ = sender.send(Ok(answer)).await;
                    }
                    None => sender.closed().await,
                }
            });
            Ok::<_, tonic::Status>(tonic::Response::new(Frames::new(receiver)))
        }
    })
    .await;
    client.enter_at(machine());
    let server = tokio::spawn(async move {
        let _ = server.await;
    });
    (client, calls, server)
}

#[tokio::test(start_paused = true)]
async fn a_create_waits_as_long_as_its_server_reports_progress() {
    let every = PROGRESS_IDLE_WINDOW / 2;
    let frames = 20;
    let (client, calls, server) = server(frames, every, Some(created())).await;
    let cancellation = CancellationToken::new();
    let started = Instant::now();
    let (heard, reports) = tokio::sync::watch::channel(None);
    let ensured = crate::cluster::progress::reporting(
        heard,
        RestartTolerant::new(&client, &cancellation).ensure_new(&machine(), create()),
    )
    .await;
    assert!(
        matches!(ensured, Ok(EnsuredContainer::Ensured { .. })),
        "{ensured:?}"
    );
    assert!(started.elapsed() >= every * u32::try_from(frames).unwrap());
    assert!(started.elapsed() > RESTART_WAIT, "{:?}", started.elapsed());
    assert_eq!(
        reports.borrow().as_ref().map(|work| work.phase.clone()),
        Some(ServerPhase::Creating)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn a_create_whose_server_stops_reporting_fails_after_one_window_and_is_not_resent() {
    let every = Duration::from_secs(3);
    let (client, calls, server) = server(3, every, None).await;
    let cancellation = CancellationToken::new();
    let started = Instant::now();
    let error = RestartTolerant::new(&client, &cancellation)
        .ensure_new(&machine(), create())
        .await
        .unwrap_err();
    assert!(error.stalled(), "{error:?}");
    assert!(error.timed_out(), "{error:?}");
    assert_eq!(started.elapsed(), every * 3 + PROGRESS_IDLE_WINDOW);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a stalled create is not resent"
    );
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn a_keyed_pull_whose_server_stops_reporting_is_not_resent() {
    let (client, calls, server) = server(1, Duration::from_secs(1), None).await;
    let started = Instant::now();
    let error = client
        .clone()
        .call::<op::PullImage>(
            PullImageRequest {
                image: "alpine:3.23.3".to_owned(),
                policy: PullPolicy::Missing,
                registry_auth: None,
                registry_login: None,
            },
            Call::converging().to(&MachineTarget::from(&machine())),
        )
        .await
        .unwrap_err();
    assert!(error.stalled().is_some(), "{error:?}");
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(1) + PROGRESS_IDLE_WINDOW
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    server.abort();
}
