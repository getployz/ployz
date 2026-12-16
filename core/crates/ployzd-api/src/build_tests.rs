//! Owned transport tests. The Docker stand-in proves orchestration and
//! termination evidence; the informing test proves a real remote image.

mod admission;

use crate::machine_api::{MachineApi, MachineService};
use ployz_build::{
    Admission, BuildError, HostPolicy, Output, Progress, Stage,
    remote::{self, Definition, Event, Input, Outcome},
};
use ployz_core::{MachineId, MachineRpcClient, OpaquePayload};
use ployzd_core::build::*;
use ployzd_core::machine::{LocalMachineStore, RecordOwner};
use ployzd_core::owners::{MachineView, ViewedMachines};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnixListenerStream;
use tokio_stream::{StreamExt, wrappers::ReceiverStream};
use tonic::transport::Server;

struct Fixture {
    shutdown: tokio_util::sync::CancellationToken,
    root: PathBuf,
    policy: HostPolicy,
    local: ployzd_core::machine::LocalMachine,
    service: MachineService,
    machine: ployz_core::Machine,
    /// This Server's local socket, `unix://…`: a build sent there runs with Full scope,
    /// as one from an approved Device does. An Operator's build is refused.
    address: String,
    server: tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
    building: tokio::sync::watch::Receiver<bool>,
    _host_builder: fs::File,
}

async fn take_host_builder() -> fs::File {
    let path = std::env::temp_dir().join(format!("{}-tests.lock", ployz_build::builder_name()));
    tokio::task::spawn_blocking(move || {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .unwrap();
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive).unwrap();
        file
    })
    .await
    .unwrap()
}

impl Fixture {
    async fn new() -> Self {
        Self::with_policy(|_| {}).await
    }
    async fn with_policy(update: impl FnOnce(&mut HostPolicy)) -> Self {
        Self::with(update, None).await
    }
    async fn with(update: impl FnOnce(&mut HostPolicy), sealing_key_dir: Option<PathBuf>) -> Self {
        let host_builder = take_host_builder().await;
        let root =
            std::env::temp_dir().join(format!("ployz-remote-build-test-{}", MachineId::random()));
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(
            &root,
            <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
        )
        .unwrap();
        let mut store = LocalMachineStore::open(root.join("machine")).unwrap();
        store
            .enroll(ployz_core::EnrollRequest {
                role: ployz_core::EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: ployz_core::MachineName::parse("builder").unwrap(),
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                        "127.0.0.1:7569".parse().unwrap(),
                    )],
                    grant: None,
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            })
            .unwrap();
        let machine = store.record().machine().unwrap().clone();
        let (runtime, _) =
            ployzd_core::docker::test_support::fake_runtime_with(Default::default()).await;
        let runtime = match sealing_key_dir {
            Some(dir) => runtime.with_sealing_key(dir),
            None => runtime,
        };
        let view = MachineView::fixed(ViewedMachines::from_assignments(store.record()));
        let store = RecordOwner::spawn(store).unwrap();
        let records = store.watch();
        let mut service = MachineService::new(store)
            .with_machines(view)
            .with_optional_containers(Some(runtime));
        let mut policy = HostPolicy {
            state_directory: root.clone(),
            docker: root.join("docker"),
            active_timeout: Duration::from_secs(30),
            configuration_file: root.join("build.yaml"),
            ..Default::default()
        };
        update(&mut policy);
        let shutdown = tokio_util::sync::CancellationToken::new();
        let builds = Runner::new(policy.clone(), shutdown.clone()).unwrap();
        let building = builds.building();
        builds.follow(records);
        service.builds = builds;
        let local = service.local();
        write_docker(&policy.docker, &root);
        let socket = root.join("ployz.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let address = format!("unix://{}", socket.display());
        let api = MachineApi::from_local(service.clone());
        let server = tokio::spawn(
            Server::builder().serve_with_incoming(api, UnixListenerStream::new(listener)),
        );
        Self {
            shutdown,
            root,
            policy,
            local,
            service,
            machine,
            address,
            server,
            building,
            _host_builder: host_builder,
        }
    }
    /// Trust a Device whose key also holds Cloud's slot, and serve this Machine to it as its
    /// own connection would: the Device and the `tcp://` address the CLI dials.
    async fn device_in_two_slots(&self) -> (ployz_core::DeviceKey, String) {
        let console = self.local.clone().on_local_socket();
        let capability = console
            .set_management_client(ployz_core::SetManagementClientRequest::Set {
                label: ployz_core::ManagementClientLabel::cloud(),
            })
            .await
            .unwrap()
            .capability
            .unwrap();
        let device = ployz_core::DeviceKey::from(
            ployz_core::authority::Signer::from_seed(capability.client_secret()).public(),
        );
        console
            .activate_management_client(device.into())
            .await
            .unwrap();
        let spare = ployz_core::DeviceKey::from(
            ployz_core::authority::Signer::from_seed(&[9; 32]).public(),
        );
        for key in [device, spare] {
            console
                .set_device(ployz_core::SetDeviceRequest::Approve { key })
                .await
                .unwrap();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("tcp://{}", listener.local_addr().unwrap());
        tokio::spawn(
            Server::builder()
                .add_routes(crate::machine_api::device_routes(
                    self.service.clone(),
                    device.into(),
                ))
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
        );
        (device, address)
    }
    /// Remove `device` as `ployz device rm` on this Server does.
    async fn remove(&self, device: ployz_core::DeviceKey) {
        self.local
            .clone()
            .on_local_socket()
            .set_device(ployz_core::SetDeviceRequest::Remove {
                code: device.code(),
            })
            .await
            .unwrap();
    }
    async fn request(
        &self,
        output: Output,
    ) -> (mpsc::Sender<OpaquePayload>, tonic::Streaming<OpaquePayload>) {
        self.request_frame(Input::Start(Definition {
            retained_tags: Vec::new(),
            image_contexts: Default::default(),
            targets: vec![ployz_build::Target {
                name: "api".into(),
                platforms: Vec::new(),
            }],
            output,
            no_cache: false,
            pull: false,
        }))
        .await
    }
    async fn request_frame(
        &self,
        frame: Input,
    ) -> (mpsc::Sender<OpaquePayload>, tonic::Streaming<OpaquePayload>) {
        let socket = LocalSocket(PathBuf::from(self.address.trim_start_matches("unix://")));
        let channel = tonic::transport::Endpoint::from_static("http://[::]:50051")
            .connect_with_connector(socket)
            .await
            .unwrap();
        let mut client = MachineRpcClient::new(channel);
        let (sender, receiver) = mpsc::channel(2);
        sender.send(remote::encode(&frame).unwrap()).await.unwrap();
        let response = client
            .build(ReceiverStream::new(receiver))
            .await
            .unwrap()
            .into_inner();
        (sender, response)
    }
    fn capture(&self) -> ployz_build::checkout::CapturedBuild {
        self.capture_with(None)
    }
    /// A capture whose env holds `NPM_TOKEN` sealed for `cluster`, when given.
    fn capture_with(
        &self,
        sealed: Option<&ployzd_core::sealed_env::test_support::Cluster>,
    ) -> ployz_build::checkout::CapturedBuild {
        let dockerfile = if sealed.is_some() {
            "FROM scratch\nARG NPM_TOKEN\nCOPY payload /payload\n"
        } else {
            "FROM scratch\nCOPY payload /payload\n"
        };
        self.capture_from(sealed, dockerfile)
    }
    fn capture_from(
        &self,
        sealed: Option<&ployzd_core::sealed_env::test_support::Cluster>,
        dockerfile: &str,
    ) -> ployz_build::checkout::CapturedBuild {
        let project_root = self.root.join("project");
        fs::create_dir_all(&project_root).unwrap();
        fs::write(project_root.join("Dockerfile"), dockerfile).unwrap();
        fs::write(project_root.join("payload"), "captured-before-edit").unwrap();
        fs::write(project_root.join("ignored"), "excluded-private-value").unwrap();
        fs::write(project_root.join(".dockerignore"), "ignored\n").unwrap();
        let mut deployment = serde_json::json!({"namespace": "demo", "snapshots": [{
            "config": {"version": 2, "privateDns": "api", "healthcheck": {"type": "none"},
                "restartPolicy": "on-failure", "source": {"type": "image", "version": 1,
                "image": "example.test/api:built", "credentials": {"type": "none"}}},
            "resolvedEnv": {"PRIVATE_VALUE": "secret-value"}
        }]});
        if let Some(cluster) = sealed {
            let identity = &cluster.identity;
            fn object<'a>(
                value: &'a mut serde_json::Value,
                pointer: &str,
            ) -> &'a mut serde_json::Map<String, serde_json::Value> {
                value
                    .pointer_mut(pointer)
                    .and_then(serde_json::Value::as_object_mut)
                    .unwrap()
            }
            object(&mut deployment, "").insert(
                "sealedFor".into(),
                serde_json::json!({
                    "organization": identity.organization,
                    "environment": identity.environment,
                }),
            );
            object(&mut deployment, "/snapshots/0")
                .insert("serviceId".into(), serde_json::json!(identity.service));
            object(&mut deployment, "/snapshots/0/resolvedEnv").insert(
                "NPM_TOKEN".into(),
                serde_json::to_value(ployz_core::EnvValue::Sealed(cluster.seal(
                    "NPM_TOKEN",
                    ployz_core::SealedScope::Service(identity.service),
                    OPENED_TOKEN,
                )))
                .unwrap(),
            );
        }
        let intent =
            ployz_core::config::lower_deployment(serde_json::from_value(deployment).unwrap())
                .unwrap();
        ployz_build::checkout::capture(
            &intent,
            [(
                ployz_core::ServiceName::parse("api").unwrap(),
                ployz_build::checkout::BuildSpec {
                    recipe: ployz_build::checkout::Recipe::Dockerfile(
                        project_root.join("Dockerfile"),
                    ),
                    context: project_root,
                },
            )]
            .into(),
            None,
        )
        .unwrap()
    }
}
/// Dials the fixture's local socket for every connection tonic opens.
#[derive(Clone)]
struct LocalSocket(PathBuf);

