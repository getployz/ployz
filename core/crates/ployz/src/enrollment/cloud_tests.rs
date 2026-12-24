use super::*;
use ployz_core::error_chain;

/// What `machine`'s daemon reported, `details`, as an enrollment that asked for `initial_policy`.
fn identified(
    machine: &Machine,
    details: MachineDetails,
    initial_policy: ployz_core::InitialMachinePolicy,
) -> Identified {
    let machine_token = MachineToken {
        id: machine.id,
        waypost_key: machine.waypost_key,
        public_key: machine.public_key,
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        memory_total_bytes: None,
        disk_total_bytes: None,
        disk_available_bytes: None,
        first_key: None,
    };
    let identity = EnrollIdentity::from_machine_token(
        machine.name.clone(),
        &machine_token,
        ployz_core::StorageChoice::None,
        initial_policy.clone(),
    );
    Identified {
        details,
        machine_token,
        name: machine.name.clone(),
        initial_policy,
        identity,
    }
}

fn registered(machine: Machine) -> ployz_core::Registered {
    ployz_core::Registered {
        assigned_machine: machine,
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    }
}

use std::{io, path::PathBuf};

use crate::context::ConnectionSource;

#[test]
fn wait_retries_no_config_and_unreachable_connect_errors() {
    assert!(retry_local_connect(&ConnectError::Context(
        ContextError::NoConfig
    )));
    assert!(retry_local_connect(&ConnectError::Io(io::Error::from(
        io::ErrorKind::ConnectionRefused
    ))));
    assert!(!retry_local_connect(&ConnectError::AllFailed {
        relayed: false,
        selection: ConnectionSource::LocalSocket,
        attempts: 1,
        server: None,
        retry: ployz_core::Retry::Never,
        reached: false,
        last: None,
    }));
    assert!(!retry_local_connect(&ConnectError::Context(
        ContextError::NoCurrentContext(PathBuf::from("config.yaml"))
    )));
}

#[tokio::test]
async fn an_unreachable_destination_reports_its_ssh_failure_not_the_local_config() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config.toml");
    let matches = crate::cli::command()
        .try_get_matches_from([
            "ployz",
            "--ployz-config",
            config.to_str().unwrap(),
            "server",
            "add",
            "root@127.0.0.1:1",
            "--no-install",
            "--ssh-timeout",
            "2",
        ])
        .unwrap();
    let installed = std::cell::Cell::new(false);
    let error = connect_machine(&EnrollPlan::from_matches(&matches), &|_| {
        installed.set(true);
        async { Ok(()) }
    })
    .await
    .err()
    .expect("nothing listens on port 1");
    assert!(!installed.get(), "never installs on this host");
    let causes = error.causes().join("\n");
    assert!(
        causes.contains("<USER>@127.0.0.1"),
        "names the SSH destination: {error}: {causes}"
    );
}

#[tokio::test]
async fn resumed_enrollment_founder_waits_for_published_machine() {
    assert_resumed_enrollment_waits_for_published_machine(true).await;
}

#[tokio::test]
async fn resumed_enrollment_joiner_waits_for_published_machine() {
    assert_resumed_enrollment_waits_for_published_machine(false).await;
}

#[tokio::test]
async fn readiness_refuses_another_machine_of_the_selection() {
    use crate::connect::test_support::{unix_client, unix_daemon};
    use ployz_core::{
        MachineList, MachineObservation, MembershipObservation, RpcRequestBody, RpcResponse,
    };

    let enrolled = crate::global_fixtures::machine('a', "web-3");
    let mut fallback = crate::global_fixtures::machine('b', "web-4");
    fallback.runtime.daemon_version = "fixture".into();
    let details = MachineDetails {
        devices: Vec::new(),
        removed_keys: Vec::new(),
        removed_grants: Vec::new(),
        id: fallback.id,
        phase: LocalMachinePhase::Participating,
        public_key: fallback.public_key,
        advertised_endpoints: Vec::new(),
        machine: Some(fallback.clone()),
        rtts: Vec::new(),
        passkeys: Vec::new(),
        management_clients: Vec::new(),
        telemetry: None,
        storage: None,
        upgrade: None,
        token: None,
        sealing: None,
        recovery_holders: None,
        founding: Default::default(),
        grants: Vec::new(),
    };
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ployz.sock");
    let server = {
        let fallback = fallback.clone();
        unix_daemon(&path, move |body| {
            let details = details.clone();
            let fallback = fallback.clone();
            async move {
                #[expect(
                    clippy::wildcard_enum_match_arm,
                    reason = "the fallback daemon answers only readiness reads"
                )]
                let response = match body {
                    RpcRequestBody::Inspect(_) => RpcResponse::from(details),
                    RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                        enrollment: None,
                        machines: vec![MachineObservation::new(
                            fallback,
                            MembershipObservation::Up,
                        )],
                    }),
                    other => panic!("unexpected RPC: {other:?}"),
                };
                Ok(response)
            }
        })
    };
    let mut client = unix_client(&path).await;
    let refused = check_enrolled(&mut client, enrolled.id, &mut machine::Joining::default()).await;
    let accepted = check_enrolled(&mut client, fallback.id, &mut machine::Joining::default()).await;
    server.shutdown_background();
    assert!(
        matches!(refused, Err(ConnectError::Attempt(_))),
        "a listed Machine other than the enrolled one is not ready: {refused:?}"
    );
    accepted.unwrap();
}

