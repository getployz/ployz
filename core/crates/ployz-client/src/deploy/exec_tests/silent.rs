use super::*;
use ployz_core::{
    AnswerWhen, ImageIngestDestination, ImageIngestOpened, ImageSummary, Machine, MachineImages,
    MachineList, MachineName, MachineObservation, OpaquePayload, RpcRequestBody, RpcResponse,
    RunRotation, ServiceMode, WireGuardPublicKey,
};
use tonic::{Request, Response, Status};

#[derive(Clone, Copy, PartialEq)]
enum Silent {
    /// The source never answers the open of its image ingest.
    Ingest,
    /// The destination never answers its peer pull.
    PeerPull,
    /// The destination never answers its registry pull.
    RegistryPull,
    ClusterDown,
    NeverSettles,
}

pub(super) fn holder(hex: char) -> Machine {
    Machine {
        id: machine(hex),
        name: MachineName::parse(format!("machine-{hex}")).unwrap(),
        subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
            .parse()
            .unwrap(),
        public_key: WireGuardPublicKey([hex as u8; 32]),
        waypost_key: ployz_core::WaypostPublicKey([8; 32]),
        public_ip: None,
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        advertised_endpoints: Vec::new(),
        runtime: ployz_core::MachineRuntime {
            architecture: "x86_64".into(),
            ..Default::default()
        },
        join_approval: None,
        build_concurrency: None,
    }
}

fn images(image: &str, held: bool) -> MachineImages {
    MachineImages {
        containerd_store: true,
        images: held
            .then(|| ImageSummary {
                id: format!("sha256:{}", "4".repeat(64)),
                repo_tags: vec![image.into()],
                created: 0,
                size: 1,
                containers: 0,
                platforms: vec!["linux/amd64".into()],
                last_tagged: None,
            })
            .into_iter()
            .collect(),
        docker_root: None,
    }
}

async fn destination_and_holder(image: &'static str, silent: Silent) -> Client {
    // The client enters the destination over SSH: a tag is copied from a peer only there.
    // It holds a route to the holder.
    crate::connect::test_support::fleet_client(
        crate::context::Connection::ssh(
            crate::context::SshDestination::parse("root@203.0.113.7").unwrap(),
        ),
        &[machine('1'), machine('2')],
        move |target: MachineId, rpc: Request<OpaquePayload>| async move {
            #[expect(
                clippy::wildcard_enum_match_arm,
                reason = "the fixture answers only what an image pull and a start send"
            )]
            let response = match rpc.into_inner().decode_request().unwrap().body {
                RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                    enrollment: None,
                    machines: ['1', '2']
                        .map(|hex| MachineObservation::new(holder(hex), MembershipObservation::Up))
                        .into(),
                }),
                RpcRequestBody::InspectContainer(ask) => {
                    assert_eq!(target, machine('2'));
                    RpcResponse::from(ployz_core::ContainerDetails {
                        container: observation(&target, &ask.container_id, running()),
                        environment: None,
                        image_id: Some(format!("sha256:{}", "4".repeat(64))),
                        last_check: None,
                        run: None,
                        last_exit_code: None,
                        leaving: false,
                    })
                }
                RpcRequestBody::ListImages(_) => {
                    RpcResponse::from(images(image, target == machine('2')))
                }
                RpcRequestBody::EnsureImageIngest(_) if silent == Silent::Ingest => {
                    return std::future::pending().await;
                }
                RpcRequestBody::EnsureImageIngest(_) => RpcResponse::from(ImageIngestOpened {
                    destination: ImageIngestDestination {
                        management_address: holder('2').management_address(),
                        port: ployz_core::UNREGISTRY_PORT,
                    },
                }),
                RpcRequestBody::AwaitPeerPullSent(_) => {
                    return Err(Status::unimplemented("an older daemon"));
                }
                RpcRequestBody::PullImageFromMachine(_) if silent == Silent::PeerPull => {
                    return std::future::pending().await;
                }
                RpcRequestBody::PullImage(_) if silent == Silent::RegistryPull => {
                    return std::future::pending().await;
                }
                RpcRequestBody::PullImage(asked)
                    if asked.policy == ployz_core::PullPolicy::Never =>
                {
                    RpcResponse::from(ployz_core::ImagePulled::default())
                }
                RpcRequestBody::PullImage(_) if silent == Silent::ClusterDown => {
                    return Err(Status::unavailable("Cluster is not available"));
                }
                RpcRequestBody::ListContainers(_) | RpcRequestBody::EnsureContainer(_)
                    if silent == Silent::NeverSettles =>
                {
                    return std::future::pending().await;
                }
                other => panic!("unexpected request: {other:?}"),
            };
            Ok(Response::new(response.encode().unwrap()))
        },
    )
    .await
}