impl tower_service::Service<http::Uri> for LocalSocket {
    type Response = hyper_util::rt::TokioIo<tokio::net::UnixStream>;
    type Error = std::io::Error;
    type Future = std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>,
    >;

    fn poll_ready(
        &mut self,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(&mut self, _: http::Uri) -> Self::Future {
        let socket = self.0.clone();
        Box::pin(async move {
            tokio::net::UnixStream::connect(socket)
                .await
                .map(hyper_util::rt::TokioIo::new)
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A dummy value the tests seal; it never leaves the test root.
const OPENED_TOKEN: &str = "opened-token-0123456789";

const SETTLES: Duration = Duration::from_secs(30);

async fn event(response: &mut tonic::Streaming<OpaquePayload>) -> Event {
    let frame = tokio::time::timeout(SETTLES, response.message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    remote::decode(&frame).unwrap()
}
async fn terminal(response: &mut tonic::Streaming<OpaquePayload>) -> Outcome {
    loop {
        if let Event::Finished(outcome) = event(response).await {
            return outcome;
        }
    }
}

async fn until_fake_docker(
    limit: Duration,
    mut done: impl FnMut() -> bool,
) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(limit, async {
        while !done() {
            // real-wait: the fake docker script is a child process whose only signal is the files it writes.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
}

fn failure(
    result: Result<Vec<ployz_connect::build::BuiltService>, ployz_connect::build::Error>,
) -> ployz_connect::build::RemoteBuildFailure {
    match result {
        Err(ployz_connect::build::Error::RemoteBuild { outcome }) => *outcome,
        other => panic!("expected remote Build failure evidence: {other:?}"),
    }
}

#[tokio::test]
async fn admitted_upload_queues_competitors_and_disconnect_releases_unused_ownership() {
    let fixture = Fixture::new().await;
    let (first, mut response) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut response).await, Event::Admitted { .. }));
    assert!(!fixture.root.join("executed").exists());
    let (second, mut queued) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut queued).await, Event::Progress(_)));
    first
        .send(
            remote::encode(&Input::Entry {
                path: b"source".to_vec(),
                kind: remote::Kind::Directory,
                mode: 0o755,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    drop(first);
    assert!(matches!(
        terminal(&mut response).await,
        Outcome::Failed {
            stage: Stage::Upload,
            ..
        }
    ));
    assert!(!fixture.root.join("executed").exists());
    assert!(matches!(event(&mut queued).await, Event::Admitted { .. }));
    drop(second);
    let _ = terminal(&mut queued).await;
    let (_third, mut admitted) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut admitted).await, Event::Admitted { .. }));
}

#[tokio::test]
async fn a_running_build_reads_as_building_until_it_ends() {
    let fixture = Fixture::new().await;
    let mut building = fixture.building.clone();
    let reads = async |building: &mut tokio::sync::watch::Receiver<bool>, expected| {
        tokio::time::timeout(SETTLES, building.wait_for(|now| *now == expected))
            .await
            .unwrap_or_else(|_| panic!("building never read {expected}"))
            .unwrap();
    };
    reads(&mut building, false).await;
    let (first, mut response) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut response).await, Event::Admitted { .. }));
    reads(&mut building, true).await;
    drop(first);
    let _ = terminal(&mut response).await;
    reads(&mut building, false).await;
}

#[tokio::test]
async fn build_concurrency_bounds_simultaneous_builds_on_separate_slots() {
    let fixture = Fixture::new().await;
    // Automatic: a Machine that accepts Services builds one at a time.
    let (first, mut first_response) = fixture.request(Output::Load).await;
    assert!(matches!(
        event(&mut first_response).await,
        Event::Admitted { .. }
    ));
    let (second, mut second_response) = fixture.request(Output::Load).await;
    assert!(matches!(
        event(&mut second_response).await,
        Event::Progress(_)
    ));

    fixture
        .local
        .update_machine(
            serde_json::from_value(serde_json::json!({
                "update": {"build_concurrency": {"action": "set", "value": 2}}
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(matches!(
        event(&mut second_response).await,
        Event::Admitted { .. }
    ));
    let (third, mut third_response) = fixture.request(Output::Load).await;
    assert!(matches!(
        event(&mut third_response).await,
        Event::Progress(_)
    ));

    drop(first);
    let _ = terminal(&mut first_response).await;
    assert!(matches!(
        event(&mut third_response).await,
        Event::Admitted { .. }
    ));
    drop((second, third));
    let _ = terminal(&mut second_response).await;
    let _ = terminal(&mut third_response).await;
}

#[tokio::test]
async fn active_build_refuses_upgrade_but_not_machine_mutations() {
    let fixture = Fixture::with_policy(|policy| policy.active_timeout = SETTLES * 10).await;
    let (sender, mut response) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut response).await, Event::Admitted { .. }));

    let updated = tokio::time::timeout(
        SETTLES,
        fixture.local.update_machine(
            serde_json::from_value(serde_json::json!({
                "update": {
                    "label_changes": {"pool": "build"},
                    "accepts_builds": false,
                    "accepts_services": false,
                    "accepts_ingress": false
                }
            }))
            .unwrap(),
        ),
    )
    .await
    .expect("policy update waited for active Build")
    .unwrap();
    assert!(!updated.machine.accepts_builds);
    assert!(!updated.machine.accepts_services);
    assert!(!updated.machine.accepts_ingress);
    assert_eq!(
        serde_json::to_value(&updated.machine.labels).unwrap(),
        serde_json::json!({"pool": "build"})
    );

    let error = fixture
        .local
        .request_machine_upgrade(ployz_core::RequestMachineUpgradeRequest {
            attempt_id: ployz_core::MachineUpgradeAttemptId::random(),
            release: ployz_core::MachineRelease::parse("1.2.3").unwrap(),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        ployzd_core::machine::LocalMachineError::Admission(ployzd_core::mutation::Error::Busy)
    ));

    tokio::time::timeout(
        SETTLES,
        fixture.local.update_machine(
            serde_json::from_value(serde_json::json!({"update": {"name": "renamed"}})).unwrap(),
        ),
    )
    .await
    .expect("Machine rename waited for active Build execution")
    .unwrap();
    tokio::time::timeout(
        SETTLES,
        fixture
            .local
            .set_management_client(ployz_core::SetManagementClientRequest::Clear {
                label: ployz_core::ManagementClientLabel::parse("cloud").unwrap(),
            }),
    )
    .await
    .expect("ordinary mutation waited for active Build execution")
    .unwrap();
    drop(sender);
    let _ = terminal(&mut response).await;
}

#[tokio::test]
async fn durable_upgrade_marker_refuses_build_before_execution() {
    let fixture = Fixture::new().await;
    let marker = fixture.root.join("machine/.upgrade-active");
    fs::write(&marker, "active-upgrade").unwrap();

    let policy = serde_json::from_value(serde_json::json!({
        "update": {"label_changes": {"pool": "build"}, "accepts_builds": false, "accepts_services": false, "accepts_ingress": false}
    }))
    .unwrap();
    assert!(matches!(
        fixture.local.update_machine(policy).await,
        Err(ployzd_core::machine::LocalMachineError::Admission(
            ployzd_core::mutation::Error::Busy
        ))
    ));

    for input in [
        Input::Start(Definition {
            targets: vec![ployz_build::Target {
                name: "api".into(),
                platforms: vec!["linux/amd64".into()],
            }],
            output: Output::Load,
            retained_tags: Vec::new(),
            image_contexts: Default::default(),
            no_cache: false,
            pull: false,
        }),
        Input::Check(vec![ployz_build::Target {
            name: "api".into(),
            platforms: vec!["linux/amd64".into()],
        }]),
    ] {
        let (_sender, mut rejected) = fixture.request_frame(input).await;
        assert!(matches!(terminal(&mut rejected).await,
            Outcome::Failed { stage: Stage::Admission, message, .. }
                if message.contains("installation or upgrade is active")));
        assert!(!fixture.root.join("executed").exists());
    }

    fs::remove_file(marker).unwrap();
    let (sender, mut admitted) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut admitted).await, Event::Admitted { .. }));
    drop(sender);
    let _ = terminal(&mut admitted).await;
}