#[tokio::test]
async fn readiness_waits_through_the_enrollment_connection() {
    use crate::connect::test_support::unix_daemon;
    use ployz_core::{
        MachineList, MachineObservation, MembershipObservation, RpcRequestBody, RpcResponse,
    };

    // Two participating, listed daemons: the selection's first entry is
    // machine-b, while the enrollment reached machine-a.
    let daemon = |path: &std::path::Path, machine: Machine| {
        let details = MachineDetails {
            devices: Vec::new(),
            removed_keys: Vec::new(),
            removed_grants: Vec::new(),
            id: machine.id,
            phase: LocalMachinePhase::Participating,
            public_key: machine.public_key,
            advertised_endpoints: Vec::new(),
            machine: Some(machine.clone()),
            rtts: Vec::new(),
            passkeys: Vec::new(),
            management_clients: Vec::new(),
            telemetry: None,
            storage: None,
            upgrade: None,
            token: None,
            sealing: None,
            recovery_holders: None,
            founding: Default::default(),
            grants: Vec::new(),
        };
        unix_daemon(path, move |body| {
            let details = details.clone();
            let machine = machine.clone();
            async move {
                #[expect(
                    clippy::wildcard_enum_match_arm,
                    reason = "the fixture answers only readiness reads"
                )]
                let response = match body {
                    RpcRequestBody::Inspect(_) => RpcResponse::from(details),
                    RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                        enrollment: None,
                        machines: vec![MachineObservation::new(machine, MembershipObservation::Up)],
                    }),
                    other => panic!("unexpected RPC: {other:?}"),
                };
                Ok(response)
            }
        })
    };
    let enrolled = crate::global_fixtures::machine('a', "machine-a");
    let earlier = crate::global_fixtures::machine('b', "machine-b");
    let root = tempfile::tempdir().unwrap();
    let enrolled_path = root.path().join("a.sock");
    let earlier_path = root.path().join("b.sock");
    let enrolled_server = daemon(&enrolled_path, enrolled.clone());
    let earlier_server = daemon(&earlier_path, earlier);
    let selection = format!("unix://{}", earlier_path.display());
    let cli = crate::cli::command()
        .try_get_matches_from(["ployz", "--connect", &selection, "server", "add", "--yes"])
        .unwrap();
    let matches = &EnrollPlan::from_matches(&cli);
    let via = Connection::unix(&enrolled_path).unwrap();
    let ready = wait_phase(
        matches,
        Awaited::Enrolled {
            id: enrolled.id,
            via: &via,
        },
        "the first Server did not become ready",
    )
    .await;
    enrolled_server.shutdown_background();
    earlier_server.shutdown_background();
    assert_eq!(ready.unwrap().connection(), &via);
}

/// A daemon that refused to start never comes back by itself, so the wait
/// names its refusal at once instead of after its full deadline (#3703).
#[tokio::test]
async fn readiness_ends_at_a_startup_refusal() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join(ployz_core::STARTUP_REFUSAL_FILE),
        "refusing to change the retained WireGuard interface\n",
    )
    .unwrap();
    let cli = crate::cli::command()
        .try_get_matches_from(["ployz", "server", "add", "--yes"])
        .unwrap();
    let via = Connection::unix(root.path().join("ployz.sock")).unwrap();
    let refused = tokio::time::timeout(
        Duration::from_secs(10),
        wait_phase(
            &EnrollPlan::from_matches(&cli),
            Awaited::Enrolled {
                id: crate::global_fixtures::machine('a', "machine-a").id,
                via: &via,
            },
            "the joined Server did not become ready",
        ),
    )
    .await
    .expect("a refusal ends the wait")
    .err()
    .expect("a refusing daemon is not ready");
    let text = error_chain::row(&refused);
    assert!(
        text.contains(
            "ployzd refused to start: refusing to change the retained WireGuard interface"
        ),
        "{text}"
    );
}