fn silence(machine_id: MachineId, transport: &str) -> String {
    format!("Machine {machine_id} did not answer: {transport}")
}

/// Longer than any wait a silent Machine may cost an image step.
const NEVER: std::time::Duration = std::time::Duration::from_secs(3600);

async fn peer_step(silent: Silent) -> RpcError {
    let image = "alpine:3.23.3";
    let client = destination_and_holder(image, silent).await;
    tokio::time::timeout(
        NEVER,
        crate::image::ensure_cluster_image(
            &client,
            &crate::image::ImageHolders::default(),
            &machine('1'),
            image,
            ployz_core::PullPolicy::Missing,
        ),
    )
    .await
    .expect("a silent Machine ends the peer step")
    .unwrap_err()
}

#[tokio::test(start_paused = true)]
async fn an_sdk_copy_names_the_unanswered_source_or_destination() {
    for (silent, id) in [
        (Silent::Ingest, machine('2')),
        (Silent::PeerPull, machine('1')),
    ] {
        let client = destination_and_holder("alpine:3.23.3", silent).await;
        let error = crate::sdk::Session::connected(client)
            .copy_container_image(
                machine('2').as_str(),
                &container('a').to_string(),
                machine('1').as_str(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::Unavailable, "{error:?}");
        assert_eq!(
            error.details.get("machine_id"),
            Some(&serde_json::json!(id)),
            "{error:?}"
        );
        assert!(error.message.contains(id.as_str()), "{error:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_peer_that_never_opens_ingest_is_named() {
    let error = peer_step(Silent::Ingest).await;

    assert_eq!(error.code, RpcErrorCode::Unavailable, "{error:?}");
    assert_eq!(
        error.details.get("machine_id"),
        Some(&serde_json::json!(machine('2'))),
        "{error:?}"
    );
    assert_eq!(
        error.message,
        silence(machine('2'), "target Machine RPC timed out")
    );
}

#[tokio::test(start_paused = true)]
async fn a_destination_silent_during_a_peer_pull_is_named() {
    let error = peer_step(Silent::PeerPull).await;

    assert_eq!(error.code, RpcErrorCode::Unavailable, "{error:?}");
    assert_eq!(
        error.details.get("machine_id"),
        Some(&serde_json::json!(machine('1'))),
        "{error:?}"
    );
    assert_eq!(
        error.message,
        format!("Machine {} stopped making progress", machine('1'))
    );
}

#[tokio::test(start_paused = true)]
async fn a_destination_silent_during_its_registry_pull_is_named() {
    let client = destination_and_holder("alpine:3.23.3", Silent::RegistryPull).await;
    let mut service = spec(None, None, None);
    service.container.pull_policy = ployz_core::PullPolicy::Always;

    let error = tokio::time::timeout(
        NEVER,
        DeployOperations::ensure_image(
            &client,
            &machine('1'),
            &service,
            None,
            &crate::image::ImageHolders::default(),
        ),
    )
    .await
    .expect("a silent destination ends its registry pull")
    .unwrap_err();

    assert_eq!(error.code, RpcErrorCode::Unavailable, "{error:?}");
    assert_eq!(
        error.details.get("machine_id"),
        Some(&serde_json::json!(machine('1'))),
        "{error:?}"
    );
    assert_eq!(
        error.message,
        format!("Machine {} stopped making progress", machine('1'))
    );
}

#[tokio::test(start_paused = true)]
async fn a_destination_that_answers_unavailable_keeps_its_words() {
    let client = destination_and_holder("alpine:3.23.3", Silent::ClusterDown).await;
    let mut service = spec(None, None, None);
    service.container.pull_policy = ployz_core::PullPolicy::Always;

    let error = DeployOperations::ensure_image(
        &client,
        &machine('1'),
        &service,
        None,
        &crate::image::ImageHolders::default(),
    )
    .await
    .unwrap_err();

    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(error.message, "Cluster is not available");
}

#[tokio::test(start_paused = true)]
async fn a_machine_that_never_settles_a_container_is_named() {
    let client = destination_and_holder("alpine:3.23.3", Silent::NeverSettles).await;

    let error = CopyLifecycle::ensure_container(
        &client,
        &machine('1'),
        ContainerWant::Running {
            container: RunTarget::Existing(ContainerLocator::Id(container('a'))),
            rotation: RunRotation::Pending,
            run: None,
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(
        error.message,
        format!("Machine {} stopped making progress", machine('1'))
    );
}

#[tokio::test(start_paused = true)]
async fn a_machine_silent_while_a_global_start_checks_its_slot_is_named() {
    let client = destination_and_holder("alpine:3.23.3", Silent::NeverSettles).await;
    let mut global = spec(None, None, None);
    global.mode = ServiceMode::Global;

    let error = CopyLifecycle::ensure_container(
        &client,
        &machine('1'),
        ContainerWant::Running {
            container: RunTarget::New(NewContainer {
                r#gen: ployz_core::Gen::FIRST,
                slot: slot_key(
                    &test_namespace(),
                    &global.name,
                    ContainerKind::ServiceContainer,
                    crate::cluster::global_creation_key(&global),
                ),
                resolved_spec: global,
                deployment_id: None,
                registry_auth: None,
                registry_login: None,
                image_prepared: true,
                answer: AnswerWhen::Started,
                image_id: None,
                replaces: None,
                source_built: None,
            }),
            rotation: RunRotation::Pending,
            run: None,
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(
        error.message,
        silence(machine('1'), "target Machine RPC timed out")
    );
}

/// Route reads that still count Machine '2' as live before its membership reads Down.
const SUSPECT_READS: usize = 3;

/// The gen of the copy the entry Machine's store keeps on Machine '2'.
const STORED_GEN: u64 = 5;

/// How Machine '2' answers its Container listing.
#[derive(Clone, Copy)]
enum Lists {
    Never,
    /// The client's dial of it is refused.
    Undialed,
}

/// Machine '1' is Up and lists `listed`; Machine '2' is `membership` and answers its
/// listing as `lists`. Its proxy row stays stale until the membership sample reads it
/// Down.
#[derive(Clone)]
struct Pair {
    membership: MembershipObservation,
    lists: Lists,
    /// Whether the entry Machine's store answers. It keeps a copy at [`STORED_GEN`] on
    /// Machine '2'.
    store: bool,
    listed: Vec<ContainerObservation>,
    /// Whether the entry's path probes find large packets to Machine '2' dropped.
    dropped: bool,
}

impl Pair {
    fn suspect_silent() -> Self {
        Self {
            membership: MembershipObservation::Suspect,
            lists: Lists::Never,
            store: true,
            listed: Vec::new(),
            dropped: false,
        }
    }

    /// Machine '2' is Up, but the entry finds large packets to it dropped, so it never
    /// lists.
    fn up_dropped() -> Self {
        Self {
            membership: MembershipObservation::Up,
            dropped: true,
            ..Self::suspect_silent()
        }
    }
}

/// Each `EnsureContainer` that reaches Machine '1' is answered with the copy it asked
/// for, and recorded in `ensured` with its gen.
async fn live_and_second(
    ensured: std::sync::Arc<std::sync::Mutex<Vec<(MachineId, Gen)>>>,
    pair: Pair,
) -> Client {
    let copy = std::sync::Arc::new(std::sync::Mutex::new(None));
    let reads = std::sync::Arc::new(std::sync::Mutex::new(0));
    let store = pair.store;
    let (served, undialable) = match pair.lists {
        Lists::Never => (vec![machine('1'), machine('2')], Vec::new()),
        Lists::Undialed => (vec![machine('1')], vec![machine('2')]),
    };
    let unary = move |target: MachineId, rpc: Request<OpaquePayload>| {
        let (ensured, copy, reads, pair) =
            (ensured.clone(), copy.clone(), reads.clone(), pair.clone());
        async move {
            #[expect(
                clippy::wildcard_enum_match_arm,
                reason = "the fixture answers only what a run on the live Machine sends"
            )]
            let response = match rpc.into_inner().decode_request().unwrap().body {
                RpcRequestBody::ListMachines(_) => {
                    let mut second = MachineObservation::new(holder('2'), pair.membership);
                    second.path = pair.dropped.then_some(ployz_core::PathObservation {
                        mtu: 1420,
                        large_packets: ployz_core::LargePackets::Dropped,
                        lowered: false,
                    });
                    RpcResponse::from(MachineList {
                        enrollment: None,
                        machines: vec![
                            MachineObservation::new(holder('1'), MembershipObservation::Up),
                            second,
                        ],
                    })
                }
                RpcRequestBody::ListImages(_) => RpcResponse::from(images("alpine:3.23.3", true)),
                RpcRequestBody::PullImage(_) => {
                    RpcResponse::from(ployz_core::ImagePulled::default())
                }
                RpcRequestBody::ListContainers(_) if target == machine('2') => {
                    return std::future::pending().await;
                }
                RpcRequestBody::ListContainers(_) => RpcResponse::from(ployz_core::ContainerList {
                    containers: pair.listed,
                }),
                RpcRequestBody::ReadLiveRoutes(asked) => {
                    let read = {
                        let mut reads = reads.lock().unwrap();
                        *reads += 1;
                        *reads
                    };
                    let acked = copy.lock().unwrap().is_some().then(|| container('a'));
                    let (stale, down) = if read <= SUSPECT_READS {
                        (Some(Some(BTreeSet::new())), BTreeSet::new())
                    } else {
                        (None, BTreeSet::from([machine('2')]))
                    };
                    let routes: BTreeMap<_, _> =
                        [(machine('1'), Some(acked.into_iter().collect()))]
                            .into_iter()
                            .chain(stale.map(|stale| (machine('2'), stale)))
                            .collect();
                    RpcResponse::from(ployz_testkit::fake_machine::live_routes(
                        &asked.questions,
                        true,
                        down,
                        |_| routes.clone(),
                    ))
                }
                RpcRequestBody::EnsureContainer(request) => {
                    let mut copy = copy.lock().unwrap();
                    let (spec, r#gen, rotation) = match (request.want, copy.take()) {
                        (
                            ContainerWant::Running {
                                container: RunTarget::New(new),
                                rotation: RunRotation::Pending,
                                ..
                            },
                            None,
                        ) => (
                            new.resolved_spec,
                            new.r#gen,
                            ployz_core::CopyRotation::Pending,
                        ),
                        (
                            ContainerWant::Running {
                                container: RunTarget::Existing(_),
                                rotation: RunRotation::In { .. },
                                ..
                            },
                            Some((spec, r#gen)),
                        ) => (spec, r#gen, ployz_core::CopyRotation::In),
                        (want, _) => panic!("unexpected want: {want:?}"),
                    };
                    ensured.lock().unwrap().push((target, r#gen));
                    *copy = Some((spec.clone(), r#gen));
                    let now =
                        ContainerObservation::try_from(ployz_core::ContainerObservationParts {
                            rotation: Some(rotation),
                            r#gen: Some(r#gen),
                            container_id: container('a'),
                            display_name: "api".into(),
                            created_at_unix_nanos: 0,
                            machine_id: target,
                            namespace: test_namespace(),
                            kind: ContainerKind::ServiceContainer,
                            runtime: running(),
                            effective_healthcheck: None,
                            resolved_spec: spec,
                            address: None,
                            labels: Default::default(),
                            stopped: false,
                            run: None,
                            log_driver: None,
                            admission: None,
                            replaced_by: None,
                            handed_off: None,
                        })
                        .unwrap();
                    RpcResponse::from(ployz_core::EnsuredContainer::Ensured {
                        now: ployz_core::ContainerNow::Present(now),
                        health: None,
                        verified: None,
                        rotation_written: false,
                    })
                }
                other => panic!("unexpected request: {other:?}"),
            };
            Ok(Response::new(response.encode().unwrap()))
        }
    };
    // The entry's runtime rows hold its store's copy on Machine '2'.
    let changes = move |_, _: Request<tonic::Streaming<OpaquePayload>>| async move {
        if !store {
            return Err(Status::unavailable("the store is not ready"));
        }
        let mut stored = routed(&machine('2'), &container('b'), running());
        stored
            .try_update(|parts| parts.r#gen = Some(Gen::new(STORED_GEN)))
            .unwrap();
        let changes = [
            ployz_core::RuntimeChange::Snapshot {
                entry: machine('1'),
            },
            ployz_core::RuntimeChange::Rows {
                ops: vec![ployz_core::RowOp::Put(ployz_core::Row::Container(stored))],
                at: String::new(),
            },
            ployz_core::RuntimeChange::Ready,
        ]
        .map(|change| OpaquePayload::from_json(&change).unwrap());
        Ok(Response::new(tokio_stream::iter(changes.map(Ok))))
    };
    crate::connect::test_support::fleet_routes(
        crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
        &served,
        &undialable,
        unary,
        &[ployz_core::op::RuntimeChanges::PATH],
        changes,
    )
    .await
}

/// When the runs here start executing, as a clock in 2027 reads.
const RUN_STARTS_AT_MS: u64 = 1_800_000_000_000;

/// Run `plan` with the plan's Machine names, keeping the warnings it emits.
async fn execute_named(
    plan: Vec<DeployOperation>,
    client: &Client,
) -> (DeployOutcome<ExecutionError>, Vec<DeployWarning>) {
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let outcome = super::super::execute_with_switch_commit(
        &crate::deploy::DeployPlan::for_execution_test(plan, test_namespace())
            .with_machine_names(&[machine('1'), machine('2')]),
        &run_id(),
        client,
        &CancellationToken::new(),
        Some(tx),
        None,
        crate::deploy::pipeline::CensusTail::default(),
        super::super::Start {
            at: std::time::SystemTime::UNIX_EPOCH
                + std::time::Duration::from_millis(RUN_STARTS_AT_MS),
            draw: 0,
        },
    )
    .await;
    let mut warnings = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let DeployEvent::Warning { warning } = event {
            warnings.push(warning);
        }
    }
    (outcome, warnings)
}

#[tokio::test(start_paused = true)]
async fn a_suspect_machine_that_never_lists_does_not_stop_a_run_on_a_live_one() {
    let ensured = std::sync::Arc::default();
    let client = live_and_second(std::sync::Arc::clone(&ensured), Pair::suspect_silent()).await;
    let plan = vec![run(&machine('1'), spec(None, None, None), true)];

    let (outcome, _) = execute_named(plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let above = Gen::new(RUN_STARTS_AT_MS << 10);
    assert_eq!(
        *ensured.lock().unwrap(),
        [(machine('1'), above), (machine('1'), above)],
        "the copy starts and goes In on the live Machine only, numbered by the run's clock above the silent Machine's copy its plan never saw"
    );
}

#[tokio::test(start_paused = true)]
async fn a_suspect_machine_that_never_lists_does_not_stop_a_run_when_the_store_is_unread() {
    let ensured = std::sync::Arc::default();
    let client = live_and_second(
        std::sync::Arc::clone(&ensured),
        Pair {
            store: false,
            ..Pair::suspect_silent()
        },
    )
    .await;
    let plan = vec![run(&machine('1'), spec(None, None, None), true)];

    let (outcome, _) = execute_named(plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        ensured.lock().unwrap().len(),
        2,
        "the copy starts and goes In"
    );
}

/// `error` names Machine '2' in its deepest line, the one a person sees, and in its
/// details.
fn names_the_second(error: &RpcError) {
    assert!(error.target_unanswered(), "{error:?}");
    assert_eq!(
        error.cause.last().unwrap_or(&error.message),
        "Machine machine-2 did not answer: target Machine RPC timed out"
    );
    assert_eq!(
        error.details.get("machine_id"),
        Some(&serde_json::json!(machine('2')))
    );
}

/// A read must time out even when membership still reports the silent Machine as Up.
#[tokio::test(start_paused = true)]
async fn an_up_machine_that_never_lists_does_not_stop_a_run_on_a_live_one() {
    let ensured = std::sync::Arc::default();
    let client = live_and_second(
        std::sync::Arc::clone(&ensured),
        Pair {
            membership: MembershipObservation::Up,
            ..Pair::suspect_silent()
        },
    )
    .await;
    let plan = vec![run(&machine('1'), spec(None, None, None), true)];

    let (outcome, _) = execute_named(plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let above = Gen::new(RUN_STARTS_AT_MS << 10);
    assert_eq!(
        *ensured.lock().unwrap(),
        [(machine('1'), above), (machine('1'), above)],
        "the copy starts on the live Machine only, numbered by the run's clock above the silent Machine's copy its plan never saw"
    );
}

#[tokio::test(start_paused = true)]
async fn an_up_machine_whose_large_packets_are_dropped_does_not_stop_a_run_on_a_live_one() {
    let ensured = std::sync::Arc::default();
    let client = live_and_second(std::sync::Arc::clone(&ensured), Pair::up_dropped()).await;
    let plan = vec![run(&machine('1'), spec(None, None, None), true)];

    let (outcome, _) = execute_named(plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let above = Gen::new(RUN_STARTS_AT_MS << 10);
    assert_eq!(
        *ensured.lock().unwrap(),
        [(machine('1'), above), (machine('1'), above)],
        "the copy starts on the live Machine only, numbered by the run's clock above the silent Machine's copy its plan never saw"
    );
}

/// Machine '2' is Up, but the client's dial of it is refused, as while its daemon is
/// stopped.
fn up_undialed() -> Pair {
    Pair {
        membership: MembershipObservation::Up,
        lists: Lists::Undialed,
        ..Pair::suspect_silent()
    }
}

#[tokio::test(start_paused = true)]
async fn an_up_machine_the_client_couldnt_dial_does_not_stop_a_run_on_a_live_one() {
    let ensured = std::sync::Arc::default();
    let client = live_and_second(std::sync::Arc::clone(&ensured), up_undialed()).await;
    let plan = vec![run(&machine('1'), spec(None, None, None), true)];

    let (outcome, _) = execute_named(plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let above = Gen::new(RUN_STARTS_AT_MS << 10);
    assert_eq!(
        *ensured.lock().unwrap(),
        [(machine('1'), above), (machine('1'), above)],
        "the copy starts on the live Machine only, numbered by the run's clock above the silent Machine's copy its plan never saw"
    );
}

/// A dependency check that waits on `app/api`, healthy and In on Machine '1'.
fn dependency_check(membership: MembershipObservation) -> (Pair, Vec<DeployOperation>) {
    let pair = Pair {
        membership,
        listed: vec![routed(&machine('1'), &container('d'), healthy())],
        ..Pair::suspect_silent()
    };
    let plan = vec![DeployOperation::WaitHealthy {
        machine_id: machine('1'),
        dependent: QualifiedService::parse("app/web").unwrap(),
        dependency: QualifiedService::parse("app/api").unwrap(),
    }];
    (pair, plan)
}

#[tokio::test(start_paused = true)]
async fn a_dependency_check_names_a_suspect_machine_that_never_lists_as_an_observation_gap() {
    let (pair, plan) = dependency_check(MembershipObservation::Suspect);
    let client = live_and_second(std::sync::Arc::default(), pair).await;

    let (outcome, warnings) = execute_named(plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let gaps: Vec<_> = warnings
        .iter()
        .filter_map(DeployWarning::observation_gap)
        .map(|(machine_id, gap)| (machine_id, gap.machine_name.to_string(), gap.reason))
        .collect();
    assert_eq!(
        gaps,
        [(
            machine('2'),
            "machine-2".to_owned(),
            ployz_core::ObservationGapReason::Failed
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn a_dependency_check_names_an_up_machine_the_client_couldnt_dial_as_an_observation_gap() {
    let (pair, plan) = dependency_check(MembershipObservation::Up);
    let pair = Pair {
        lists: Lists::Undialed,
        ..pair
    };
    let client = live_and_second(std::sync::Arc::default(), pair).await;

    let (outcome, warnings) = execute_named(plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let gaps: Vec<_> = warnings
        .iter()
        .filter_map(DeployWarning::observation_gap)
        .map(|(id, gap)| (id, gap.reason))
        .collect();
    assert_eq!(
        gaps,
        [(machine('2'), ployz_core::ObservationGapReason::Failed)]
    );
}

#[tokio::test(start_paused = true)]
async fn a_dependency_check_names_an_up_machine_that_never_lists_as_an_observation_gap() {
    let (pair, plan) = dependency_check(MembershipObservation::Up);
    let client = live_and_second(std::sync::Arc::default(), pair).await;

    let (outcome, _) = execute_named(plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_full_listing_names_a_suspect_machine_that_never_answers() {
    let client = live_and_second(std::sync::Arc::default(), Pair::suspect_silent()).await;

    let error =
        CopyLifecycle::service_containers(&client, &QualifiedService::parse("app/web").unwrap())
            .await
            .expect_err("a silent Machine leaves the full listing incomplete");

    names_the_second(&error);
}