#[tokio::test]
async fn captured_build_crosses_owned_rpc_and_returns_only_remote_image_evidence() {
    let fixture = Fixture::new().await;
    let capture = fixture.capture();
    fs::write(fixture.root.join("project/payload"), "later-edit").unwrap();
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let events = Mutex::new(Vec::new());
    let images = ployz_connect::build::execute_remote_images(
        capture,
        &client,
        fixture.machine.id,
        None,
        tokio_util::sync::CancellationToken::new(),
        None,
        |event| events.lock().unwrap().push(event),
    )
    .await
    .unwrap();
    let [built] = images.as_slice() else {
        panic!("expected one image: {images:?}")
    };
    assert_eq!(built.machine_id, fixture.machine.id);
    let image = &built.built;
    assert_eq!(image.reference, format!("sha256:{}", "1".repeat(64)));
    assert_eq!(image.platforms, ["linux/amd64"]);
    assert_eq!(
        fs::read_to_string(fixture.root.join("received-payload")).unwrap(),
        "captured-before-edit"
    );
    assert!(
        !fs::read_to_string(fixture.root.join("source-list"))
            .unwrap()
            .contains("ignored")
    );
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, Progress::Stage(Stage::Building)))
    );
    assert!(Admission::try_acquire_with(&fixture.policy).is_ok());
}

/// `count` Full Builds on one Machine, each as its own batch of one, as a Deploy starts
/// its Services' Builds: the rest start once the first is building, and it finishes once
/// they all wait in the queue. Answers whether each Build succeeded, and what each Build
/// and cache prune did, in order.
async fn builds_at_once(fixture: &Fixture, count: usize) -> (Vec<bool>, String) {
    fs::write(&fixture.policy.configuration_file, "min_free_bytes: 1").unwrap();
    fs::write(fixture.root.join("hold-build"), "").unwrap();
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let build = |queued: mpsc::Sender<()>| {
        ployz_connect::build::execute_remote_images(
            fixture.capture(),
            &client,
            fixture.machine.id,
            None,
            Default::default(),
            None,
            move |event| {
                if matches!(event, Progress::Stage(Stage::Queued)) {
                    let _ = queued.try_send(());
                }
            },
        )
    };
    let (queued, mut waiting) = mpsc::channel(count);
    let rest = async {
        until_fake_docker(SETTLES, || fixture.root.join("executed").exists())
            .await
            .unwrap();
        let release = async {
            for _ in 1..count {
                waiting.recv().await.unwrap();
            }
            fs::remove_file(fixture.root.join("hold-build")).unwrap();
        };
        let builds = futures_util::future::join_all((1..count).map(|_| build(queued.clone())));
        tokio::join!(builds, release).0
    };
    let (first, rest) = tokio::join!(build(queued.clone()), rest);
    let built = std::iter::once(first)
        .chain(rest)
        .map(|built| built.is_ok())
        .collect();
    (
        built,
        fs::read_to_string(fixture.root.join("cache-log")).unwrap(),
    )
}

/// What `count` Builds started at once did to the cache, once every one succeeded.
async fn cache_after(fixture: &Fixture, count: usize) -> String {
    let (built, log) = builds_at_once(fixture, count).await;
    assert!(built.iter().all(|built| *built), "{built:?}");
    log
}

#[tokio::test]
async fn two_builds_started_at_once_free_cache_once_after_the_last() {
    let fixture = Fixture::new().await;
    assert_eq!(cache_after(&fixture, 2).await, "build\nbuild\nprune\n");
}

#[tokio::test]
async fn a_slot_that_skipped_its_last_collection_collects_though_others_wait() {
    let fixture = Fixture::new().await;
    assert_eq!(
        cache_after(&fixture, 3).await,
        "build\nbuild\nprune\nbuild\nprune\n"
    );
}

#[tokio::test]
async fn a_slot_whose_prune_failed_collects_at_its_next_build() {
    let fixture = Fixture::new().await;
    fs::write(fixture.root.join("fail-prune"), "").unwrap();
    let (built, log) = builds_at_once(&fixture, 4).await;
    assert_eq!(
        built.iter().filter(|built| !**built).count(),
        1,
        "only the Build whose prune failed failed: {built:?}"
    );
    assert_eq!(
        log,
        "build\nbuild\nfailed-prune\nbuild\nprune\nbuild\nprune\n"
    );
}

#[tokio::test]
async fn a_failed_prune_makes_the_slots_next_build_collect_though_another_waits() {
    let fixture = Fixture::new().await;
    fs::write(fixture.root.join("fail-prune"), "").unwrap();
    let (built, _) = builds_at_once(&fixture, 1).await;
    assert_eq!(built, [false]);
    fs::remove_file(fixture.root.join("executed")).unwrap();
    assert_eq!(
        cache_after(&fixture, 2).await,
        "build\nfailed-prune\nbuild\nprune\nbuild\nprune\n"
    );
}

#[tokio::test]
async fn a_build_on_a_nearly_full_disk_frees_cache_though_another_waits() {
    let fixture = Fixture::new().await;
    fs::write(fixture.root.join("nearly-full"), "").unwrap();
    assert_eq!(
        cache_after(&fixture, 2).await,
        "build\nprune\nbuild\nprune\n"
    );
}

#[tokio::test]
async fn a_build_that_cannot_read_its_disk_frees_cache_though_another_waits() {
    let fixture = Fixture::new().await;
    fs::write(fixture.root.join("root-unreadable"), "").unwrap();
    assert_eq!(
        cache_after(&fixture, 2).await,
        "build\nprune\nbuild\nprune\n"
    );
}

#[tokio::test]
async fn retained_build_images_do_not_block_same_machine_mutation() {
    let fixture = Fixture::new().await;
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let retained = ployz_connect::build::execute_remote_images(
        fixture.capture(),
        &client,
        fixture.machine.id,
        None,
        tokio_util::sync::CancellationToken::new(),
        None,
        |_| {},
    )
    .await
    .unwrap();

    tokio::time::timeout(
        SETTLES,
        fixture
            .local
            .set_management_client(ployz_core::SetManagementClientRequest::Clear {
                label: ployz_core::ManagementClientLabel::parse("cloud").unwrap(),
            }),
    )
    .await
    .expect("retained Build stream held the local mutation mutex")
    .unwrap();

    let error = fixture
        .local
        .request_machine_upgrade(ployz_core::RequestMachineUpgradeRequest {
            attempt_id: ployz_core::MachineUpgradeAttemptId::random(),
            release: ployz_core::MachineRelease::parse("1.2.3").unwrap(),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        ployzd_core::machine::LocalMachineError::Admission(ployzd_core::mutation::Error::Busy)
    ));
    drop(retained);
}

#[tokio::test]
async fn oversized_diagnostics_still_return_a_definite_terminal_failure() {
    let fixture = Fixture::new().await;
    let capture = fixture.capture();
    fs::write(fixture.root.join("oversized-error"), "").unwrap();
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let result = failure(
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            fixture.machine.id,
            None,
            tokio_util::sync::CancellationToken::new(),
            None,
            |_| {},
        )
        .await,
    );
    let ployz_connect::build::RemoteBuildFailure::Failed {
        stage,
        message,
        work,
    } = result
    else {
        panic!("a known failure lost its terminal report: {result:?}")
    };
    assert_eq!(stage, Stage::Preparation);
    assert!(message.contains("response size limit"), "{message}");
    assert_eq!(
        work.0.get("api"),
        Some(&ployz_build::TargetEvidence::Unattempted)
    );
    assert!(Admission::try_acquire_with(&fixture.policy).is_ok());
}