async fn assert_resumed_enrollment_waits_for_published_machine(founder: bool) {
    use crate::connect::test_support::{unix_client, unix_daemon_describing};
    use ployz_core::{
        MachineList, MachineObservation, MembershipObservation, RpcRequestBody, RpcResponse,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let mut machine = crate::global_fixtures::machine('a', "web-3");
    machine.accepts_ingress = true;
    machine.runtime.daemon_version = env!("CARGO_PKG_VERSION").into();
    let details = MachineDetails {
        devices: Vec::new(),
        removed_keys: Vec::new(),
        removed_grants: Vec::new(),
        id: machine.id,
        phase: LocalMachinePhase::Participating,
        public_key: machine.public_key,
        advertised_endpoints: Vec::new(),
        machine: Some(machine.clone()),
        rtts: Vec::new(),
        passkeys: Vec::new(),
        management_clients: Vec::new(),
        telemetry: None,
        storage: None,
        upgrade: None,
        token: None,
        sealing: None,
        recovery_holders: None,
        founding: Default::default(),
        grants: Vec::new(),
    };
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ployz.sock");
    let listed = Arc::new(AtomicBool::new(false));
    let listing_observed = Arc::new(AtomicBool::new(false));
    let inspecting = Arc::new(tokio::sync::Notify::new());
    let publish = Arc::new(tokio::sync::Notify::new());
    let following = Arc::new(tokio::sync::Notify::new());
    let server = {
        let machine = machine.clone();
        let details = details.clone();
        let listed = Arc::clone(&listed);
        let listing_observed = Arc::clone(&listing_observed);
        let inspecting = Arc::clone(&inspecting);
        let publish = Arc::clone(&publish);
        let following = Arc::clone(&following);
        let contract = ployz_core::ContractDescription {
            attest: None,
            machine_id: machine.id,
            protocol_major: ployz_core::PROTOCOL_MAJOR,
            daemon_version: machine.runtime.daemon_version.clone(),
            capabilities: Default::default(),
            sealing: None,
        };
        unix_daemon_describing(&path, contract, move |body| {
            let machine = machine.clone();
            let details = details.clone();
            let listed = Arc::clone(&listed);
            let listing_observed = Arc::clone(&listing_observed);
            let inspecting = Arc::clone(&inspecting);
            let publish = Arc::clone(&publish);
            let following = Arc::clone(&following);
            async move {
                let response = if matches!(body, RpcRequestBody::Inspect(_)) {
                    if !listed.load(Ordering::SeqCst) {
                        inspecting.notify_one();
                        publish.notified().await;
                    }
                    RpcResponse::from(details)
                } else if matches!(body, RpcRequestBody::ListMachines(_)) {
                    let machines = if listed.load(Ordering::SeqCst) {
                        listing_observed.store(true, Ordering::SeqCst);
                        vec![MachineObservation::new(machine, MembershipObservation::Up)]
                    } else {
                        Vec::new()
                    };
                    RpcResponse::from(MachineList {
                        enrollment: None,
                        machines,
                    })
                } else {
                    following.notify_one();
                    return std::future::pending().await;
                };
                Ok(response)
            }
        })
    };
    let mut client = unix_client(&path).await;
    assert!(client.machines().await.unwrap().is_empty());
    let connection = format!("unix://{}", path.display());
    let root = crate::cli::command()
        .try_get_matches_from(["ployz", "--connect", &connection, "server", "add", "--yes"])
        .unwrap();
    let matches = &EnrollPlan::from_matches(&root);
    let token = CloudEnrollToken::parse("pmet_resumed_enroll").unwrap();
    let pairing = CloudPairing {
        secret: cloud::enroll::PairingCredential::parse("pairing").unwrap(),
    };
    let policy = ployz_core::InitialMachinePolicy::default();
    let mut report = SetupReport::start();
    let install = |_| async { Ok(()) };
    let enrollment = Enrollment {
        plan: matches,
        token: &token,
        cloud_url: "http://unused.invalid",
        from: TokenFrom::Elsewhere,
        passkeys: &[],
        install: &install,
        progress: &|_, _| {},
        first_key: None,
    };
    let identified = identified(&machine, details, policy);
    let enrolling = async {
        if founder {
            let initialize = Initialize {
                mode: InitializeMode::Resume,
                pairing,
                storage: StorageChoice::None.into(),
                recovery: None,
            };
            enrollment
                .found(
                    ui::Follow::granted(),
                    client,
                    identified,
                    Default::default(),
                    initialize,
                    &mut report,
                )
                .await
        } else {
            let join = Join {
                pairing,
                storage: StorageChoice::None.into(),
                registration: registered(machine),
            };
            enrollment
                .join(
                    ui::Follow::granted(),
                    client,
                    identified,
                    join,
                    Default::default(),
                    &mut report,
                )
                .await
        }
    };
    tokio::pin!(enrolling);
    let result = tokio::select! {
        outcome = &mut enrolling => Err(format!("enrollment ended before publication: {outcome:?}")),
        () = inspecting.notified() => Ok(()),
        () = following.notified() => Err("enrollment follow-up ran before this Machine was listed".into()),
    };
    let result = if result.is_ok() {
        listed.store(true, Ordering::SeqCst);
        publish.notify_one();
        tokio::select! {
            outcome = &mut enrolling => Err(format!("enrollment ended before follow-up: {outcome:?}")),
            () = following.notified() => Ok(()),
        }
    } else {
        result
    };
    server.shutdown_background();
    result.unwrap();
    assert!(
        listing_observed.load(Ordering::SeqCst),
        "founder={founder}: enrollment follow-up ran before observing this Machine listed"
    );
}

#[tokio::test]
async fn unacknowledged_enroll_never_reports_committed_joining() {
    use ployz_core::{OpaquePayload, RpcRequestBody, RpcResponse};
    use std::cell::RefCell;
    use tonic::{Request, Response};

    for founder in [false, true] {
        let mut machine = crate::global_fixtures::machine('a', "web-3");
        machine.accepts_ingress = false;
        let details = MachineDetails {
            devices: Vec::new(),
            removed_keys: Vec::new(),
            removed_grants: Vec::new(),
            id: machine.id,
            phase: LocalMachinePhase::Uninitialized,
            public_key: machine.public_key,
            advertised_endpoints: Vec::new(),
            machine: None,
            rtts: Vec::new(),
            passkeys: Vec::new(),
            management_clients: Vec::new(),
            telemetry: None,
            storage: None,
            upgrade: None,
            token: None,
            sealing: None,
            recovery_holders: None,
            founding: Default::default(),
            grants: Vec::new(),
        };
        let observed = details.clone();
        let reached = std::sync::Arc::new(tokio::sync::Notify::new());
        let received = std::sync::Arc::clone(&reached);
        let (client, server) =
            crate::connect::test_support::rpc_client(move |request: Request<OpaquePayload>| {
                let details = observed.clone();
                let received = std::sync::Arc::clone(&received);
                async move {
                    let request = request.into_inner().decode_request().unwrap().body;
                    if matches!(request, RpcRequestBody::Inspect(_)) {
                        return Ok(Response::new(RpcResponse::from(details).encode().unwrap()));
                    }
                    assert!(
                        matches!(request, RpcRequestBody::Enroll(_)),
                        "unexpected RPC: {request:?}"
                    );
                    received.notify_one();
                    std::future::pending().await
                }
            })
            .await;
        // A config of its own, so this host's contexts don't make the add remote.
        let config = tempfile::tempdir().unwrap();
        let config_path = config.path().join("config.yaml");
        let root = crate::cli::command()
            .try_get_matches_from([
                "ployz",
                "--ployz-config",
                config_path.to_str().unwrap(),
                "server",
                "add",
                "--yes",
            ])
            .unwrap();
        let matches = &EnrollPlan::from_matches(&root);
        let token = CloudEnrollToken::parse("pmet_unacknowledged_enroll").unwrap();
        let pairing = CloudPairing {
            secret: cloud::enroll::PairingCredential::parse("pairing").unwrap(),
        };
        let policy = ployz_core::InitialMachinePolicy {
            accepts_ingress: false,
            ..Default::default()
        };
        let mut report = SetupReport::start();
        let stages = RefCell::new(Vec::new());
        let progress = |_: &ui::Follow, stage| stages.borrow_mut().push(stage);
        let install = |_| async { Ok(()) };
        let enrollment = Enrollment {
            plan: matches,
            token: &token,
            cloud_url: "http://unused.invalid",
            from: TokenFrom::Elsewhere,
            passkeys: &[],
            install: &install,
            progress: &progress,
            first_key: None,
        };
        let identified = identified(&machine, details, policy);
        let enrolling = async {
            if founder {
                let initialize = Initialize {
                    mode: InitializeMode::New,
                    pairing,
                    storage: StorageChoice::None.into(),
                    recovery: None,
                };
                enrollment
                    .found(
                        ui::Follow::granted(),
                        client,
                        identified,
                        Default::default(),
                        initialize,
                        &mut report,
                    )
                    .await
            } else {
                let join = Join {
                    pairing,
                    storage: StorageChoice::None.into(),
                    registration: registered(machine),
                };
                enrollment
                    .join(
                        ui::Follow::granted(),
                        client,
                        identified,
                        join,
                        Default::default(),
                        &mut report,
                    )
                    .await
            }
        };
        tokio::pin!(enrolling);
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                outcome = &mut enrolling => panic!("unacknowledged enrollment finished: {outcome:?}"),
                () = reached.notified() => {}
            }
        })
        .await
        .expect("the RPC fixture receives enrollment");
        server.abort();
        assert_eq!(
            *stages.borrow(),
            vec![EnrollStage::Storage],
            "founder={founder}: an unacknowledged RPC must leave a cancellable saved stage"
        );
    }
}

#[test]
fn a_forgotten_server_rejoining_through_cloud_is_reset_first() {
    let listed = crate::global_fixtures::machine('a', "web-3");
    let mut registration = registered(listed.clone());
    let details = |phase| MachineDetails {
        devices: Vec::new(),
        removed_keys: Vec::new(),
        removed_grants: Vec::new(),
        id: listed.id,
        phase,
        public_key: listed.public_key,
        advertised_endpoints: Vec::new(),
        machine: Some(listed.clone()),
        rtts: Vec::new(),
        passkeys: Vec::new(),
        management_clients: Vec::new(),
        telemetry: None,
        storage: None,
        upgrade: None,
        token: None,
        sealing: None,
        recovery_holders: None,
        founding: Default::default(),
        grants: Vec::new(),
    };
    assert_eq!(
        already_assigned(&details(LocalMachinePhase::Participating), &registration).unwrap(),
        Some(&listed),
        "a directory member can lack a profile"
    );
    registration.sealing_key = Some(ployz_core::SealedSealingKey::from_bytes(vec![7; 80]));
    assert_eq!(
        already_assigned(&details(LocalMachinePhase::Joining), &registration).unwrap(),
        Some(&listed),
        "a join under way can replay its confirmation"
    );
    let refusal = already_assigned(&details(LocalMachinePhase::Participating), &registration)
        .unwrap_err()
        .to_string();
    assert!(
        refusal.contains("run the same command again") && refusal.contains("--reset"),
        "an unlisted participant may be a rerun that outran its publication or a forgotten Server: {refusal}"
    );
    assert!(
        refusal.contains("make a new token with `ployz server add --command --reset`"),
        "this token now belongs to the forgotten identity, which --reset replaces: {refusal}"
    );
    assert!(
        already_assigned(&details(LocalMachinePhase::Uninitialized), &registration)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn an_add_on_another_cluster_is_refused_only_with_different_observed_keys() {
    let held = |byte| ployz_core::Sealing::Held {
        public_key: ployz_core::SealingPublicKey::from_bytes([byte; 32]),
    };
    let awaits = |byte| ployz_core::Sealing::AwaitsRecovery {
        public_key: ployz_core::SealingPublicKey::from_bytes([byte; 32]),
    };
    for (local_key, target, another) in [
        (Some(held(1)), Some(held(2)), true),
        (Some(awaits(1)), Some(awaits(2)), true),
        (Some(held(1)), Some(held(1)), false),
        (Some(awaits(1)), Some(held(1)), false),
        (Some(ployz_core::Sealing::NeedsAccess), Some(held(2)), false),
        (None, Some(held(2)), false),
        (Some(held(1)), Some(ployz_core::Sealing::NeedsAccess), false),
        (Some(held(1)), None, false),
    ] {
        let mut assigned = crate::global_fixtures::machine('a', "my-server");
        assigned.runtime.sealing = target;
        let details = MachineDetails {
            devices: Vec::new(),
            removed_keys: Vec::new(),
            removed_grants: Vec::new(),
            id: assigned.id,
            phase: LocalMachinePhase::Participating,
            machine: Some(assigned.clone()),
            public_key: assigned.public_key,
            advertised_endpoints: Vec::new(),
            rtts: Vec::new(),
            passkeys: Vec::new(),
            management_clients: Vec::new(),
            founding: Default::default(),
            telemetry: None,
            storage: None,
            upgrade: None,
            token: None,
            sealing: local_key,
            recovery_holders: None,
            grants: Vec::new(),
        };
        let join = Join {
            pairing: CloudPairing {
                secret: cloud::enroll::PairingCredential::parse("ppair_fake").unwrap(),
            },
            storage: StorageChoice::None.into(),
            registration: ployz_core::Registered {
                assigned_machine: assigned,
                devices: Vec::new(),
                sealing_key: Some(ployz_core::SealedSealingKey::from_bytes(vec![7; 80])),
                grants: Vec::new(),
                restrictions: None,
            },
        };
        let identified = identified(
            &join.registration.assigned_machine,
            details,
            Default::default(),
        );
        let (client, daemon) = crate::connect::test_support::rpc_client(|_| async {
            panic!("a refused add sends no daemon RPC");
        })
        .await;
        // A config of its own, so this host's contexts don't make the add remote.
        let config = tempfile::tempdir().unwrap();
        let config_path = config.path().join("config.yaml");
        let root = crate::cli::command()
            .try_get_matches_from([
                "ployz",
                "--ployz-config",
                config_path.to_str().unwrap(),
                "server",
                "add",
                "--yes",
            ])
            .unwrap();
        let plan = EnrollPlan::from_matches(&root);
        let token = CloudEnrollToken::parse("pmet_fake").unwrap();
        let error = Enrollment {
            plan: &plan,
            token: &token,
            cloud_url: "http://127.0.0.1:9",
            from: TokenFrom::Elsewhere,
            passkeys: &[],
            install: &|_| async { Ok(()) },
            progress: &|_, _| {},
            first_key: None,
        }
        .join(
            ui::Follow::granted(),
            client,
            identified,
            join,
            Default::default(),
            &mut SetupReport::start(),
        )
        .await
        .unwrap_err()
        .to_string();
        if another {
            assert!(error.contains("belongs to another Cluster"), "{error}");
            assert!(error.contains("new token"), "{error}");
            assert!(!error.contains("same command"), "{error}");
        } else {
            assert!(error.contains("already participates"), "{error}");
        }
        daemon.abort();
    }
}

#[test]
fn a_rerun_resumes_a_join_already_under_way_for_the_assigned_machine() {
    let mut assigned = crate::global_fixtures::machine('a', "web-3");
    assigned.runtime.daemon_version = "0.3.0".into();
    let other = crate::global_fixtures::machine('b', "web-4");
    let details = |phase, machine: Option<&Machine>| MachineDetails {
        devices: Vec::new(),
        removed_keys: Vec::new(),
        removed_grants: Vec::new(),
        id: assigned.id,
        phase,
        public_key: assigned.public_key,
        advertised_endpoints: Vec::new(),
        machine: machine.cloned(),
        rtts: Vec::new(),
        passkeys: Vec::new(),
        management_clients: Vec::new(),
        telemetry: None,
        storage: None,
        upgrade: None,
        token: None,
        sealing: None,
        recovery_holders: None,
        founding: Default::default(),
        grants: Vec::new(),
    };
    let mut changed = assigned.clone();
    changed.waypost_key = ployz_core::WaypostPublicKey([9; 32]);
    let registration = registered(assigned.clone());
    let mut moved = assigned.clone();
    moved.subnet = "10.210.55.0/24".parse().unwrap();
    for phase in [LocalMachinePhase::Joining, LocalMachinePhase::Participating] {
        assert_eq!(
            already_assigned(&details(phase.clone(), Some(&assigned)), &registration).unwrap(),
            Some(&assigned),
            "{phase:?}"
        );
        for mismatch in [&changed, &other, &moved] {
            let observed = details(phase.clone(), Some(mismatch));
            let result = already_assigned(&observed, &registration);
            if phase == LocalMachinePhase::Participating {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), None);
            }
        }
    }
    assert_eq!(
        already_assigned(
            &details(LocalMachinePhase::Uninitialized, None),
            &registration
        )
        .unwrap(),
        None
    );
    assert_eq!(
        already_assigned(
            &details(LocalMachinePhase::Resetting, Some(&assigned)),
            &registration
        )
        .unwrap(),
        None
    );
}