fn write_docker(path: &Path, root: &Path) {
    let script = format!(
        r#"#!/bin/sh
root='{}'
if [ -f "$root/oversized-error" ] && [ "$1 $2" = 'info --format' ]; then
  /usr/bin/head -c 262144 /dev/zero | /usr/bin/tr '\000' x >&2
  exit 1
fi
if [ -f "$root/docker-down" ] && [ "$1" != context ]; then
  echo 'Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?' >&2
  exit 1
fi
if [ -f "$root/no-containerd" ] && [ "$1 $2 $3" = 'info --format {{{{json .}}}}' ]; then
  printf '%s\n' '{{"OSType":"linux","CgroupVersion":"2","Architecture":"x86_64","DriverStatus":[]}}'
  exit 0
fi
if [ "$1 $2 $3" = 'info --format {{{{.DockerRootDir}}}}' ]; then
  if [ -f "$root/root-unreadable" ]; then exit 1; fi
  # procfs has no free blocks.
  if [ -f "$root/nearly-full" ]; then echo /proc; else echo "$root"; fi
  exit 0
fi
case "$1 $2" in
  'context show') echo default ;;
  'info --format') printf '%s\n' '{{"OSType":"linux","CgroupVersion":"2","Architecture":"x86_64","DriverStatus":[["driver-type","io.containerd.snapshotter.v1"]]}}' ;;
  'buildx rm')
    if [ -f "$root/fail-cleanup" ] && {{ [ -f "$root/executed" ] || [ -f "$root/checking" ]; }}; then exit 1; fi ;;
  'buildx version'|'buildx create'|'volume create'|'volume rm') exit 0 ;;
  'inspect --format') printf 'Error: no such object: %s\n' "$4" >&2; exit 1 ;;
  'stop --time')
    # A listed worker that won't stop while `fail-stop` exists.
    case "$4" in id-*) if [ -f "$root/fail-stop" ]; then echo 'Error response from daemon: cannot stop container' >&2; exit 1; fi ;; esac
    # A listed worker takes up to 11s to stop while `slow-stop` exists, and
    # stops only once the test removes `hold-stop`.
    case "$4" in id-*)
      : > "$root/stop-started"
      waited=0; while [ -f "$root/slow-stop" ] && [ $waited -lt 110 ]; do sleep 0.1; waited=$((waited + 1)); done
      waited=0; while [ -f "$root/hold-stop" ] && [ $waited -lt 2400 ]; do sleep 0.05; waited=$((waited + 1)); done
      : > "$root/stop-ended" ;;
    esac
    if [ -f "$root/fail-cleanup" ] && {{ [ -f "$root/executed" ] || [ -f "$root/checking" ]; }}; then exit 1; fi
    if [ "$4" = worker ]; then echo stopped > "$root/worker-state"; fi ;;
  'inspect --type')
    # A listed worker that won't stop still runs.
    case "$6" in id-*) if [ -f "$root/fail-stop" ]; then echo true; exit 0; fi ;; esac
    # The worker's state by its ID, for a failed stop: running, stopped, or gone.
    if [ "$6" = worker ]; then
      case "$(cat "$root/worker-state" 2>/dev/null || echo running)" in
        running) echo true ;;
        stopped) echo false ;;
        *) printf 'Error: No such container: %s\n' "$6" >&2; exit 1 ;;
      esac
      exit 0
    fi
    case "$6" in
      buildx_buildkit_*)
        # Workers of their own, one per name, when `workers` lists them.
        if grep -qx "$6" "$root/workers" 2>/dev/null; then
          printf '%s\n' '{{"Id":"id-'"$6"'","Config":{{"Image":"{image}","Env":["PLOYZ_BUILD_OWNER={uid}"]}}}}'; exit 0
        fi
        if [ "$(cat "$root/worker-state" 2>/dev/null)" = gone ]; then
          printf 'Error: No such container: %s\n' "$6" >&2; exit 1
        fi
        printf '%s\n' '{{"Id":"worker","Config":{{"Image":"{}","Env":["PLOYZ_BUILD_OWNER={}"]}}}}' ;;
      *) printf 'Error: No such container: %s\n' "$6" >&2; exit 1 ;;
    esac ;;
  'rm --force')
    if [ -f "$root/fail-cleanup" ] && {{ [ -f "$root/executed" ] || [ -f "$root/checking" ]; }}; then exit 1; fi
    if [ "$3" = worker ]; then echo gone > "$root/worker-state"; fi ;;
  'buildx inspect')
    # A bootstrap starts the worker again.
    echo running > "$root/worker-state"
    if [ -f "$root/slow-check" ]; then : > "$root/checking"; exec sleep 30; fi ;;
  'buildx ls')
    printf '%s\n' '{{"Name":"{}","Nodes":[{{"Status":"running","Platforms":["linux/amd64"]}}]}}'
    printf '%s\n' '{{"Name":"ployz-free-{}","Nodes":[{{"Status":"running","Platforms":["linux/amd64"]}}]}}'
    printf '%s\n' '{{"Name":"{builder}-1","Nodes":[{{"Status":"running","Platforms":["linux/amd64"]}}]}}' ;;
  'buildx bake')
    for arg in "$@"; do
      if [ "$arg" = --print ]; then printf '%s\n' '{{"target":{{"api":{{"context":"source"}}}}}}'; exit 0; fi
    done
    : > "$root/executed"
    printf '%s\n' "$@" > "$root/bake-args"
    printf '%s' "$BUILDX_METADATA_PROVENANCE" > "$root/metadata-provenance"
    printf '%s' "$DOCKER_CONFIG" > "$root/docker-config"
    find "$DOCKER_CONFIG" -mindepth 1 > "$root/docker-config-files" 2>&1
    untagged=
    for arg in "$@"; do [ "$arg" = api.tags= ] && untagged=1; done
    while [ -f "$root/hold-build" ]; do sleep 0.01; done
    echo build >> "$root/cache-log"
    find source -type f > "$root/source-list"
    find source -name payload -exec cp '{{}}' "$root/received-payload" \;
    if [ -f private/sealed/NPM_TOKEN ]; then
      stat -c '%a' private/sealed/NPM_TOKEN > "$root/seen-mode"
      cp private/sealed/NPM_TOKEN "$root/seen-secret"
      if [ -f private/sealed/args.compose.yaml ]; then
        python3 -c 'import json; print(json.load(open("private/sealed/args.compose.yaml"))["services"]["api"]["build"]["args"]["NPM_TOKEN"], end="")' > "$root/seen-arg"
        stat -c '%a' private/sealed/args.compose.yaml > "$root/seen-arg-mode"
      fi
      printf 'token is %s here\n' "$(cat private/sealed/NPM_TOKEN)"
    fi
    if [ -f "$root/slow" ]; then printf 'building\n'; exec sleep 30; fi
    previous=
    for arg in "$@"; do
      if [ "$previous" = --metadata-file ] && [ -n "$untagged" ]; then printf '%s\n' '{{"api":{{"containerimage.digest":"sha256:{}"}}}}' > "$arg"
      elif [ "$previous" = --metadata-file ]; then printf '%s\n' '{{"api":{{"containerimage.digest":"sha256:{}","image.name":"example.test/api:built"}}}}' > "$arg"; fi
      previous=$arg
    done
    if [ -f "$root/fail-after-output" ]; then exit 1; fi ;;
  'buildx prune')
    # The first prune after `fail-prune` appears fails.
    if [ -f "$root/fail-prune" ]; then rm "$root/fail-prune"; echo failed-prune >> "$root/cache-log"; exit 1; fi
    echo prune >> "$root/cache-log" ;;
  'volume ls') printf '%s\n' "${{5#name=}}" ;;
  'image rm') printf '%s\n' "$*" >> "$root/released-tags" ;;
  'image inspect') printf '%s\n' '{{"Os":"linux","Architecture":"amd64","Descriptor":{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"sha256:{}"}}}}' ;;
  *) exit 1 ;;
esac
"#,
        root.display(),
        ployz_build::BUILDKIT_IMAGE,
        rustix::process::getuid().as_raw(),
        ployz_build::builder_name(),
        rustix::process::getuid().as_raw(),
        "1".repeat(64),
        "1".repeat(64),
        "1".repeat(64),
        image = ployz_build::BUILDKIT_IMAGE,
        uid = rustix::process::getuid().as_raw(),
        builder = ployz_build::builder_name(),
    );
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn active_cancellation_confirms_cleanup_or_quarantines_uncertain_termination() {
    for uncertain in [false, true] {
        let fixture = Fixture::new().await;
        fs::write(fixture.root.join("slow"), "").unwrap();
        if uncertain {
            fs::write(fixture.root.join("fail-cleanup"), "").unwrap();
        }
        let capture = fixture.capture();
        let client = ployz_connect::connect::connect(
            Path::new("/missing-test-config"),
            Some(fixture.address.as_str()),
            None,
        )
        .await
        .unwrap();
        let cancellation = tokio_util::sync::CancellationToken::new();
        let cancel = cancellation.clone();
        let result = failure(
            ployz_connect::build::execute_remote_images(
                capture,
                &client,
                fixture.machine.id,
                None,
                cancellation,
                None,
                |progress| {
                    if matches!(progress, Progress::Output(_)) {
                        cancel.cancel();
                    }
                },
            )
            .await,
        );
        if uncertain {
            assert!(
                matches!(
                    result,
                    ployz_connect::build::RemoteBuildFailure::Unknown { .. }
                ),
                "{result:?}"
            );
            assert!(
                matches!(Admission::try_acquire_with(&fixture.policy), Err(error) if error.is_unknown())
            );
        } else {
            assert!(
                matches!(result, ployz_connect::build::RemoteBuildFailure::Failed { stage: Stage::Building, message, .. } if message.contains("cancel"))
            );
            assert!(Admission::try_acquire_with(&fixture.policy).is_ok());
        }
    }
}

#[tokio::test]
async fn upload_timeout_stops_before_execution_and_releases_admission() {
    let fixture = Fixture::new().await;
    let mut policy = fixture.policy.clone();
    policy.active_timeout = Duration::from_millis(100);
    let (sender, receiver) = mpsc::channel(2);
    sender
        .send(Ok(remote::encode(&Input::Start(Definition {
            retained_tags: Vec::new(),
            image_contexts: Default::default(),
            targets: vec![ployz_build::Target {
                name: "api".into(),
                platforms: Vec::new(),
            }],
            output: Output::Load,
            no_cache: false,
            pull: false,
        }))
        .unwrap()))
        .await
        .unwrap();
    let mut responses = start(
        fixture.local.clone(),
        ReceiverStream::new(receiver),
        Runner::new(policy, Default::default()).unwrap(),
        ployzd_core::sealed_env::SealingKeyStore::default(),
        ployzd_core::build::Caller::Full,
    );
    assert!(matches!(
        remote::decode::<Event>(&responses.next().await.unwrap().unwrap()).unwrap(),
        Event::Admitted { .. }
    ));
    let terminal = tokio::time::timeout(SETTLES, async {
        loop {
            if let Event::Finished(outcome) =
                remote::decode(&responses.next().await.unwrap().unwrap()).unwrap()
            {
                break outcome;
            }
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        terminal,
        Outcome::Failed {
            stage: Stage::Upload,
            ..
        }
    ));
    assert!(Admission::try_acquire_with(&fixture.policy).is_ok());
    assert!(!fixture.root.join("executed").exists());
}

#[tokio::test]
async fn terminal_failures_preserve_completed_images_and_uncertain_targets() {
    for failed in ["fail-after-output", "fail-cleanup"] {
        let fixture = Fixture::new().await;
        let capture = fixture.capture();
        fs::write(fixture.root.join(failed), "").unwrap();
        let client = ployz_connect::connect::connect(
            Path::new("/missing-test-config"),
            Some(fixture.address.as_str()),
            None,
        )
        .await
        .unwrap();
        let result = failure(
            ployz_connect::build::execute_remote_images(
                capture,
                &client,
                fixture.machine.id,
                None,
                tokio_util::sync::CancellationToken::new(),
                None,
                |_| {},
            )
            .await,
        );
        let work = match result {
            ployz_connect::build::RemoteBuildFailure::Unknown { work, .. }
                if failed == "fail-cleanup" =>
            {
                work
            }
            ployz_connect::build::RemoteBuildFailure::Failed { work, .. }
                if failed != "fail-cleanup" =>
            {
                work
            }
            other @ (ployz_connect::build::RemoteBuildFailure::Failed { .. }
            | ployz_connect::build::RemoteBuildFailure::Unknown { .. }) => {
                panic!("unexpected terminal result: {other:?}")
            }
        };
        assert!(
            matches!(work.0.get("api"), Some(ployz_build::TargetEvidence::Image(image)) if image.reference.ends_with(&"1".repeat(64)))
        );
    }
}

#[tokio::test]
async fn queued_disconnect_cancellation_expiry_and_full_queue_never_upload() {
    const QUEUE_TIMEOUT: Duration = Duration::from_secs(60);
    let fixture = Fixture::with_policy(|policy| {
        policy.queue_capacity = 1;
        policy.queue_timeout = Some(QUEUE_TIMEOUT);
        policy.active_timeout = QUEUE_TIMEOUT * 10;
    })
    .await;
    let (active, mut response) = fixture.request(Output::Load).await;
    let admitted = event(&mut response).await;
    assert!(matches!(admitted, Event::Admitted { .. }), "{admitted:?}");
    for action in ["disconnect", "cancel", "early-upload", "expire"] {
        let (waiting, mut queued) = fixture.request(Output::Load).await;
        let heard = event(&mut queued).await;
        assert!(
            matches!(heard, Event::Progress(Progress::Stage(Stage::Queued))),
            "{heard:?}"
        );
        let (_full, mut rejected) = fixture.request(Output::Load).await;
        assert!(
            matches!(terminal(&mut rejected).await, Outcome::Failed { stage: Stage::Queued, message, work, .. } if message.contains("full") && work.0.get("api") == Some(&ployz_build::TargetEvidence::Unattempted))
        );
        match action {
            "disconnect" => drop(waiting),
            "cancel" => waiting
                .send(remote::encode(&Input::Cancel).unwrap())
                .await
                .unwrap(),
            "early-upload" => waiting
                .send(remote::encode(&Input::Data(vec![1])).unwrap())
                .await
                .unwrap(),
            "expire" => {
                tokio::time::pause();
                tokio::time::advance(QUEUE_TIMEOUT).await;
                tokio::time::resume();
            }
            _ => unreachable!(),
        }
        let Outcome::Failed {
            stage: Stage::Queued,
            message,
            work,
            ..
        } = terminal(&mut queued).await
        else {
            panic!("queued work ran")
        };
        let expected = match action {
            "disconnect" => "disconnected",
            "cancel" => "cancelled",
            "early-upload" => "before admission",
            "expire" => "expired",
            _ => unreachable!(),
        };
        assert!(message.contains(expected), "{message}");
        assert_eq!(
            work.0.get("api"),
            Some(&ployz_build::TargetEvidence::Unattempted)
        );
        assert!(!fixture.root.join("executed").exists());
    }
    drop(active);
    let _ = terminal(&mut response).await;
}

#[tokio::test]
async fn captured_client_cancels_in_queue_without_uploading() {
    let fixture = Fixture::new().await;
    let (_active, mut response) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut response).await, Event::Admitted { .. }));
    let capture = fixture.capture();
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let cancellation = tokio_util::sync::CancellationToken::new();
    let result = failure(
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            fixture.machine.id,
            None,
            cancellation.clone(),
            None,
            |event| {
                if matches!(event, Progress::Stage(Stage::Queued)) {
                    cancellation.cancel();
                }
                assert!(!matches!(event, Progress::Stage(Stage::Upload)));
            },
        )
        .await,
    );
    assert!(
        matches!(result, ployz_connect::build::RemoteBuildFailure::Failed { stage: Stage::Queued, message, .. } if message.contains("cancelled"))
    );
    assert!(!fixture.root.join("executed").exists());
}

#[tokio::test]
async fn client_waits_past_connection_deadline_and_uploads_only_after_admission() {
    let fixture = Fixture::new().await;
    let (active, mut response) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut response).await, Event::Admitted { .. }));
    let capture = fixture.capture();
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let (waiting, mut observed) = mpsc::channel(1);
    let selected = fixture.machine.id;
    let execution = tokio::spawn(async move {
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            selected,
            None,
            Default::default(),
            None,
            |event| {
                if matches!(event, Progress::Stage(Stage::Queued)) {
                    waiting.try_send(()).unwrap();
                }
            },
        )
        .await
    });
    observed.recv().await.unwrap();
    // Only the queue wait runs on paused time; the upload and fake docker after it are real IO.
    // The active build holds a blocking task, which stops auto-advance, so the clock steps by hand.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::time::resume();
    // An early upload crosses a blocking task, gRPC, and a server-side write on other threads.
    let upload = fixture.root.join("build-upload/source");
    ployz_testkit::hold_for(
        Duration::from_secs(1),
        "the queued client kept waiting without uploading",
        async || {
            if execution.is_finished() {
                Err("client abandoned the configured queue wait")
            } else if upload.exists() {
                Err("queued capture uploaded early")
            } else {
                Ok(())
            }
        },
    )
    .await
    .unwrap();
    drop(active);
    let _ = terminal(&mut response).await;
    assert_eq!(execution.await.unwrap().unwrap().len(), 1);
}