/// An approval given in the first two minutes is noticed within 2 s, a later one within 10 s,
/// and a join left waiting slows down.
#[tokio::test(start_paused = true)]
async fn a_waiting_join_notices_its_approval_soon_and_slows_down() {
    for (approved_after, noticed_within, most_asks) in
        [(1, 2, 1), (60, 2, 30), (119, 2, 60), (600, 10, 110)]
    {
        let started = tokio::time::Instant::now();
        let approved_at = started + Duration::from_secs(approved_after);
        let asks = std::cell::Cell::new(0);
        until_approved(|| {
            asks.set(asks.get() + 1);
            async {
                if tokio::time::Instant::now() < approved_at {
                    return Err(cloud::enroll::Error::CodedConflict {
                        body: serde_json::json!({
                            "error": "This Server needs a person to approve its join.",
                            "details": { "capability": ployz_core::JOIN_APPROVAL_CAPABILITY },
                        })
                        .to_string(),
                        reason: Some("approval_required".into()),
                    });
                }
                Ok(Outcome::Initialize(Initialize {
                    mode: InitializeMode::New,
                    pairing: CloudPairing {
                        secret: cloud::enroll::PairingCredential::parse("pairing").unwrap(),
                    },
                    storage: ployz_core::StoragePreparation::default(),
                    recovery: None,
                }))
            }
        })
        .await
        .unwrap();
        let noticed = approved_at.elapsed();
        assert!(
            noticed <= Duration::from_secs(noticed_within),
            "approved after {approved_after} s, noticed {noticed:?} later"
        );
        assert!(
            asks.get() <= most_asks,
            "approved after {approved_after} s, asked {} times",
            asks.get()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_approval_past_its_window_stops_and_names_the_person_command() {
    let name = MachineName::parse("s011").unwrap();
    let late = crate::device::within_approval_window(
        tokio::time::Instant::now(),
        &name,
        "jpn2vwji3hynevlczkjr",
        async {
            tokio::time::sleep(Duration::from_millis(
                ployz_core::ADDING_CLI_APPROVAL_MILLIS + 1,
            ))
            .await;
            Ok(true)
        },
    )
    .await
    .expect_err("an approval past the window stops");
    let text = error_chain::row(&late);
    assert!(
        text.contains("s011's join wasn't approved within 120 seconds"),
        "{text}"
    );
    assert!(
        late.json()
            .to_string()
            .contains("ployz device approve --join jpn2vwji3hynevlczkjr"),
        "{}",
        late.json()
    );
    assert!(
        crate::device::within_approval_window(
            tokio::time::Instant::now(),
            &name,
            "jpn2vwji3hynevlczkjr",
            async { Ok(true) }
        )
        .await
        .unwrap()
    );
}

#[tokio::test]
async fn a_reset_line_arms_its_key_after_the_reset_not_before() {
    use crate::connect::test_support::unix_daemon_describing;
    use ployz_core::first_key::{FirstKey, FirstKeyFile, LineKey};
    use ployz_core::{RpcRequestBody, RpcResponse};
    use std::sync::Arc;

    let _mode = crate::ui::test_mode(true);
    let root = tempfile::tempdir().unwrap();
    let data_dir = root.path().join("data");
    std::fs::create_dir(&data_dir).unwrap();
    let record = data_dir.join("machine.json");
    std::fs::write(&record, r#"{"enrollment":{}}"#).unwrap();
    let file = FirstKeyFile::beside(&data_dir);
    let held = file.lock().unwrap();
    held.arm(&LineKey::Device {
        key: ployz_core::DeviceKey::from_bytes([1; 32]),
    })
    .unwrap();
    held.spend(ployz_core::authority::Timestamp::now()).unwrap();
    drop(held);

    let machine = crate::global_fixtures::machine('a', "web-3");
    let details = move |phase| MachineDetails {
        devices: Vec::new(),
        removed_keys: Vec::new(),
        removed_grants: Vec::new(),
        id: machine.id,
        phase,
        public_key: machine.public_key,
        advertised_endpoints: Vec::new(),
        machine: None,
        rtts: Vec::new(),
        passkeys: Vec::new(),
        management_clients: Vec::new(),
        telemetry: None,
        storage: None,
        upgrade: None,
        token: None,
        sealing: None,
        recovery_holders: None,
        founding: Default::default(),
        grants: Vec::new(),
    };
    let reset = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let path = root.path().join("ployz.sock");
    let contract = ployz_core::ContractDescription {
        attest: None,
        machine_id: ployz_core::MachineId::random(),
        protocol_major: ployz_core::PROTOCOL_MAJOR,
        daemon_version: env!("CARGO_PKG_VERSION").into(),
        capabilities: Default::default(),
        sealing: None,
    };
    let daemon = {
        let (reset, record) = (Arc::clone(&reset), record.clone());
        unix_daemon_describing(&path, contract, move |body| {
            let (reset, record) = (Arc::clone(&reset), record.clone());
            async move {
                let ordering = std::sync::atomic::Ordering::SeqCst;
                if matches!(body, RpcRequestBody::Inspect(_)) {
                    return Ok(RpcResponse::from(details(if reset.load(ordering) {
                        LocalMachinePhase::Uninitialized
                    } else {
                        LocalMachinePhase::Participating
                    })));
                }
                if matches!(body, RpcRequestBody::Leave(_)) {
                    std::fs::remove_file(&record).unwrap();
                    reset.store(true, ordering);
                    return Ok(RpcResponse::from(ployz_core::Left::Left {
                        phase: ployz_core::LeftPhase::Uninitialized,
                        reset_warning: None,
                    }));
                }
                Err(tonic::Status::failed_precondition(format!(
                    "the line got past its key: {body:?}"
                )))
            }
        })
    };

    let config = root.path().join("config.yaml");
    let connection = format!("unix://{}", path.display());
    let matches = crate::cli::command()
        .try_get_matches_from([
            "ployz",
            "--ployz-config",
            config.to_str().unwrap(),
            "--connect",
            &connection,
            "server",
            "add",
            "--reset",
            "--yes",
        ])
        .unwrap();
    let plan = &EnrollPlan::from_matches(&matches);
    let token = CloudEnrollToken::parse("pmet_reset_line").unwrap();
    let line = LineKey::Device {
        key: ployz_core::DeviceKey::from_bytes([2; 32]),
    };
    let install = |_| async { Ok(()) };
    let enrollment = Enrollment {
        plan,
        token: &token,
        cloud_url: "http://unused.invalid",
        from: TokenFrom::Elsewhere,
        passkeys: &[],
        install: &install,
        progress: &|_, _| {},
        first_key: Some(LineFirstKey {
            data_dir: &data_dir,
            line: &line,
        }),
    };
    let refused = enrollment
        .steps(ui::Follow::granted(), &mut SetupReport::start())
        .await
        .unwrap_err()
        .to_string();
    daemon.shutdown_background();

    assert!(
        reset.load(std::sync::atomic::Ordering::SeqCst),
        "the Server reset"
    );
    assert!(
        refused.contains("already used its First Key") && refused.contains("confirm the new key"),
        "the reset Server asks to replace its spent key with the line's: {refused}"
    );
    assert!(matches!(file.peek().unwrap(), Some(FirstKey::Spent { .. })));
}

/// Global catch-up runs on the joiner's own connection, so each other Server answers over
/// the exact route Cloud's Server Access holds to it, as Cloud's and not the person's own.
#[tokio::test(flavor = "multi_thread")]
async fn catch_up_reads_every_other_server_over_its_server_access_route() {
    use crate::cluster::Routes;
    use crate::connect::{SystemConnector, connect_selected_with};
    use ployz_testkit::fake_fleet::{FakeFleet, FleetFile, Scenario};
    use std::sync::Arc;

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../ployz-testkit/fixtures/machines.json");
    let machines: FleetFile =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(machines, Scenario::default(), sockets.path(), None).unwrap();
    let name = |name: &str| MachineName::parse(name).unwrap();
    fleet.online(&name("web-3")).unwrap();
    let ids: Vec<_> = fleet.sockets().unwrap();
    let (joined, rest) = ids.split_first().unwrap();
    let dial = |source, connections| {
        connect_selected_with(
            SelectedConnections {
                source,
                connections,
            },
            Arc::new(SystemConnector::default()),
        )
    };
    let route = |(id, socket): &(ployz_core::MachineId, PathBuf)| {
        Connection::unix(socket.clone())
            .unwrap()
            .with_machine_id(*id)
    };
    let joiner = dial(ConnectionSource::Direct, vec![route(joined)])
        .await
        .unwrap();
    let others: Vec<_> = rest.iter().map(route).collect();
    let access = dial(ConnectionSource::Cloud, others.clone())
        .await
        .unwrap()
        .with_routes(Routes::from_cloud(others, false));

    let mut client = with_server_access(joiner, Ok(access));
    let machines = client.machines().await.unwrap();
    let live = client
        .live_services_from(&machines, ployz_core::EnvironmentValues::Redacted)
        .await
        .unwrap();

    let failures: Vec<_> = live
        .containers
        .failures
        .iter()
        .map(|failure| format!("{}: {}", failure.machine_id, failure.error))
        .collect();
    assert!(failures.is_empty(), "{failures:?}");
    let mut answered: Vec<_> = live
        .containers
        .successes
        .iter()
        .map(|success| success.machine_id)
        .collect();
    answered.sort();
    assert_eq!(answered, ids.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    assert_eq!(client.entry_machine(), Some(joined.0));
    for (other, _) in rest {
        assert!(!client.answers_for_itself(other));
    }
}

#[tokio::test]
async fn a_founder_wont_wait_for_a_key_other_than_the_one_this_computer_pinned() {
    use ployz_core::{OpaquePayload, RpcRequestBody, RpcResponse, SealingPublicKey};
    use std::cell::RefCell;
    use tonic::{Request, Response};

    let machine = crate::global_fixtures::machine('a', "web-3");
    let details = MachineDetails {
        devices: Vec::new(),
        removed_keys: Vec::new(),
        removed_grants: Vec::new(),
        id: machine.id,
        phase: LocalMachinePhase::Uninitialized,
        public_key: machine.public_key,
        advertised_endpoints: Vec::new(),
        machine: None,
        rtts: Vec::new(),
        passkeys: Vec::new(),
        management_clients: Vec::new(),
        telemetry: None,
        storage: None,
        upgrade: None,
        token: None,
        sealing: None,
        recovery_holders: None,
        founding: Default::default(),
        grants: Vec::new(),
    };
    let observed = details.clone();
    let others = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&others);
    let (client, server) =
        crate::connect::test_support::rpc_client(move |request: Request<OpaquePayload>| {
            let details = observed.clone();
            let seen = std::sync::Arc::clone(&seen);
            async move {
                let request = request.into_inner().decode_request().unwrap().body;
                if matches!(request, RpcRequestBody::Inspect(_)) {
                    return Ok(Response::new(RpcResponse::from(details).encode().unwrap()));
                }
                seen.lock().unwrap().push(format!("{request:?}"));
                Err(tonic::Status::unimplemented("not in this test"))
            }
        })
        .await;
    let config = tempfile::tempdir().unwrap();
    let config_path = config.path().join("config.yaml");
    let pinned = SealingPublicKey::from_bytes([7; 32]);
    let chosen_by_cloud = SealingPublicKey::from_bytes([3; 32]);
    crate::sealing_pin::Pins::beside(&config_path)
        .set(
            "org-a",
            crate::sealing_pin::Pin {
                public_key: pinned,
                server: ployz_core::MachineName::parse("web-1").unwrap(),
            },
        )
        .unwrap();
    let root = crate::cli::command()
        .try_get_matches_from([
            "ployz",
            "--ployz-config",
            config_path.to_str().unwrap(),
            "server",
            "add",
            "--yes",
        ])
        .unwrap();
    let plan = &EnrollPlan::from_matches(&root);
    let token = CloudEnrollToken::parse("pmet_pinned_seed").unwrap();
    let mut report = SetupReport::start();
    let progress = RefCell::new(Vec::new());
    let progress = |_: &ui::Follow, stage| progress.borrow_mut().push(stage);
    let install = |_| async { Ok(()) };
    let enrollment = Enrollment {
        plan,
        token: &token,
        cloud_url: "http://unused.invalid",
        from: TokenFrom::Here {
            organization: "org-a",
        },
        passkeys: &[],
        install: &install,
        progress: &progress,
        first_key: None,
    };
    let initialize = Initialize {
        mode: InitializeMode::Resume,
        pairing: CloudPairing {
            secret: cloud::enroll::PairingCredential::parse("pairing").unwrap(),
        },
        storage: StorageChoice::None.into(),
        recovery: Some(Recovery::Seed(ployz_core::RecoverySeed {
            expected_public_key: chosen_by_cloud,
            backup: None,
        })),
    };
    let identified = identified(
        &machine,
        details,
        ployz_core::InitialMachinePolicy::default(),
    );

    let refused = enrollment
        .found(
            ui::Follow::granted(),
            client,
            identified,
            Default::default(),
            initialize,
            &mut report,
        )
        .await;
    server.abort();

    let refusal = refused.unwrap_err().to_string();
    assert!(refusal.contains(&chosen_by_cloud.to_string()), "{refusal}");
    assert!(refusal.contains(&pinned.to_string()), "{refusal}");
    assert!(
        others.lock().unwrap().is_empty(),
        "{:?}",
        others.lock().unwrap()
    );
}