#[tokio::test]
async fn host_configuration_and_cache_clearing_share_remote_admission() {
    let fixture = Fixture::new().await;
    fs::write(&fixture.policy.configuration_file, "cpu_cores: -1").unwrap();
    let (_request, mut response) = fixture.request(Output::Validate).await;
    assert!(matches!(terminal(&mut response).await,
        Outcome::Failed { stage: Stage::Admission, message, .. } if message.contains("cpu_cores")));

    fs::write(&fixture.policy.configuration_file, "cpu_cores: 0.5").unwrap();
    let (request, mut response) = fixture.request(Output::Validate).await;
    assert!(matches!(event(&mut response).await, Event::Admitted { .. }));
    assert!(matches!(
        ployz_build::clear_cache(&fixture.policy),
        Err(BuildError::Busy)
    ));
    assert!(matches!(
        Admission::try_acquire_with(&fixture.policy),
        Err(BuildError::Busy)
    ));
    drop(request);
    assert!(matches!(
        terminal(&mut response).await,
        Outcome::Failed {
            stage: Stage::Upload,
            ..
        }
    ));
    assert!(Admission::try_acquire_with(&fixture.policy).is_ok());
}

#[tokio::test]
async fn dropping_completed_build_releases_only_its_temporary_tags() {
    for stopping in [false, true] {
        let fixture = Fixture::new().await;
        let client = ployz_connect::connect::connect(
            Path::new("/missing-test-config"),
            Some(fixture.address.as_str()),
            None,
        )
        .await
        .unwrap();
        let images = ployz_connect::build::execute_remote_images(
            fixture.capture(),
            &client,
            fixture.machine.id,
            None,
            tokio_util::sync::CancellationToken::new(),
            None,
            |_| {},
        )
        .await
        .unwrap();
        let next = tokio::time::timeout(
            SETTLES,
            ployz_connect::build::execute_remote_images(
                fixture.capture(),
                &client,
                fixture.machine.id,
                None,
                tokio_util::sync::CancellationToken::new(),
                None,
                |_| {},
            ),
        )
        .await
        .expect("image retention held queue admission")
        .unwrap();
        assert!(!fixture.root.join("released-tags").exists());
        drop(next);
        if stopping {
            fixture.shutdown.cancel();
        } else {
            drop(images);
        }
        until_fake_docker(SETTLES, || {
            fs::read_to_string(fixture.root.join("released-tags"))
                .unwrap_or_default()
                .lines()
                .count()
                >= 2
        })
        .await
        .expect("completed Build leaked its retention tag");
        let released = fs::read_to_string(fixture.root.join("released-tags")).unwrap();
        assert!(released.contains(":ployz-build-"), "{released}");
        assert!(!released.contains("example.test/api:built"), "{released}");
    }
}

#[tokio::test]
async fn a_sealed_value_opens_into_a_private_file_and_never_into_the_output() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
    let capture = fixture.capture_with(Some(&cluster));
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let output = Mutex::new(Vec::new());
    let built = ployz_connect::build::execute_remote_images(
        capture,
        &client,
        fixture.machine.id,
        None,
        tokio_util::sync::CancellationToken::new(),
        None,
        |progress| {
            if let Progress::Output(bytes) = progress {
                output.lock().unwrap().extend(bytes);
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(built.len(), 1);
    assert_eq!(
        fs::read_to_string(fixture.root.join("seen-arg")).unwrap(),
        OPENED_TOKEN
    );
    assert_eq!(
        fs::read_to_string(fixture.root.join("seen-arg-mode"))
            .unwrap()
            .trim(),
        "600"
    );
    let args = fs::read_to_string(fixture.root.join("bake-args")).unwrap();
    assert_eq!(
        fs::read_to_string(fixture.root.join("metadata-provenance")).unwrap(),
        "disabled"
    );
    assert!(args.contains("args.compose.yaml"));
    assert!(!args.contains(OPENED_TOKEN));
    assert_eq!(
        fs::read_to_string(fixture.root.join("seen-secret")).unwrap(),
        OPENED_TOKEN
    );
    assert_eq!(
        fs::read_to_string(fixture.root.join("seen-mode"))
            .unwrap()
            .trim(),
        "600"
    );
    let output = String::from_utf8(output.into_inner().unwrap()).unwrap();
    assert!(
        output.contains("token is [secret NPM_TOKEN] here"),
        "{output}"
    );
    assert!(!output.contains(OPENED_TOKEN), "{output}");
    let mut leftovers = Vec::new();
    files_named(&fixture.root, "NPM_TOKEN", &mut leftovers);
    files_named(&fixture.root, "args.compose.yaml", &mut leftovers);
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn a_sealed_value_read_only_by_mount_builds_with_no_arg_override() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
    let capture = fixture.capture_from(
        Some(&cluster),
        "FROM scratch\nRUN --mount=type=secret,id=NPM_TOKEN true\nCOPY payload /payload\n",
    );
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    ployz_connect::build::execute_remote_images(
        capture,
        &client,
        fixture.machine.id,
        None,
        tokio_util::sync::CancellationToken::new(),
        None,
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(fixture.root.join("seen-secret")).unwrap(),
        OPENED_TOKEN
    );
    assert!(!fixture.root.join("seen-arg").exists());
    assert!(
        !fs::read_to_string(fixture.root.join("bake-args"))
            .unwrap()
            .contains("args.compose.yaml")
    );
    assert_eq!(
        fs::read_to_string(fixture.root.join("metadata-provenance")).unwrap(),
        ""
    );
}

#[tokio::test]
async fn a_failed_sealed_arg_build_removes_its_private_override() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
    fs::write(fixture.root.join("fail-after-output"), "").unwrap();
    let capture = fixture.capture_with(Some(&cluster));
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let result = failure(
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            fixture.machine.id,
            None,
            tokio_util::sync::CancellationToken::new(),
            None,
            |_| {},
        )
        .await,
    );
    assert!(matches!(
        result,
        ployz_connect::build::RemoteBuildFailure::Failed {
            stage: Stage::Building,
            ..
        }
    ));
    assert_eq!(
        fs::read_to_string(fixture.root.join("seen-arg")).unwrap(),
        OPENED_TOKEN
    );
    let mut leftovers = Vec::new();
    files_named(&fixture.root, "NPM_TOKEN", &mut leftovers);
    files_named(&fixture.root, "args.compose.yaml", &mut leftovers);
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn a_cancelled_sealed_build_leaves_no_opened_file_even_in_a_retained_root() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    for uncertain in [false, true] {
        let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
        fs::write(fixture.root.join("slow"), "").unwrap();
        if uncertain {
            fs::write(fixture.root.join("fail-cleanup"), "").unwrap();
        }
        let capture = fixture.capture_with(Some(&cluster));
        let client = ployz_connect::connect::connect(
            Path::new("/missing-test-config"),
            Some(fixture.address.as_str()),
            None,
        )
        .await
        .unwrap();
        let cancellation = tokio_util::sync::CancellationToken::new();
        let cancel = cancellation.clone();
        let result = failure(
            ployz_connect::build::execute_remote_images(
                capture,
                &client,
                fixture.machine.id,
                None,
                cancellation,
                None,
                |progress| {
                    if matches!(progress, Progress::Output(_)) {
                        cancel.cancel();
                    }
                },
            )
            .await,
        );
        assert_eq!(
            fs::read_to_string(fixture.root.join("seen-secret")).unwrap(),
            OPENED_TOKEN
        );
        let upload_root = fixture.policy.state_directory.join("build-upload");
        if uncertain {
            assert!(
                matches!(
                    result,
                    ployz_connect::build::RemoteBuildFailure::Unknown { .. }
                ),
                "{result:?}"
            );
            assert!(upload_root.is_dir(), "an uncertain upload root is retained");
        } else {
            assert!(
                matches!(
                    result,
                    ployz_connect::build::RemoteBuildFailure::Failed {
                        stage: Stage::Building,
                        ..
                    }
                ),
                "{result:?}"
            );
            assert!(!upload_root.exists());
        }
        let mut leftovers = Vec::new();
        files_named(&fixture.root, "NPM_TOKEN", &mut leftovers);
        files_named(&fixture.root, "args.compose.yaml", &mut leftovers);
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}

fn files_named(root: &Path, name: &str, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_named(&path, name, found);
        } else if entry.file_name() == name {
            found.push(path);
        }
    }
}

/// A Device whose key also holds Cloud's slot starts a Build carrying a Sealed value and is
/// removed once the Build was admitted, before its upload ends: the Build opens nothing and
/// runs nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_whose_device_goes_before_its_upload_ends_opens_no_sealed_value() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
    let (device, address) = fixture.device_in_two_slots().await;
    let capture = fixture.capture_with(Some(&cluster));
    let client =
        ployz_connect::connect::connect(Path::new("/missing-test-config"), Some(&address), None)
            .await
            .unwrap();
    let (admitted, uploading) = std::sync::mpsc::channel::<()>();
    let (removed, removal) = std::sync::mpsc::channel::<()>();
    let paused = std::sync::atomic::AtomicBool::new(false);
    // Its own task: the client's progress callback blocks the task the client runs on.
    let remove = tokio::spawn({
        let local = fixture.local.clone();
        async move {
            tokio::task::spawn_blocking(move || uploading.recv().unwrap())
                .await
                .unwrap();
            local
                .on_local_socket()
                .set_device(ployz_core::SetDeviceRequest::Remove {
                    code: device.code(),
                })
                .await
                .unwrap();
            removed.send(()).unwrap();
        }
    });
    let result = ployz_connect::build::execute_remote_images(
        capture,
        &client,
        fixture.machine.id,
        None,
        Default::default(),
        None,
        |progress| {
            // The client reports the upload stage once admitted, before it uploads.
            if matches!(progress, Progress::Stage(Stage::Upload))
                && !paused.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                admitted.send(()).unwrap();
                removal.recv().unwrap();
            }
        },
    )
    .await;
    remove.await.unwrap();
    assert!(result.is_err(), "the Build went on for its removed Device");
    assert!(!fixture.root.join("executed").exists());
    assert!(!fixture.root.join("seen-secret").exists());
    let mut leftovers = Vec::new();
    files_named(&fixture.root, "NPM_TOKEN", &mut leftovers);
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// A Device whose key also holds Cloud's slot is removed while its Build runs: the Build has
/// stopped, and the values it opened are gone, by the time `device rm` returns.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_build_whose_device_goes_has_stopped_when_its_removal_returns() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
    let (device, address) = fixture.device_in_two_slots().await;
    let capture = fixture.capture_with(Some(&cluster));
    let client =
        ployz_connect::connect::connect(Path::new("/missing-test-config"), Some(&address), None)
            .await
            .unwrap();
    // The execution thread waits, once the Build said it stopped, until the removal is
    // looked at: what the removal's caller sees can't depend on that thread's pace.
    let (looked, returning) = std::sync::mpsc::channel::<()>();
    let returning = std::sync::Mutex::new(returning);
    *fixture.service.builds.returning.lock().unwrap() = Some(std::sync::Arc::new(move || {
        let _ = returning.lock().unwrap().recv();
    }));
    fs::write(fixture.root.join("hold-build"), "").unwrap();
    let remove = async {
        until_fake_docker(SETTLES, || fixture.root.join("executed").exists())
            .await
            .unwrap();
        fixture.remove(device).await;
        let building = *fixture.building.borrow();
        let mut opened = Vec::new();
        files_named(&fixture.root, "NPM_TOKEN", &mut opened);
        fs::remove_file(fixture.root.join("hold-build")).unwrap();
        looked.send(()).unwrap();
        (building, opened)
    };
    let (result, (building, opened)) = tokio::join!(
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            fixture.machine.id,
            None,
            Default::default(),
            None,
            |_| {}
        ),
        remove,
    );
    assert!(
        !building,
        "the Build still ran once its Device's removal returned"
    );
    assert!(opened.is_empty(), "{opened:?}");
    assert!(result.is_err(), "the Build went on for its removed Device");
}

/// A Device whose key also holds Cloud's slot queues a Build behind another and is removed:
/// the queued Build ends before `device rm` returns, without waiting for a build slot.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_build_ends_with_its_device() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
    let (device, address) = fixture.device_in_two_slots().await;
    let (_active, mut response) = fixture.request(Output::Load).await;
    assert!(matches!(event(&mut response).await, Event::Admitted { .. }));
    let capture = fixture.capture_with(Some(&cluster));
    let client =
        ployz_connect::connect::connect(Path::new("/missing-test-config"), Some(&address), None)
            .await
            .unwrap();
    let (queued, mut waiting) = mpsc::channel(1);
    let selected = fixture.machine.id;
    let execution = tokio::spawn(async move {
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            selected,
            None,
            Default::default(),
            None,
            |event| {
                if matches!(event, Progress::Stage(Stage::Queued)) {
                    queued.try_send(()).unwrap();
                }
            },
        )
        .await
    });
    waiting.recv().await.unwrap();

    fixture.remove(device).await;

    let result = tokio::time::timeout(SETTLES, execution)
        .await
        .expect("the queued Build waited for a slot once its Device's removal returned")
        .unwrap();
    assert!(
        matches!(failure(result), ployz_connect::build::RemoteBuildFailure::Failed { stage: Stage::Queued, message, .. } if message.contains("no longer has Full access"))
    );
    assert!(!fixture.root.join("executed").exists());
}

/// A Device whose key also holds Cloud's slot is removed while its Build runs, and the
/// builder doesn't confirm it stopped. `device rm` says so rather than that the Build
/// stopped, and the Build holds no opened value.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_says_when_a_build_cannot_confirm_it_stopped() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
    let (device, address) = fixture.device_in_two_slots().await;
    let capture = fixture.capture_with(Some(&cluster));
    let client =
        ployz_connect::connect::connect(Path::new("/missing-test-config"), Some(&address), None)
            .await
            .unwrap();
    fs::write(fixture.root.join("hold-build"), "").unwrap();
    fs::write(fixture.root.join("fail-cleanup"), "").unwrap();
    let remove = async {
        until_fake_docker(SETTLES, || fixture.root.join("executed").exists())
            .await
            .unwrap();
        let removed = fixture
            .local
            .clone()
            .on_local_socket()
            .set_device(ployz_core::SetDeviceRequest::Remove {
                code: device.code(),
            })
            .await;
        let mut opened = Vec::new();
        files_named(&fixture.root, "NPM_TOKEN", &mut opened);
        fs::remove_file(fixture.root.join("hold-build")).unwrap();
        (removed, opened)
    };
    let (result, (removed, opened)) = tokio::join!(
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            fixture.machine.id,
            None,
            Default::default(),
            None,
            |_| {}
        ),
        remove,
    );
    let Err(ployzd_core::machine::LocalMachineError::WorkNotStopped(unstopped)) = removed else {
        panic!("the removal said the Build stopped without knowing: {removed:?}");
    };
    assert_eq!(unstopped.works(), [ployzd_core::machine::Work::Build]);
    assert!(opened.is_empty(), "{opened:?}");
    assert!(matches!(
        failure(result),
        ployz_connect::build::RemoteBuildFailure::Unknown { .. }
    ));
}

/// A Device whose key also holds Cloud's slot runs a Build the builder doesn't confirm
/// stopped, before anyone removes the Device. Removing the Device later says so, and so does
/// the next key change, until one finds the Build's slot clear.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_that_ended_unconfirmed_before_its_removal_stays_reported_until_confirmed() {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let fixture = Fixture::with(|_| {}, Some(cluster.dir.0.clone())).await;
    let (device, address) = fixture.device_in_two_slots().await;
    let capture = fixture.capture_with(Some(&cluster));
    let client =
        ployz_connect::connect::connect(Path::new("/missing-test-config"), Some(&address), None)
            .await
            .unwrap();
    fs::write(fixture.root.join("fail-cleanup"), "").unwrap();
    let result = ployz_connect::build::execute_remote_images(
        capture,
        &client,
        fixture.machine.id,
        None,
        Default::default(),
        None,
        |_| {},
    )
    .await;
    assert!(matches!(
        failure(result),
        ployz_connect::build::RemoteBuildFailure::Unknown { .. }
    ));

    let removed = fixture
        .local
        .clone()
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await;
    let Err(ployzd_core::machine::LocalMachineError::WorkNotStopped(unstopped)) = removed else {
        panic!("the removal said an unconfirmed Build stopped: {removed:?}");
    };
    assert_eq!(unstopped.works(), [ployzd_core::machine::Work::Build]);

    fs::remove_file(fixture.root.join("fail-cleanup")).unwrap();
    fixture
        .local
        .clone()
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Approve {
            key: ployz_core::DeviceKey::from(
                ployz_core::authority::Signer::from_seed(&[11; 32]).public(),
            ),
        })
        .await
        .expect("the next key change found the Build's slot clear");
}

#[tokio::test]
async fn a_sealed_value_this_machine_cannot_open_fails_closed_before_docker() {
    let sealed_by = ployzd_core::sealed_env::test_support::Cluster::new();
    let other_key = ployzd_core::sealed_env::test_support::Cluster::new();
    for key_dir in [None, Some(other_key.dir.0.clone())] {
        let fixture = Fixture::with(|_| {}, key_dir).await;
        let capture = fixture.capture_with(Some(&sealed_by));
        let client = ployz_connect::connect::connect(
            Path::new("/missing-test-config"),
            Some(fixture.address.as_str()),
            None,
        )
        .await
        .unwrap();
        let result = failure(
            ployz_connect::build::execute_remote_images(
                capture,
                &client,
                fixture.machine.id,
                None,
                tokio_util::sync::CancellationToken::new(),
                None,
                |_| {},
            )
            .await,
        );
        let ployz_connect::build::RemoteBuildFailure::Failed { stage, message, .. } = result else {
            panic!("{result:?}");
        };
        assert_eq!(stage, Stage::Preparation);
        assert!(
            message.contains("NPM_TOKEN") || message.contains("Sealing Key"),
            "{message}"
        );
        assert!(!message.contains(OPENED_TOKEN), "{message}");
        assert!(!fixture.root.join("executed").exists());
        assert!(!fixture.root.join("seen-secret").exists());
    }
}

/// Startup cleanup that takes long is a queue wait: the client hears Queued
/// within its initial deadline, and the Build runs once cleanup ends.
#[tokio::test]
async fn a_build_queues_behind_startup_cleanup_and_then_runs() {
    let fixture = Fixture::new().await;
    // Two abandoned workers, each taking 11s to stop.
    let builder = ployz_build::builder_name();
    let workers = [
        format!("buildx_buildkit_{builder}0"),
        format!("buildx_buildkit_{builder}-10"),
    ];
    fs::write(fixture.root.join("workers"), workers.join("\n")).unwrap();
    fs::write(fixture.root.join(format!("{builder}-1.lock")), "").unwrap();
    fs::write(fixture.root.join("slow-stop"), "").unwrap();
    fixture.service.builds.clean_up_abandoned();

    let capture = fixture.capture();
    let client = ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap();
    let (waiting, mut observed) = mpsc::channel(1);
    let selected = fixture.machine.id;
    let execution = tokio::spawn(async move {
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            selected,
            None,
            Default::default(),
            None,
            |event| {
                if matches!(event, Progress::Stage(Stage::Queued)) {
                    waiting.try_send(()).unwrap();
                }
            },
        )
        .await
    });
    assert!(
        observed.recv().await.is_some(),
        "the client never heard Queued: {:?}",
        execution.await.unwrap().err()
    );
    fs::remove_file(fixture.root.join("slow-stop")).unwrap();
    let result = execution.await.unwrap();
    assert!(result.is_ok(), "{:?}", result.err());
}

/// However startup cleanup ends, a failure or a panic, later Builds are
/// admitted on the slots it did not leave quarantined.
#[tokio::test]
async fn builds_go_on_after_startup_cleanup_fails_or_panics() {
    for panics in [false, true] {
        let fixture = Fixture::new().await;
        if panics {
            fixture
                .service
                .builds
                .clean_up_with(|_| panic!("startup cleanup panicked"));
        } else {
            // Slot 0's abandoned worker won't stop, so cleanup fails and
            // leaves slot 0 quarantined; a Build takes slot 1.
            let worker = format!("buildx_buildkit_{}0", ployz_build::builder_name());
            fs::write(fixture.root.join("workers"), worker).unwrap();
            fs::write(fixture.root.join("fail-stop"), "").unwrap();
            fixture
                .local
                .update_machine(
                    serde_json::from_value(serde_json::json!({
                        "update": {"build_concurrency": {"action": "set", "value": 2}}
                    }))
                    .unwrap(),
                )
                .await
                .unwrap();
            fixture.service.builds.clean_up_abandoned();
        }
        let (_sender, mut response) = fixture.request(Output::Load).await;
        let admitted = tokio::time::timeout(SETTLES, async {
            loop {
                match event(&mut response).await {
                    Event::Admitted { .. } => return,
                    Event::Progress(_) => {}
                    other => panic!("{other:?}"),
                }
            }
        })
        .await;
        assert!(admitted.is_ok(), "no Build was admitted (panics: {panics})");
    }
}

/// Slot 0's Build died and left its worker, which stops only once the test
/// removes `hold-stop`: the next admission recovers the slot.
fn abandon_slot_zero(root: &Path) {
    let builder = ployz_build::builder_name();
    fs::write(root.join("workers"), format!("buildx_buildkit_{builder}0")).unwrap();
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    fs::write(
        root.join(format!("{builder}.lock")),
        format!("termination unconfirmed\nboot {}\n", boot.trim()),
    )
    .unwrap();
    fs::write(root.join("hold-stop"), "").unwrap();
}

async fn set_concurrency(fixture: &Fixture, value: u8) {
    fixture
        .local
        .update_machine(
            serde_json::from_value(serde_json::json!({
                "update": {"build_concurrency": {"action": "set", "value": value}}
            }))
            .unwrap(),
        )
        .await
        .unwrap();
}

async fn client(fixture: &Fixture) -> ployz_connect::connect::Client {
    ployz_connect::connect::connect(
        Path::new("/missing-test-config"),
        Some(fixture.address.as_str()),
        None,
    )
    .await
    .unwrap()
}

/// An admission that recovers a slot waits for Docker outside the gate: a
/// Build beside it is admitted and finishes while the worker still stops, and
/// the recovering Build's client leaving frees the Machine.
#[tokio::test]
async fn an_admission_recovering_a_slot_queues_and_holds_no_one_else_back() {
    let fixture = Fixture::new().await;
    set_concurrency(&fixture, 2).await;
    abandon_slot_zero(&fixture.root);

    let (recovering, mut recovering_response) = fixture.request(Output::Load).await;
    let queued = event(&mut recovering_response).await;
    assert!(
        matches!(queued, Event::Progress(Progress::Stage(Stage::Queued))),
        "{queued:?}"
    );
    let started = until_fake_docker(SETTLES, || fixture.root.join("stop-started").exists()).await;
    assert!(started.is_ok(), "the recovery never stopped the worker");
    // The worker stops only after this Build ends: held across the stop, the
    // gate would leave it waiting here until the timeout.
    let capture = fixture.capture();
    let client = client(&fixture).await;
    let result = tokio::time::timeout(
        SETTLES,
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            fixture.machine.id,
            None,
            Default::default(),
            None,
            |_| {},
        ),
    )
    .await
    .expect("the Build beside the recovery never finished");
    assert!(result.is_ok(), "{:?}", result.err());
    assert!(
        !fixture.root.join("stop-ended").exists(),
        "the Build finished only after the worker stopped"
    );
    drop(result);

    drop((recovering, recovering_response));
    let freed = until_fake_docker(SETTLES, || {
        fixture
            .local
            .owner()
            .mutation_gate()
            .try_installation()
            .is_ok()
    })
    .await;
    assert!(freed.is_ok(), "the left Build still holds the Machine");
    fs::remove_file(fixture.root.join("hold-stop")).unwrap();
}

/// A slot whose recovery outlives the request that started it is about to be
/// free, not busy: the next Build is queued, then runs once the worker stops.
#[tokio::test]
async fn a_build_waits_for_a_recovery_its_requester_left() {
    let fixture = Fixture::new().await;
    abandon_slot_zero(&fixture.root);
    let (left, mut left_response) = fixture.request(Output::Load).await;
    assert!(matches!(
        event(&mut left_response).await,
        Event::Progress(Progress::Stage(Stage::Queued))
    ));
    let started = until_fake_docker(SETTLES, || fixture.root.join("stop-started").exists()).await;
    assert!(started.is_ok(), "the recovery never stopped the worker");
    drop((left, left_response));

    let capture = fixture.capture();
    let client = client(&fixture).await;
    let (queued, mut heard) = mpsc::channel(1);
    let selected = fixture.machine.id;
    let execution = tokio::spawn(async move {
        ployz_connect::build::execute_remote_images(
            capture,
            &client,
            selected,
            None,
            Default::default(),
            None,
            |event| {
                if matches!(event, Progress::Stage(Stage::Queued)) {
                    queued.try_send(()).unwrap();
                }
            },
        )
        .await
    });
    assert!(
        heard.recv().await.is_some(),
        "the next Build was not queued: {:?}",
        execution.await.unwrap().err()
    );
    fs::remove_file(fixture.root.join("hold-stop")).unwrap();
    let result = execution.await.unwrap();
    assert!(result.is_ok(), "{:?}", result.err());
}

/// One queue deadline covers a request's whole wait for admission, a slot's
/// recovery included.
#[tokio::test]
async fn the_queue_timeout_covers_a_recovery_wait() {
    let queue_timeout = Duration::from_secs(60);
    let fixture = Fixture::with_policy(|policy| {
        policy.queue_timeout = Some(queue_timeout);
    })
    .await;
    abandon_slot_zero(&fixture.root);
    let (_sender, mut response) = fixture.request(Output::Load).await;
    let queued = event(&mut response).await;
    assert!(
        matches!(queued, Event::Progress(Progress::Stage(Stage::Queued))),
        "{queued:?}"
    );
    // Paused only once the request waits: while paused, the runtime idling on socket IO
    // would jump the clock past the deadline before the request had queued.
    tokio::time::pause();
    tokio::time::advance(queue_timeout).await;
    tokio::time::resume();
    let outcome = terminal(&mut response).await;
    assert!(
        !fixture.root.join("stop-ended").exists(),
        "the queue timeout waited for the recovery to end"
    );
    assert!(
        matches!(&outcome, Outcome::Failed { stage: Stage::Queued, message, .. } if message.contains("queue timeout expired")),
        "{outcome:?}"
    );
    fs::remove_file(fixture.root.join("hold-stop")).unwrap();
}
