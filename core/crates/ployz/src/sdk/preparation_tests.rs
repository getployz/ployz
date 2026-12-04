//! Rung 2: Cloud's preparation through the real SDK against owned Machine
//! transport, with sentinels for every application mutation. Docker execution
//! is proved at rung 4.
use ployz_build::{Stage, TargetEvidence, WorkEvidence, remote::Outcome};
use ployz_core::error_chain;
use ployz_core::{
    EnvValue, MachineImages, MembershipObservation, RpcError, RpcErrorCode, ServiceName,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};

use crate::sdk::test_support::*;

fn fixture() -> (PathBuf, DeployService, Arc<BuildFixture>) {
    let root = std::env::temp_dir().join(format!("ployz-prepare-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("Dockerfile"), "FROM scratch\n").unwrap();
    let mut source = machine('a', "builder");
    let mut destination = machine('b', "application");
    destination.machine.accepts_builds = false;
    source.machine.accepts_services = false;
    source.machine.runtime.architecture = "x86_64".into();
    destination.machine.runtime.architecture = "x86_64".into();
    let builds = Arc::new(BuildFixture::default());
    let mut service = DeployService::new(source.clone())
        .with_machines(vec![source, destination])
        .with_exec_exit(0);
    service.builds = Some(builds.clone());
    (root, service, builds)
}

/// One Git-sourced Cloud snapshot.
fn git(name: &str, build_method: &str) -> Value {
    json!({"config": {
        "version": 2, "privateDns": name, "healthcheck": {"type": "none"},
        "restartPolicy": "on-failure",
        "source": {"version": 2, "type": "git", "repository": format!("acme/{name}"),
            "repositoryId": 42, "access": {"type": "public"}, "rootDir": "/",
            "branch": {"type": "connected", "name": "main"}},
        "build": {"buildMethod": build_method, "dockerfilePath": "Dockerfile", "command": null}
    }})
}

fn input(root: &Path, snapshots: Vec<Value>) -> crate::sdk::PreparationInput {
    let names = snapshots
        .iter()
        .map(|snapshot| {
            ServiceName::parse(
                snapshot
                    .pointer("/config/privateDns")
                    .and_then(Value::as_str)
                    .unwrap(),
            )
            .unwrap()
        })
        .collect::<Vec<_>>();
    crate::sdk::PreparationInput {
        deployment: json!({"namespace": "example", "snapshots": snapshots}),
        sources: names
            .iter()
            .map(|name| (name.clone(), root.to_owned()))
            .collect(),
        source_commits: names
            .into_iter()
            .map(|name| (name, "a".repeat(40)))
            .collect(),
        uploads: BTreeMap::new(),
        build_receipts: BTreeMap::new(),
        build_index: 0,
        preferred_machine: None,
        free: Default::default(),
        pins: BTreeMap::new(),
        source: None,
    }
}

async fn session(
    service: DeployService,
) -> (
    crate::sdk::Session,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    let (address, server) = listening(service).await;
    let session = crate::sdk::connect_connections(
        vec![crate::context::Connection::tcp(address)],
        Arc::new(crate::connect::SystemConnector::default()),
    )
    .await
    .unwrap();
    (session, server)
}

/// Prepare and confirm, as Cloud does.
async fn deploy(
    service: DeployService,
    input: crate::sdk::PreparationInput,
) -> Result<(), RpcError> {
    let (session, server) = session(service).await;
    let prepared = session.prepare(input)?.finished().await?;
    let outcome = prepared.confirm()?.finished().await?;
    assert!(
        matches!(outcome, ployz_core::DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    session.close().await;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn automatic_image_cleanup_reports_last_and_manual_cleanup_stays_silent() {
    for cleanup in [
        crate::sdk::ImageCleanup::Auto,
        crate::sdk::ImageCleanup::Manual,
    ] {
        let (root, service, _) = fixture();
        let builder = machine('a', "builder").machine.id;
        let destination = machine('b', "application").machine.id;
        let (session, server) = session(service).await;
        let prepared = session
            .prepare(input(&root, vec![git("one", "dockerfile")]))
            .unwrap()
            .finished()
            .await
            .unwrap();
        // The Machine holding the build is cleaned as well as the destination.
        assert_eq!(
            prepared.prune_targets(),
            [builder, destination].map(|machine_id| ployz_core::PruneTarget {
                machine_id,
                repository: "ployz-build/one".into(),
            })
        );
        let running = prepared.confirm_with_log_id(None, cleanup).unwrap();
        let mut events = Vec::new();
        while let Some(event) = running.next().await {
            events.push(event);
        }
        running.finished().await.unwrap();
        let last = events.pop().unwrap();
        match cleanup {
            crate::sdk::ImageCleanup::Auto => {
                assert!(matches!(
                    events.last(),
                    Some(ployz_core::DeployEvent::Outcome { .. })
                ));
                assert_eq!(
                    last,
                    ployz_core::DeployEvent::ImagesPruned {
                        report: ployz_core::ImageCleanupReport {
                            machines: [builder, destination]
                                .map(|machine_id| ployz_core::MachineImageCleanup {
                                    machine_id,
                                    result: ployz_core::MachineCleanupResult::Cleaned {
                                        removals: Vec::new()
                                    },
                                })
                                .to_vec(),
                        },
                    }
                );
            }
            crate::sdk::ImageCleanup::Manual => {
                assert!(matches!(last, ployz_core::DeployEvent::Outcome { .. }));
                let report = session
                    .prune_images(prepared.prune_targets())
                    .await
                    .unwrap();
                assert_eq!(report.machines.len(), 2);
            }
        }
        session.close().await;
        assert_eq!(
            session
                .prune_images(prepared.prune_targets())
                .await
                .unwrap_err()
                .code,
            RpcErrorCode::Unavailable
        );
        server.abort();
    }
}

#[test]
fn image_cleanup_mode_rejects_unknown_spellings() {
    assert_eq!(
        "manual".parse::<crate::sdk::ImageCleanup>().unwrap(),
        crate::sdk::ImageCleanup::Manual
    );
    assert_eq!(
        "later"
            .parse::<crate::sdk::ImageCleanup>()
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
}

#[tokio::test]
async fn automatic_preparation_builds_every_service_on_one_build_machine() {
    let (root, service, builds) = fixture();
    let created = service.created_specs();
    deploy(
        service,
        input(
            &root,
            vec![git("one", "dockerfile"), git("two", "dockerfile")],
        ),
    )
    .await
    .unwrap();
    let definitions = builds.definitions.lock().unwrap();
    assert_eq!(
        definitions
            .iter()
            .flat_map(|definition| &definition.targets)
            .map(|target| target.name.as_str())
            .collect::<Vec<_>>(),
        ["one", "two"]
    );
    let created = created.lock().unwrap();
    assert!(!created.is_empty());
    for spec in created.iter() {
        let digest = if spec.name.as_str() == "one" {
            "1"
        } else {
            "2"
        }
        .repeat(64);
        assert!(
            spec.container.image.ends_with(&format!("@sha256:{digest}")),
            "{}",
            spec.container.image
        );
        assert_eq!(spec.container.pull_policy, ployz_core::PullPolicy::Never);
    }
    let pulls = builds.pulls.lock().unwrap();
    assert_eq!(pulls.len(), 2);
    assert!(pulls.iter().all(
        |(target, pull)| *target == machine('b', "application").machine.id
            && pull.pull.image().contains("@sha256:")
            && pull.source.management_address
                == machine('a', "builder").machine.management_address()
    ));
    assert!(
        builds
            .opened
            .lock()
            .unwrap()
            .iter()
            .all(|id| *id == machine('a', "builder").machine.id)
    );
    fs::remove_dir_all(root).unwrap();
}

fn sharing_input(root: &Path) -> crate::sdk::PreparationInput {
    const APP: &str = "00000000-0000-4000-8000-00000000000a";
    let mut app = git("app", "dockerfile");
    app.as_object_mut()
        .unwrap()
        .insert("serviceId".into(), json!("app-id"));
    let mut worker = git("worker", "dockerfile");
    worker
        .as_object_mut()
        .unwrap()
        .insert("serviceId".into(), json!("worker-id"));
    *worker.pointer_mut("/config/source").unwrap() =
        json!({"type": "image-from", "version": 1, "lineageId": APP});
    let app_name = ServiceName::parse("app").unwrap();
    crate::sdk::PreparationInput {
        deployment: json!({"namespace": "example", "snapshots": [app, worker],
            "lineages": {APP: "app-id"}}),
        sources: BTreeMap::from([(app_name.clone(), root.to_owned())]),
        source_commits: BTreeMap::from([(app_name, "a".repeat(40))]),
        ..crate::sdk::PreparationInput::default()
    }
}

#[tokio::test]
async fn a_service_that_runs_anothers_image_runs_that_build_and_builds_nothing() {
    let (root, service, builds) = fixture();
    let created = service.created_specs();
    deploy(service, sharing_input(&root)).await.unwrap();
    let definitions = builds.definitions.lock().unwrap();
    assert_eq!(
        definitions
            .iter()
            .flat_map(|definition| &definition.targets)
            .map(|target| target.name.as_str())
            .collect::<Vec<_>>(),
        ["app"]
    );
    let created = created.lock().unwrap();
    let images: BTreeMap<_, _> = created
        .iter()
        .map(|spec| (spec.name.as_str(), spec.container.image.as_str()))
        .collect();
    assert_eq!(images.len(), 2, "{images:?}");
    assert_eq!(images.get("worker"), images.get("app"), "{images:?}");
    let worker = images.get("worker").unwrap();
    assert!(worker.contains("/app@sha256:"), "{worker}");
    assert_eq!(builds.pulls.lock().unwrap().len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn image_cleanup_reaches_a_server_running_only_the_service_that_runs_anothers_image() {
    let (root, mut service, _) = fixture();
    let label = |role: &str, mut observed: ployz_core::MachineObservation| {
        observed.machine.labels.insert(
            ployz_core::MachineLabelKey::parse("role").unwrap(),
            ployz_core::MachineLabelValue::parse(role).unwrap(),
        );
        observed.machine.runtime.architecture = "x86_64".into();
        observed.machine.accepts_builds = false;
        observed
    };
    let web = label("web", machine('b', "application"));
    let jobs = label("jobs", machine('c', "jobs"));
    let mut builder = machine('a', "builder");
    builder.machine.accepts_services = false;
    builder.machine.runtime.architecture = "x86_64".into();
    service = service.with_machines(vec![builder.clone(), web.clone(), jobs.clone()]);
    let mut input = sharing_input(&root);
    let snapshots = input.deployment.pointer_mut("/snapshots").unwrap();
    for (snapshot, role) in snapshots
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(["web", "jobs"])
    {
        let config = snapshot.pointer_mut("/config").unwrap();
        config.as_object_mut().unwrap().insert(
            "replicas".into(),
            json!([{"count": 1, "labels": {"role": role}}]),
        );
    }
    let (session, server) = session(service).await;
    let prepared = session.prepare(input).unwrap().finished().await.unwrap();
    let mut targets = prepared.prune_targets().to_vec();
    targets.sort();
    let mut expected = [builder, web, jobs].map(|observed| ployz_core::PruneTarget {
        machine_id: observed.machine.id,
        repository: "ployz-build/app".into(),
    });
    expected.sort();
    assert_eq!(targets, expected);
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_service_whose_image_source_isnt_in_the_deploy_is_refused_naming_it() {
    let root = std::env::temp_dir();
    let mut input = sharing_input(&root);
    let snapshots = input.deployment.pointer_mut("/snapshots").unwrap();
    snapshots.as_array_mut().unwrap().remove(0);
    input.sources.clear();
    input.source_commits.clear();
    let error = crate::sdk::preparation::capture(input).err().unwrap();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert!(error.message.contains("worker"), "{}", error.message);
}

#[tokio::test]
async fn failed_unknown_and_cancelled_builds_leave_the_deploy_unattempted() {
    for (failure, kind) in [
        ("failed", "failed"),
        ("cancelled", "failed"),
        ("unknown", "unknown"),
    ] {
        let (root, service, builds) = fixture();
        let mutations = service.mutating_rpcs();
        let work = WorkEvidence(BTreeMap::from([
            ("one".into(), TargetEvidence::Unknown),
            ("two".into(), TargetEvidence::Unattempted),
        ]));
        *builds.terminal.lock().unwrap() = Some(if failure == "unknown" {
            Outcome::Unknown {
                stage: Stage::Building,
                message: "termination unconfirmed".into(),
                work,
                blocker: None,
            }
        } else {
            Outcome::Failed {
                stage: Stage::Building,
                message: format!("Build {failure}"),
                work,
                blocker: None,
            }
        });
        let error = deploy(service, input(&root, vec![git("one", "dockerfile")]))
            .await
            .unwrap_err();
        assert!(
            error
                .message
                .contains("no Service, hook, or volume change was attempted"),
            "{error:?}"
        );
        assert_eq!(error.details.pointer("/preparation/kind").unwrap(), kind);
        assert_eq!(
            error.details.pointer("/preparation/stage").unwrap(),
            "Building"
        );
        assert_eq!(
            error.details.pointer("/preparation/work/one").unwrap(),
            "Unknown"
        );
        assert_eq!(mutations.load(Ordering::SeqCst), 0);
        assert!(builds.pulls.lock().unwrap().is_empty());
        assert!(builds.opened.lock().unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn incompatible_application_platform_refuses_before_transfer_or_mutations() {
    for (architecture, platform) in [("aarch64", "linux/amd64"), ("armv6l", "linux/arm/v7")] {
        let (root, service, builds) = fixture();
        let mutations = service.mutating_rpcs();
        *builds.platforms.lock().unwrap() = Some(vec![platform.into()]);
        let mut destination = machine('b', "application");
        destination.machine.accepts_builds = false;
        destination.machine.runtime.architecture = architecture.into();
        let mut builder = machine('a', "builder");
        builder.machine.accepts_services = false;
        let service = service.with_machines(vec![builder, destination]);
        let error = deploy(service, input(&root, vec![git("one", "dockerfile")]))
            .await
            .unwrap_err()
            .message;
        assert!(
            error.contains(platform) && error.contains(architecture),
            "{error}"
        );
        assert_eq!(mutations.load(Ordering::SeqCst), 0);
        assert!(builds.pulls.lock().unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn remote_deploy_accepts_matching_non_primary_architectures() {
    for (architecture, platform) in [
        ("x86", "linux/386"),
        ("arm", "linux/arm/v7"),
        ("powerpc", "linux/ppc"),
        ("powerpc64", "linux/ppc64"),
        ("ppc64le", "linux/ppc64le"),
        ("s390x", "linux/s390x"),
        ("riscv64", "linux/riscv64"),
        ("mips64el", "linux/mips64le"),
        ("loongarch64", "linux/loong64"),
    ] {
        let (root, service, builds) = fixture();
        let created = service.created_specs();
        *builds.platforms.lock().unwrap() = Some(vec![platform.into()]);
        let mut builder = machine('a', "builder");
        builder.machine.accepts_services = false;
        let mut destination = machine('b', "application");
        destination.machine.accepts_builds = false;
        destination.machine.runtime.architecture = architecture.into();
        deploy(
            service.with_machines(vec![builder, destination]),
            input(&root, vec![git("one", "dockerfile")]),
        )
        .await
        .unwrap_or_else(|error| panic!("{architecture}/{platform}: {error:?}"));
        assert!(!created.lock().unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn preparation_derives_railpack_platforms_from_the_machines_a_service_may_run_on() {
    let mut builder = machine('a', "builder");
    builder.machine.runtime.architecture = "x86_64".into();
    let mut arm = machine('b', "application");
    arm.machine.accepts_builds = false;
    arm.machine.runtime.architecture = "aarch64".into();
    for (builder_runs_services, expected) in [
        (false, vec!["linux/arm64"]),
        (true, vec!["linux/amd64", "linux/arm64"]),
    ] {
        let (root, service, builds) = fixture();
        let created = service.created_specs();
        let expected = expected
            .iter()
            .map(|platform| (*platform).to_owned())
            .collect::<Vec<_>>();
        *builds.platforms.lock().unwrap() = Some(expected.clone());
        builds
            .workers
            .lock()
            .unwrap()
            .insert(builder.machine.id, expected.clone());
        fs::remove_file(root.join("Dockerfile")).unwrap();
        builder.machine.accepts_services = builder_runs_services;
        deploy(
            service.with_machines(vec![builder.clone(), arm.clone()]),
            input(&root, vec![git("one", "railpack")]),
        )
        .await
        .unwrap();
        let definitions = builds.definitions.lock().unwrap();
        assert_eq!(definitions.len(), 1);
        assert_eq!(
            definitions
                .first()
                .unwrap()
                .targets
                .first()
                .unwrap()
                .platforms,
            expected
        );
        assert!(!created.lock().unwrap().is_empty());
        drop(definitions);
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn two_services_images_deliver_at_once() {
    let (root, service, builds) = fixture();
    // Each pull answers only once the other has started, so one after the other never ends.
    *builds.pull_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Barrier::new(2)));
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        deploy(
            service,
            input(
                &root,
                vec![git("one", "dockerfile"), git("two", "dockerfile")],
            ),
        ),
    )
    .await
    .expect("one Service's delivery waited on the other's")
    .unwrap();
    assert_eq!(builds.pulls.lock().unwrap().len(), 2);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_slow_destination_does_not_hold_back_a_fast_ones_delivery() {
    let (root, service, builds) = fixture();
    let native = |hex, name| {
        let mut machine = machine(hex, name);
        machine.machine.runtime.architecture = "x86_64".into();
        machine
    };
    let (source, fast, slow) = (
        native('a', "builder"),
        native('b', "fast"),
        native('c', "slow"),
    );
    let image = ployz_build::BuiltImage {
        reference: format!("sha256:{}", "4".repeat(64)),
        tags: vec!["registry.invalid/shared:latest".into()],
        platforms: vec!["linux/amd64".into()],
        location: "unix:///var/run/docker.sock".into(),
    };
    builds.stores.lock().unwrap().insert(
        source.machine.id,
        MachineImages {
            containerd_store: true,
            images: vec![ployz_core::ImageSummary {
                id: image.reference.clone(),
                repo_tags: Vec::new(),
                created: 0,
                size: 1,
                containers: 0,
                platforms: vec!["linux/amd64".into()],
                last_tagged: None,
            }],
            docker_root: None,
        },
    );
    // The slow Machine's pull answers only after the fast one is reported delivered.
    let release = Arc::new(tokio::sync::Notify::new());
    builds
        .pull_holds
        .lock()
        .unwrap()
        .insert(slow.machine.id, release.clone());
    let machines = vec![source.clone(), fast.clone(), slow.clone()];
    let (mut client, server) = connected(service.with_machines(machines.clone())).await;
    let delivered = std::sync::Mutex::new(Vec::new());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        crate::image::push_from_machine_using_machines(
            &mut client,
            &image,
            "registry.invalid/shared:latest",
            source.machine.id,
            &[slow.machine.id.to_string(), fast.machine.id.to_string()],
            &machines,
            &tokio_util::sync::CancellationToken::new(),
            &|machine_id| {
                delivered.lock().unwrap().push(machine_id);
                if machine_id == fast.machine.id {
                    release.notify_one();
                }
            },
        ),
    )
    .await
    .expect("the fast destination's delivery waited on the slow one")
    .unwrap();
    assert_eq!(
        *delivered.lock().unwrap(),
        [fast.machine.id, slow.machine.id]
    );
    assert_eq!(result.successes.len(), 2);
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn remote_transfer_keeps_exact_source_successes_failures_and_omissions() {
    let (root, service, builds) = fixture();
    let native = |hex, name| {
        let mut machine = machine(hex, name);
        machine.machine.runtime.architecture = "x86_64".into();
        machine
    };
    let source = native('a', "builder");
    let failed = native('b', "failed");
    let success = native('c', "success");
    let missing = ployz_core::MachineObservation::new(
        machine('d', "missing").machine,
        MembershipObservation::Down,
    );
    // No built variant runs here, so the source cannot serve it.
    let mut foreign = machine('e', "foreign");
    foreign.machine.runtime.architecture = "riscv64".into();
    let image = ployz_build::BuiltImage {
        reference: format!("sha256:{}", "1".repeat(64)),
        tags: vec![
            "auxiliary.test:5000/other:extra".into(),
            "registry.invalid/shared:latest".into(),
        ],
        platforms: vec!["linux/amd64".into()],
        location: "unix:///var/run/docker.sock".into(),
    };
    builds.stores.lock().unwrap().insert(
        source.machine.id,
        MachineImages {
            containerd_store: true,
            images: vec![ployz_core::ImageSummary {
                id: format!("sha256:{}", "1".repeat(64)),
                // The requested tag now points elsewhere; only content proves identity.
                repo_tags: vec!["registry.invalid/shared:retained".into()],
                created: 0,
                size: 1,
                containers: 0,
                platforms: vec!["linux/amd64".into()],
                last_tagged: None,
            }],
            docker_root: None,
        },
    );
    builds.pull_failures.lock().unwrap().insert(
        failed.machine.id,
        RpcError::unsupported("containerd image store unavailable"),
    );
    let (mut client, server) = connected(service.with_machines(vec![
        source.clone(),
        failed.clone(),
        success.clone(),
        missing.clone(),
        foreign.clone(),
    ]))
    .await;
    let result = crate::image::push_from_machine(
        &mut client,
        &image,
        "registry.invalid/shared:latest",
        source.machine.id,
        &[],
        &tokio_util::sync::CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        result
            .successes
            .iter()
            .map(|success| success.machine_id)
            .collect::<Vec<_>>(),
        [source.machine.id, success.machine.id]
    );
    assert_eq!(result.failures.len(), 2);
    assert_eq!(
        result.failures.first().unwrap().machine_id,
        failed.machine.id
    );
    assert!(
        error_chain::row(&result.failures.first().unwrap().error)
            .contains("containerd image store")
    );
    let unserved = result.failures.get(1).unwrap();
    assert_eq!(unserved.machine_id, foreign.machine.id);
    assert!(
        matches!(&unserved.error, crate::image::PushError::VariantUnavailable { platform, .. } if platform == "riscv64"),
        "{}",
        unserved.error
    );
    assert_eq!(result.omissions, [missing.machine.id]);
    let pulls = builds.pulls.lock().unwrap().clone();
    assert_eq!(
        pulls.len(),
        3,
        "the unserved Machine was never asked to pull"
    );
    assert!(pulls.iter().all(|(_, pull)| {
        pull.pull.image()
            == image
                .repository_reference("registry.invalid/shared:latest")
                .unwrap()
            && pull.source.management_address == source.machine.management_address()
            && pull.platform == "linux/amd64"
    }));
    builds
        .stores
        .lock()
        .unwrap()
        .get_mut(&source.machine.id)
        .unwrap()
        .containerd_store = false;
    assert!(matches!(
        crate::image::push_from_machine(
            &mut client,
            &image,
            "registry.invalid/shared:latest",
            source.machine.id,
            &[success.machine.id.to_string()],
            &tokio_util::sync::CancellationToken::new(),
        )
        .await,
        Err(crate::image::PushError::UnsupportedImageStore)
    ));
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_partial_source_is_refused_and_each_destination_names_its_variant() {
    let (root, service, builds) = fixture();
    let observed = |hex, name, architecture: &str| {
        let mut machine = machine(hex, name);
        machine.machine.runtime.architecture = architecture.into();
        machine
    };
    let source = observed('a', "builder", "x86_64");
    let amd64 = observed('b', "amd64", "x86_64");
    let arm64 = observed('c', "arm64", "aarch64");
    let image = ployz_build::BuiltImage {
        reference: format!("sha256:{}", "3".repeat(64)),
        tags: vec!["registry.invalid/shared:latest".into()],
        platforms: vec!["linux/amd64".into(), "linux/arm64".into()],
        location: "unix:///var/run/docker.sock".into(),
    };
    let store = |platforms: &[&str]| MachineImages {
        containerd_store: true,
        images: vec![ployz_core::ImageSummary {
            id: image.reference.clone(),
            // The requested tag now points elsewhere; only content proves identity.
            repo_tags: vec!["registry.invalid/shared:retained".into()],
            created: 0,
            size: 1,
            containers: 0,
            platforms: platforms
                .iter()
                .map(|platform| (*platform).to_owned())
                .collect(),
            last_tagged: None,
        }],
        docker_root: None,
    };
    // The prototype's partial peer: the index is listed, ARM64 data is absent.
    builds
        .stores
        .lock()
        .unwrap()
        .insert(source.machine.id, store(&["linux/amd64"]));
    let (mut client, server) =
        connected(service.with_machines(vec![source.clone(), amd64.clone(), arm64.clone()])).await;
    let cancellation = tokio_util::sync::CancellationToken::new();
    let error = crate::image::push_from_machine(
        &mut client,
        &image,
        "registry.invalid/shared:latest",
        source.machine.id,
        &[],
        &cancellation,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&error, crate::image::PushError::BuildIncomplete { missing, .. } if missing == &["linux/arm64"]),
        "{error}"
    );
    assert!(builds.pulls.lock().unwrap().is_empty());

    builds
        .stores
        .lock()
        .unwrap()
        .insert(source.machine.id, store(&["linux/amd64", "linux/arm64/v8"]));
    let result = crate::image::push_from_machine(
        &mut client,
        &image,
        "registry.invalid/shared:latest",
        source.machine.id,
        &[amd64.machine.id.to_string(), arm64.machine.id.to_string()],
        &cancellation,
    )
    .await
    .unwrap();
    assert!(result.failures.is_empty() && result.omissions.is_empty());
    let pulls = builds.pulls.lock().unwrap();
    let platform = |id| {
        pulls
            .iter()
            .find(|(machine, _)| *machine == id)
            .unwrap()
            .1
            .platform
            .clone()
    };
    assert_eq!(platform(amd64.machine.id), "linux/amd64");
    assert_eq!(platform(arm64.machine.id), "linux/arm64/v8");
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn deploy_pulls_only_from_a_peer_that_holds_the_destinations_variant() {
    let (root, service, builds) = fixture();
    let observed = |hex, name, architecture: &str| {
        let mut machine = machine(hex, name);
        machine.machine.runtime.architecture = architecture.into();
        machine
    };
    let destination = observed('a', "destination", "x86_64");
    let partial = observed('b', "partial", "aarch64");
    let complete = observed('c', "complete", "x86_64");
    // By digest: a client copies a tag only to the Server it enters with Full access.
    let image = &format!("docker.io/library/busybox@sha256:{}", "4".repeat(64));
    let store = |platforms: &[&str]| MachineImages {
        containerd_store: true,
        images: vec![ployz_core::ImageSummary {
            id: format!("sha256:{}", "4".repeat(64)),
            repo_tags: vec!["docker.io/library/busybox:1.37.0".into()],
            created: 0,
            size: 1,
            containers: 0,
            platforms: platforms
                .iter()
                .map(|platform| (*platform).to_owned())
                .collect(),
            last_tagged: None,
        }],
        docker_root: None,
    };
    // The image is listed on both peers; only one holds the AMD64 content.
    builds
        .stores
        .lock()
        .unwrap()
        .insert(partial.machine.id, store(&["linux/arm64"]));
    let (client, server) = connected(service.with_machines(vec![
        destination.clone(),
        partial.clone(),
        complete.clone(),
    ]))
    .await;
    crate::image::ensure_cluster_image(
        &client,
        &crate::image::ImageHolders::default(),
        &destination.machine.id,
        image,
        ployz_core::PullPolicy::Never,
    )
    .await
    .unwrap();
    assert!(
        builds.pulls.lock().unwrap().is_empty(),
        "an image without the destination's variant is not a source"
    );

    builds
        .stores
        .lock()
        .unwrap()
        .insert(complete.machine.id, store(&["linux/amd64", "linux/arm64"]));
    crate::image::ensure_cluster_image(
        &client,
        &crate::image::ImageHolders::default(),
        &destination.machine.id,
        image,
        ployz_core::PullPolicy::Missing,
    )
    .await
    .unwrap();
    let pulls = builds.pulls.lock().unwrap().clone();
    assert_eq!(pulls.len(), 1);
    let (target, pull) = pulls.first().unwrap();
    assert_eq!(*target, destination.machine.id);
    assert_eq!(pull.pull.image(), image);
    assert_eq!(pull.platform, "linux/amd64");
    assert_eq!(
        pull.source.management_address,
        complete.machine.management_address()
    );
    assert_eq!(
        builds.opened.lock().unwrap().as_slice(),
        [complete.machine.id]
    );

    // The destination now holds it, so a second Deploy step pulls nothing.
    crate::image::ensure_cluster_image(
        &client,
        &crate::image::ImageHolders::default(),
        &destination.machine.id,
        image,
        ployz_core::PullPolicy::Missing,
    )
    .await
    .unwrap();
    assert_eq!(builds.pulls.lock().unwrap().len(), 1);
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

fn pinned_busybox() -> (String, impl Fn(&[&str]) -> MachineImages) {
    let image = format!("docker.io/library/busybox@sha256:{}", "4".repeat(64));
    let store = |platforms: &[&str]| MachineImages {
        containerd_store: true,
        images: vec![ployz_core::ImageSummary {
            id: format!("sha256:{}", "4".repeat(64)),
            repo_tags: vec!["docker.io/library/busybox:1.37.0".into()],
            created: 0,
            size: 1,
            containers: 0,
            platforms: platforms
                .iter()
                .map(|platform| (*platform).to_owned())
                .collect(),
            last_tagged: None,
        }],
        docker_root: None,
    };
    (image, store)
}

fn running_on(hex: char, name: &str, architecture: &str) -> ployz_core::MachineObservation {
    let mut machine = machine(hex, name);
    machine.machine.runtime.architecture = architecture.into();
    machine
}

#[tokio::test]
async fn a_pinned_miss_reads_the_servers_running_it_rather_than_every_server() {
    let (root, service, builds) = fixture();
    let (image, store) = pinned_busybox();
    let destination = running_on('a', "destination", "x86_64");
    let arm = running_on('b', "arm", "aarch64");
    let runner = running_on('c', "runner", "x86_64");
    let bystanders =
        ['d', 'e', 'f'].map(|hex| running_on(hex, &format!("bystander-{hex}"), "x86_64"));
    builds.stores.lock().unwrap().extend(
        [
            (arm.machine.id, store(&["linux/arm64"])),
            (runner.machine.id, store(&["linux/amd64"])),
        ]
        .into_iter()
        .chain(
            bystanders
                .iter()
                .map(|bystander| (bystander.machine.id, store(&["linux/amd64"]))),
        ),
    );
    let (client, server) = connected(
        service.with_machines(
            [destination.clone(), arm.clone(), runner.clone()]
                .into_iter()
                .chain(bystanders)
                .collect(),
        ),
    )
    .await;

    crate::image::ensure_cluster_image(
        &client,
        &crate::image::ImageHolders::hinted_by(crate::image::ImageHints::running(
            &image,
            [arm.machine.id, runner.machine.id],
        )),
        &destination.machine.id,
        &image,
        ployz_core::PullPolicy::Missing,
    )
    .await
    .unwrap();

    let pulls = builds.pulls.lock().unwrap().clone();
    assert_eq!(pulls.len(), 1);
    assert_eq!(pulls.first().unwrap().1.platform, "linux/amd64");
    assert_eq!(
        builds.opened.lock().unwrap().as_slice(),
        [runner.machine.id]
    );
    assert_eq!(
        builds.listed.lock().unwrap().as_slice(),
        [destination.machine.id, runner.machine.id]
    );
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_stale_hint_leaves_a_missing_image_to_the_registry_and_a_never_image_to_any_peer() {
    let (root, service, builds) = fixture();
    let (image, store) = pinned_busybox();
    let destination = running_on('a', "destination", "x86_64");
    let stale = running_on('b', "stale", "x86_64");
    let peer = running_on('c', "peer", "x86_64");
    builds
        .stores
        .lock()
        .unwrap()
        .insert(peer.machine.id, store(&["linux/amd64"]));
    let (client, server) =
        connected(service.with_machines(vec![destination.clone(), stale.clone(), peer.clone()]))
            .await;
    let ensure = |policy| {
        let client = client.clone();
        let image = image.clone();
        async move {
            crate::image::ensure_cluster_image(
                &client,
                &crate::image::ImageHolders::hinted_by(crate::image::ImageHints::running(
                    &image,
                    [stale.machine.id],
                )),
                &destination.machine.id,
                &image,
                policy,
            )
            .await
        }
    };

    ensure(ployz_core::PullPolicy::Missing).await.unwrap();
    assert!(builds.pulls.lock().unwrap().is_empty());
    assert_eq!(
        builds.listed.lock().unwrap().as_slice(),
        [destination.machine.id, stale.machine.id]
    );

    ensure(ployz_core::PullPolicy::Never).await.unwrap();
    assert_eq!(builds.opened.lock().unwrap().as_slice(), [peer.machine.id]);
    assert_eq!(builds.pulls.lock().unwrap().len(), 1);
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_failed_registry_pull_after_a_stale_hint_copies_from_any_peer() {
    let (root, service, builds) = fixture();
    let (image, store) = pinned_busybox();
    let destination = running_on('a', "destination", "x86_64");
    let stale = running_on('b', "stale", "x86_64");
    let peer = running_on('c', "peer", "x86_64");
    builds
        .stores
        .lock()
        .unwrap()
        .insert(peer.machine.id, store(&["linux/amd64"]));
    let (client, server) = connected(
        service
            .with_machines(vec![destination.clone(), stale.clone(), peer.clone()])
            .fail_pulls_on(destination.machine.id),
    )
    .await;

    crate::image::pull_cluster_image(
        &client,
        &crate::image::ImageHolders::hinted_by(crate::image::ImageHints::running(
            &image,
            [stale.machine.id],
        )),
        &destination.machine.id,
        &image,
        ployz_core::PullPolicy::Missing,
        None,
    )
    .await
    .unwrap();

    assert_eq!(builds.opened.lock().unwrap().as_slice(), [peer.machine.id]);
    assert_eq!(builds.pulls.lock().unwrap().len(), 1);
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_never_image_reads_every_server_whatever_the_hints() {
    let (root, service, builds) = fixture();
    let (image, store) = pinned_busybox();
    let destination = running_on('a', "destination", "x86_64");
    let runner = running_on('b', "runner", "x86_64");
    let peer = running_on('c', "peer", "x86_64");
    builds.stores.lock().unwrap().extend([
        (runner.machine.id, store(&["linux/amd64"])),
        (peer.machine.id, store(&["linux/amd64"])),
    ]);
    let (client, server) =
        connected(service.with_machines(vec![destination.clone(), runner.clone(), peer.clone()]))
            .await;

    crate::image::ensure_cluster_image(
        &client,
        &crate::image::ImageHolders::hinted_by(crate::image::ImageHints::running(
            &image,
            [runner.machine.id],
        )),
        &destination.machine.id,
        &image,
        ployz_core::PullPolicy::Never,
    )
    .await
    .unwrap();

    let listed = builds.listed.lock().unwrap().clone();
    assert!(listed.contains(&peer.machine.id), "{listed:?}");
    assert_eq!(builds.pulls.lock().unwrap().len(), 1);
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn builder_selection_filters_observations_without_using_service_policy_or_cpu_architecture() {
    let (root, service, builds) = fixture();
    let mut builder = machine('a', "builder");
    builder.machine.accepts_services = false;
    builder.machine.accepts_ingress = false;
    builder.machine.runtime.architecture = "unreported".into();
    let mut disabled = machine('b', "disabled");
    disabled.machine.accepts_builds = false;
    let mut down = machine('c', "down");
    down.membership = MembershipObservation::Down;
    let (mut client, server) =
        connected(service.with_machines(vec![builder.clone(), disabled, down])).await;
    let visible = client.machines().await.unwrap();
    assert_eq!(
        crate::sdk::prepare::select_build_machine(
            &mut client,
            (
                &build_targets(&["linux/amd64"]),
                crate::sdk::prepare::BuildRoute::Upload(ployz_build::Access::Full)
            ),
            &visible,
            Default::default(),
            &Default::default()
        )
        .await
        .unwrap()
        .machine
        .id,
        builder.machine.id
    );
    assert!(builds.definitions.lock().unwrap().is_empty());
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn builder_selection_reports_missing_capability() {
    let (root, mut service, builds) = fixture();
    service.builds = None;
    let mut disabled = machine('b', "builder");
    disabled.machine.accepts_builds = false;
    let mut down = machine('c', "down");
    down.membership = MembershipObservation::Down;
    let (mut client, server) =
        connected(service.with_machines(vec![machine('a', "builder"), disabled, down])).await;
    let visible = client.machines().await.unwrap();
    let error = crate::sdk::prepare::select_build_machine(
        &mut client,
        (
            &build_targets(&["linux/amd64"]),
            crate::sdk::prepare::BuildRoute::Upload(ployz_build::Access::Full),
        ),
        &visible,
        Default::default(),
        &Default::default(),
    )
    .await
    .err()
    .unwrap()
    .to_string();
    for reason in [
        "does not support remote Builds",
        "does not accept Builds",
        "Down",
    ] {
        assert!(error.contains(reason), "{error}");
    }
    assert!(builds.definitions.lock().unwrap().is_empty());
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn failed_builder_selection_records_why_each_machine_was_rejected_without_command_output() {
    let (root, service, builds) = fixture();
    let checker = machine('a', "checker");
    let mut disabled = machine('b', "disabled");
    disabled.machine.accepts_builds = false;
    builds.check_failures.lock().unwrap().insert(
        checker.machine.id,
        "buildx: failed to authorize: https://registry.example/token?secret=hunter2".into(),
    );
    let (mut client, server) = connected(service.with_machines(vec![checker, disabled])).await;
    let visible = client.machines().await.unwrap();
    let selection = crate::sdk::prepare::select_build_machine(
        &mut client,
        (
            &build_targets(&["linux/amd64"]),
            crate::sdk::prepare::BuildRoute::Upload(ployz_build::Access::Full),
        ),
        &visible,
        Default::default(),
        &Default::default(),
    )
    .await
    .err()
    .unwrap();
    let error = crate::sdk::preparation_error(
        crate::sdk::prepare::PreparationError::Selection(selection),
        false,
    );
    let recorded = ployz_store::Failure::from(&error);
    assert_eq!(
        recorded.reason,
        "No eligible Build Machine was selected; no build was started."
    );
    let cause = recorded.cause.last().expect("a cause names the rejections");
    assert!(!cause.contains("hunter2"), "{cause}");
    for reason in [
        "Server checker",
        "its build capability check failed",
        "Server disabled",
        "builds are turned off",
    ] {
        assert!(cause.contains(reason), "{cause}");
    }
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_server_that_cant_build_says_why_and_what_to_do_without_dockers_words() {
    let (root, service, builds) = fixture();
    let checker = machine('a', "checker");
    builds.check_failures.lock().unwrap().insert(
        checker.machine.id,
        "Ployz Builds require Docker's containerd image store; docker info: hunter2".into(),
    );
    builds.check_blockers.lock().unwrap().insert(
        checker.machine.id,
        ployz_build::remote::BuildBlocker::ContainerdStore,
    );
    let (mut client, server) = connected(service.with_machines(vec![checker])).await;
    let visible = client.machines().await.unwrap();
    let selection = crate::sdk::prepare::select_build_machine(
        &mut client,
        (
            &build_targets(&["linux/amd64"]),
            crate::sdk::prepare::BuildRoute::Upload(ployz_build::Access::Full),
        ),
        &visible,
        Default::default(),
        &Default::default(),
    )
    .await
    .err()
    .unwrap();
    let error = crate::sdk::preparation_error(
        crate::sdk::prepare::PreparationError::Selection(selection),
        false,
    );
    let cause = ployz_store::Failure::from(&error)
        .cause
        .last()
        .cloned()
        .expect("a cause names the rejections");
    assert!(
        cause.contains(&format!(
            "Server checker ({}): {}",
            machine('a', "checker").machine.id,
            ployz_build::remote::BuildBlocker::ContainerdStore.public()
        )),
        "{cause}"
    );
    assert!(!cause.contains("hunter2"), "{cause}");
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_machine_that_enforces_device_approval_is_rejected_by_saying_so() {
    let (root, service, builds) = fixture();
    let enforcing = machine('a', "enforcing");
    builds.check_failures.lock().unwrap().insert(
        enforcing.machine.id,
        ployz_core::BUILD_REFUSED_BY_ENFORCEMENT.into(),
    );
    let (mut client, server) = connected(service.with_machines(vec![enforcing])).await;
    let visible = client.machines().await.unwrap();
    let selection = crate::sdk::prepare::select_build_machine(
        &mut client,
        (
            &build_targets(&["linux/amd64"]),
            crate::sdk::prepare::BuildRoute::Upload(ployz_build::Access::Full),
        ),
        &visible,
        Default::default(),
        &Default::default(),
    )
    .await
    .err()
    .unwrap();
    let error = crate::sdk::preparation_error(
        crate::sdk::prepare::PreparationError::Selection(selection),
        false,
    );
    let recorded = ployz_store::Failure::from(&error);
    let cause = recorded.cause.last().expect("a cause names the rejections");
    assert!(
        cause.contains("Server enforcing")
            && cause.contains(ployz_core::BUILD_REFUSED_BY_ENFORCEMENT),
        "{cause}"
    );
    assert!(!cause.contains("capability check failed"), "{cause}");
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn builder_selection_requires_one_worker_for_every_command_target_before_upload() {
    let (root, service, builds) = fixture();
    let amd = machine('a', "amd");
    let arm = machine('b', "arm");
    *builds.workers.lock().unwrap() = BTreeMap::from([
        (amd.machine.id, vec!["linux/amd64".into()]),
        (arm.machine.id, vec!["linux/arm64".into()]),
    ]);
    let (mut client, server) =
        connected(service.with_machines(vec![amd.clone(), arm.clone()])).await;
    let visible = client.machines().await.unwrap();
    let selected = crate::sdk::prepare::select_build_machine(
        &mut client,
        (
            &build_targets(&["linux/arm64"]),
            crate::sdk::prepare::BuildRoute::Upload(ployz_build::Access::Full),
        ),
        &visible,
        Default::default(),
        &Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(selected.machine.id, arm.machine.id);
    let targets = build_targets(&["linux/amd64", "linux/arm64"]);
    let error = crate::sdk::prepare::select_build_machine(
        &mut client,
        (
            &targets,
            crate::sdk::prepare::BuildRoute::Upload(ployz_build::Access::Full),
        ),
        &visible,
        Default::default(),
        &Default::default(),
    )
    .await
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("cannot build linux/arm64"), "{error}");
    assert!(error.contains("cannot build linux/amd64"), "{error}");
    assert!(builds.definitions.lock().unwrap().is_empty());
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

/// Build one Service through the SDK and return the Selected event's Machine and reason.
async fn selected_by_build(
    session: &crate::sdk::Session,
    input: crate::sdk::PreparationInput,
) -> (String, Value) {
    let running = session.build(input, None).unwrap();
    let mut selected = None;
    while let Some(event) = running.next().await {
        if let Some(builder) = event.get("Selected") {
            selected = Some((
                builder
                    .pointer("/machine/name")
                    .and_then(Value::as_str)
                    .unwrap()
                    .to_owned(),
                builder.get("reason").unwrap().clone(),
            ));
        }
    }
    running.finished().await.unwrap();
    selected.expect("every build selects a Machine")
}

fn two_builders() -> (PathBuf, DeployService) {
    let (root, service, _) = fixture();
    let mut spare = machine('c', "spare");
    spare.machine.accepts_services = false;
    let service = service.with_machines(vec![
        machine('a', "builder"),
        {
            let mut application = machine('b', "application");
            application.machine.accepts_builds = false;
            application
        },
        spare,
    ]);
    (root, service)
}

#[tokio::test]
async fn the_server_named_in_the_latest_receipt_builds_the_service_while_it_can() {
    let (root, service) = two_builders();
    let (sdk, server) = session(service.clone()).await;
    // A stale receipt still names the Machine whose build cache is warm.
    let receipt: ployz_build::preparation::BuildReceipt = serde_json::from_value(json!({
        "fingerprint": "0".repeat(64), "variables": "all", "machine_id": "c".repeat(32),
        "image": {"reference": format!("sha256:{}", "f".repeat(64)), "tags": [],
            "platforms": ["linux/amd64"], "location": "unused"}
    }))
    .unwrap();
    let hinted = |index| {
        let mut input = input(&root, vec![git("one", "dockerfile")]);
        input
            .build_receipts
            .insert(ServiceName::parse("one").unwrap(), vec![receipt.clone()]);
        input.build_index = index;
        input
    };
    for index in 0..2 {
        assert_eq!(
            selected_by_build(&sdk, hinted(index)).await,
            ("spare".into(), json!({"kind": "had_cache"}))
        );
    }
    sdk.close().await;
    server.abort();

    // Once the holder stops accepting Builds, the build spreads and says why.
    let mut holder = machine('c', "spare");
    holder.machine.accepts_builds = false;
    let (sdk, server) = session(service.with_machines(vec![machine('a', "builder"), holder])).await;
    assert_eq!(
        selected_by_build(&sdk, hinted(1)).await,
        (
            "builder".into(),
            json!({"kind": "cache_holder_unavailable", "holder": "c".repeat(32), "name": "spare"})
        )
    );
    sdk.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_preferred_server_is_the_clusters_first_choice() {
    let (root, service) = two_builders();
    let preferring = || {
        let mut input = input(&root, vec![git("one", "dockerfile")]);
        input.preferred_machine = Some(machine('c', "spare").machine.id);
        input
    };
    let (sdk, server) = session(service.clone()).await;
    // Index 0 alone would spread to "builder".
    assert_eq!(
        selected_by_build(&sdk, preferring()).await,
        ("spare".into(), json!({"kind": "preferred"}))
    );
    sdk.close().await;
    server.abort();

    // Once it stops accepting Builds, the Cluster chooses without it and says why.
    let mut stopped = machine('c', "spare");
    stopped.machine.accepts_builds = false;
    let (sdk, server) = session(
        service
            .clone()
            .with_machines(vec![machine('a', "builder"), stopped]),
    )
    .await;
    assert_eq!(
        selected_by_build(&sdk, preferring()).await,
        (
            "builder".into(),
            json!({"kind": "preferred_unavailable", "preferred": "c".repeat(32), "name": "spare"})
        )
    );
    sdk.close().await;
    server.abort();
    // Gone from the Cluster: no name to show.
    let (sdk, server) = session(service.with_machines(vec![machine('a', "builder")])).await;
    assert_eq!(
        selected_by_build(&sdk, preferring()).await,
        (
            "builder".into(),
            json!({"kind": "preferred_unavailable", "preferred": "c".repeat(32), "name": null})
        )
    );
    sdk.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn an_attempts_builds_spread_across_servers_that_accept_builds() {
    let (root, service) = two_builders();
    let (session, server) = session(service).await;
    let mut chosen = Vec::new();
    for index in 0..4 {
        let mut input = input(&root, vec![git("one", "dockerfile")]);
        input.build_index = index;
        let (name, reason) = selected_by_build(&session, input).await;
        assert_eq!(reason, json!({"kind": "spread"}));
        chosen.push(name);
    }
    // The Machine without the Builds role is never chosen.
    assert_eq!(chosen, ["builder", "spare", "builder", "spare"]);
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

fn build_targets(platforms: &[&str]) -> Vec<ployz_build::Target> {
    platforms
        .iter()
        .enumerate()
        .map(|(i, platform)| ployz_build::Target {
            name: format!("service{i}"),
            platforms: vec![(*platform).into()],
        })
        .collect()
}

#[tokio::test]
async fn sdk_reuses_unchanged_git_image_when_another_service_changes() {
    let (root, service, builds) = fixture();
    let (address, server) = listening(service).await;
    let session = crate::sdk::connect_connections(
        vec![crate::context::Connection::tcp(address)],
        Arc::new(crate::connect::SystemConnector::default()),
    )
    .await
    .unwrap();
    let mut deployment = json!({
        "namespace": "example", "snapshots": [
            {"config": {"version": 2, "privateDns": "one", "source": {
                "version": 2, "type": "git", "repository": "acme/one", "repositoryId": 42,
                "access": {"type": "public"}, "rootDir": "/", "branch": {"type": "connected", "name": "main"}
            }, "build": {"buildMethod": "dockerfile", "dockerfilePath": "Dockerfile", "command": null},
            "healthcheck": {"type": "none"}, "restartPolicy": "on-failure"}},
            {"config": {"version": 2, "privateDns": "other", "source": {
                "version": 1, "type": "image", "image": "redis:7", "credentials": {"type": "none"}
            }, "healthcheck": {"type": "none"}, "restartPolicy": "on-failure"}}
        ]
    });
    let name: ployz_core::ServiceName = "one".parse().unwrap();
    let input = |deployment, receipts: BTreeMap<_, _>, commit| crate::sdk::PreparationInput {
        deployment,
        sources: BTreeMap::from([(name.clone(), root.clone())]),
        source_commits: BTreeMap::from([(name.clone(), commit)]),
        uploads: BTreeMap::new(),
        build_receipts: receipts
            .into_iter()
            .map(|(service, receipt)| (service, vec![receipt]))
            .collect(),
        build_index: 0,
        preferred_machine: None,
        free: Default::default(),
        pins: BTreeMap::new(),
        source: None,
    };
    let first = session
        .prepare(input(deployment.clone(), BTreeMap::new(), "a".repeat(40)))
        .unwrap()
        .finished()
        .await
        .unwrap();
    let receipts = first.build_receipts().clone();
    assert_eq!(receipts.len(), 1);
    let image = &receipts.get(&name).unwrap().image.reference;
    first.close();
    assert_eq!(builds.definitions.lock().unwrap().len(), 1);
    // The original builder may lose the image; a runtime peer can still serve it.
    builds
        .stores
        .lock()
        .unwrap()
        .remove(&machine('a', "builder").machine.id);
    *deployment
        .pointer_mut("/snapshots/1/config/source/image")
        .unwrap() = json!("redis:8");
    let second = session
        .prepare(input(deployment.clone(), receipts.clone(), "a".repeat(40)))
        .unwrap()
        .finished()
        .await
        .unwrap();
    assert_eq!(
        builds.definitions.lock().unwrap().len(),
        1,
        "unchanged Git source must not start another Build"
    );
    assert_eq!(
        &second.build_receipts().get(&name).unwrap().image.reference,
        image
    );
    assert!(second.preview().operations.iter().any(|row| {
        row.operation
            .spec()
            .is_some_and(|spec| spec.name.as_str() == "other" && spec.container.image == "redis:8")
    }));
    assert_eq!(
        second.build_receipts().get(&name).unwrap().machine_id,
        machine('b', "application").machine.id
    );
    second.close();

    // A missing image must fall back to a Build, even with matching inputs.
    builds.stores.lock().unwrap().clear();
    let missing = session
        .prepare(input(deployment.clone(), receipts.clone(), "a".repeat(40)))
        .unwrap()
        .finished()
        .await
        .unwrap();
    assert_eq!(builds.definitions.lock().unwrap().len(), 2);
    missing.close();
    let changed = session
        .prepare(input(deployment.clone(), receipts.clone(), "b".repeat(40)))
        .unwrap()
        .finished()
        .await
        .unwrap();
    assert_eq!(builds.definitions.lock().unwrap().len(), 3);
    changed.close();
    deployment
        .pointer_mut("/snapshots/0")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("resolvedEnv".into(), json!({"BUILD_VALUE": "changed"}));
    let changed = session
        .prepare(input(deployment.clone(), receipts, "a".repeat(40)))
        .unwrap()
        .finished()
        .await
        .unwrap();
    assert_eq!(builds.definitions.lock().unwrap().len(), 4);
    let mut uncovered = changed.build_receipts().clone();
    uncovered.get_mut(&name).unwrap().image.platforms = vec!["linux/arm64".into()];
    changed.close();
    let uncovered = session
        .prepare(input(deployment.clone(), uncovered, "a".repeat(40)))
        .unwrap()
        .finished()
        .await
        .unwrap();
    assert_eq!(
        builds.definitions.lock().unwrap().len(),
        5,
        "the reused image must cover runtime placement even without an explicit Dockerfile platform"
    );

    // A mixed preparation must build only the new Git Service and preserve the reused one.
    let mut two = deployment.pointer("/snapshots/0").unwrap().clone();
    *two.pointer_mut("/config/privateDns").unwrap() = json!("two");
    deployment
        .get_mut("snapshots")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(two);
    let mut mixed = input(
        deployment,
        uncovered.build_receipts().clone(),
        "a".repeat(40),
    );
    uncovered.close();
    mixed.sources.insert("two".parse().unwrap(), root.clone());
    mixed
        .source_commits
        .insert("two".parse().unwrap(), "a".repeat(40));
    let mixed = session.prepare(mixed).unwrap().finished().await.unwrap();
    assert_eq!(mixed.build_receipts().len(), 2);
    {
        let definitions = builds.definitions.lock().unwrap();
        assert_eq!(definitions.len(), 6);
        assert_eq!(
            definitions.last().unwrap().targets.first().unwrap().name,
            "two"
        );
    }
    mixed.close();
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn one_image_build_returns_the_receipt_prepare_reuses() {
    let (root, service, builds) = fixture();
    let (session, server) = session(service).await;
    let built = session
        .build(input(&root, vec![git("one", "dockerfile")]), None)
        .unwrap()
        .finished()
        .await
        .unwrap();
    let crate::sdk::BuildOutcome::Built { receipt, .. } = built else {
        panic!("an admitted build must finish with a receipt: {built:?}");
    };
    let receipt = *receipt;
    assert_eq!(
        receipt.image.reference,
        format!("sha256:{}", "1".repeat(64))
    );
    assert_eq!(receipt.machine_id, machine('a', "builder").machine.id);
    let name = ServiceName::parse("one").unwrap();
    let mut prepared = input(&root, vec![git("one", "dockerfile")]);
    prepared
        .build_receipts
        .insert(name.clone(), vec![receipt.clone()]);
    let prepared = session.prepare(prepared).unwrap().finished().await.unwrap();
    assert_eq!(
        builds.definitions.lock().unwrap().len(),
        1,
        "prepare must reuse the receipt instead of building again"
    );
    assert_eq!(
        prepared.build_receipts().get(&name).unwrap().fingerprint,
        receipt.fingerprint
    );
    prepared.close();

    // Anything but one Git Service with its commit is refused before building.
    let two = input(
        &root,
        vec![git("one", "dockerfile"), git("two", "dockerfile")],
    );
    let error = session
        .build(two, None)
        .unwrap()
        .finished()
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert_eq!(builds.definitions.lock().unwrap().len(), 1);
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

/// An uploaded Service with no source of its own: `source` is Empty.
#[expect(clippy::indexing_slicing, reason = "A fixed fixture.")]
fn uploaded(root: &Path, with_source: bool) -> crate::sdk::PreparationInput {
    let mut snapshot = git("one", "dockerfile");
    snapshot["config"]["source"] = json!({"type": "empty", "version": 1, "rootDir": "/"});
    let name = ServiceName::parse("one").unwrap();
    crate::sdk::PreparationInput {
        deployment: json!({"namespace": "example", "snapshots": [snapshot]}),
        sources: if with_source {
            BTreeMap::from([(name.clone(), root.to_owned())])
        } else {
            BTreeMap::new()
        },
        source_commits: BTreeMap::new(),
        uploads: BTreeMap::from([(
            name,
            ployz_core::UploadDigest::parse(ployz_build::checkout::content_digest(root).unwrap())
                .unwrap(),
        )]),
        build_receipts: BTreeMap::new(),
        build_index: 0,
        preferred_machine: None,
        free: Default::default(),
        pins: BTreeMap::new(),
        source: None,
    }
}

#[tokio::test]
#[expect(
    clippy::indexing_slicing,
    reason = "Fixed fixtures; a missing entry must fail the test."
)]
async fn an_upload_without_its_source_is_served_only_by_a_usable_receipt() {
    let (root, service, builds) = fixture();
    let (session, server) = session(service).await;
    let name = ServiceName::parse("one").unwrap();
    let built = session
        .prepare(uploaded(&root, true))
        .unwrap()
        .finished()
        .await
        .unwrap();
    let receipts: BTreeMap<_, _> = built
        .build_receipts()
        .iter()
        .map(|(service, receipt)| (service.clone(), vec![receipt.clone()]))
        .collect();
    built.close();
    assert_eq!(builds.definitions.lock().unwrap().len(), 1);

    // Build and prepare both reuse the held image without the upload.
    let mut sourceless = uploaded(&root, false);
    sourceless.build_receipts = receipts.clone();
    let crate::sdk::BuildOutcome::Built {
        receipt,
        reused: true,
    } = session
        .build(sourceless, None)
        .unwrap()
        .finished()
        .await
        .unwrap()
    else {
        panic!("a usable receipt serves the build, and says it reused");
    };
    assert_eq!(receipt.fingerprint, receipts[&name][0].fingerprint);
    let mut sourceless = uploaded(&root, false);
    sourceless.build_receipts = receipts.clone();
    let reused = session
        .prepare(sourceless)
        .unwrap()
        .finished()
        .await
        .unwrap();
    assert_eq!(
        reused.build_receipts()[&name].fingerprint,
        receipt.fingerprint
    );
    assert!(reused.preview().operations.iter().any(|row| {
        row.operation
            .spec()
            .is_some_and(|spec| spec.container.image.contains(&receipt.image.reference))
    }));
    reused.close();
    assert_eq!(
        builds.definitions.lock().unwrap().len(),
        1,
        "nothing rebuilt"
    );

    // An image that no longer runs on every placement, or is gone, needs a new upload.
    let mut incompatible = receipts.clone();
    incompatible.get_mut(&name).unwrap()[0].image.platforms = vec!["linux/arm64".into()];
    // ...unless a later candidate still serves it.
    let mut sourceless = uploaded(&root, false);
    sourceless.build_receipts = BTreeMap::from([(
        name.clone(),
        vec![incompatible[&name][0].clone(), receipts[&name][0].clone()],
    )]);
    let fallback = session
        .prepare(sourceless)
        .unwrap()
        .finished()
        .await
        .unwrap();
    assert_eq!(
        fallback.build_receipts()[&name].image.platforms,
        receipts[&name][0].image.platforms
    );
    fallback.close();
    let gone = || builds.stores.lock().unwrap().clear();
    for (receipts, before) in [(incompatible, (&|| {}) as &dyn Fn()), (receipts, &gone)] {
        before();
        let mut sourceless = uploaded(&root, false);
        sourceless.build_receipts = receipts;
        let error = session
            .prepare(sourceless)
            .unwrap()
            .finished()
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, RpcErrorCode::NotFound, "{error:?}");
        assert_eq!(error.details["preparation"]["services"], json!(["one"]));
    }
    assert_eq!(builds.definitions.lock().unwrap().len(), 1);
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "A fixed fixture.")]
async fn a_settings_only_deploy_of_an_upload_rebuilds_from_the_held_upload() {
    let (root, service, builds) = fixture();
    fs::remove_file(root.join("Dockerfile")).unwrap();
    let railpack = |greeting: &str| {
        let mut input = uploaded(&root, true);
        let snapshot = &mut input.deployment["snapshots"][0];
        snapshot["config"]["build"]["buildMethod"] = json!("railpack");
        snapshot["resolvedEnv"] = json!({"GREETING": greeting});
        input
    };
    let (session, server) = session(service).await;
    let built = session
        .prepare(railpack("hello"))
        .unwrap()
        .finished()
        .await
        .unwrap();
    let receipts: BTreeMap<_, _> = built
        .build_receipts()
        .iter()
        .map(|(service, receipt)| (service.clone(), vec![receipt.clone()]))
        .collect();
    built.close();
    let name = ServiceName::parse("one").unwrap();

    // Cloud still holds the upload, so the variable change rebuilds from it.
    let mut changed = railpack("hello-staging");
    changed.build_receipts = receipts.clone();
    let deployed = session.prepare(changed).unwrap().finished().await.unwrap();
    assert_eq!(
        builds.definitions.lock().unwrap().len(),
        2,
        "a Railpack build reads every variable, so a new value rebuilds"
    );
    assert_ne!(
        deployed.build_receipts()[&name].fingerprint,
        receipts[&name][0].fingerprint,
        "the new image's build inputs hold the new value"
    );
    assert!(deployed.preview().operations.iter().any(|row| {
        row.operation.spec().is_some_and(|spec| {
            spec.container
                .environment
                .get("GREETING")
                .and_then(EnvValue::text)
                == Some("hello-staging")
        })
    }));
    deployed.close();

    // Cloud released the upload before the run read it: an unchanged build still reuses
    // its image, and a changed one needs a new upload, which the run records as such.
    let mut unchanged = railpack("hello");
    unchanged.sources.clear();
    unchanged.build_receipts = receipts.clone();
    session
        .prepare(unchanged)
        .unwrap()
        .finished()
        .await
        .unwrap()
        .close();
    let mut released = railpack("hello-production");
    released.sources.clear();
    released.build_receipts = receipts;
    let error = session
        .prepare(released)
        .unwrap()
        .finished()
        .await
        .err()
        .unwrap();
    assert_eq!(
        crate::sdk::preparation::needs_upload(&error),
        Some(vec![name])
    );
    assert_eq!(builds.definitions.lock().unwrap().len(), 2, "nothing built");
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_build_still_queued_at_its_start_limit_reports_queued_and_starts_nothing() {
    let (root, service, builds) = fixture();
    builds.hold_in_queue.store(true, Ordering::SeqCst);
    // A running blocking task stops the paused clock from auto-advancing, so the
    // start limit cannot pass while the Builder's Queued stage is still on the wire.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let clock =
        tokio::task::spawn_blocking(move || held.recv_timeout(std::time::Duration::from_secs(30)));
    let (session, server) = session(service).await;
    let running = session
        .build(
            input(&root, vec![git("one", "dockerfile")]),
            Some(std::time::Duration::from_millis(300)),
        )
        .unwrap();
    let mut stages = Vec::new();
    while let Some(event) = running.next().await {
        if let Some(stage) = event.pointer("/Build/Stage") {
            if stage == "Queued" {
                release.send(()).unwrap();
            }
            stages.push(stage.clone());
        }
    }
    clock.await.unwrap().expect("the Builder reported Queued");
    let outcome = running.finished().await.unwrap();
    assert!(
        matches!(outcome, crate::sdk::BuildOutcome::Queued),
        "{outcome:?}"
    );
    assert!(stages.contains(&json!("Queued")), "{stages:?}");
    assert!(!stages.contains(&json!("Upload")), "{stages:?}");
    assert!(builds.definitions.lock().unwrap().is_empty());
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn cancelling_a_build_stops_it_without_a_receipt() {
    let (root, service, builds) = fixture();
    builds.hold_in_queue.store(true, Ordering::SeqCst);
    let (session, server) = session(service).await;
    let running = session
        .build(input(&root, vec![git("one", "dockerfile")]), None)
        .unwrap();
    while let Some(event) = running.next().await {
        if event.pointer("/Build/Stage") == Some(&json!("Queued")) {
            running.abort();
        }
    }
    let error = running.finished().await.unwrap_err();
    assert_eq!(
        error.details.pointer("/preparation/kind").unwrap(),
        "cancelled",
        "{error:?}"
    );
    assert!(builds.definitions.lock().unwrap().is_empty());
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn an_outside_build_reuses_a_held_unchanged_image_and_never_builds() {
    let (root, service, builds) = fixture();
    let (session, server) = session(service).await;
    let built = input(&root, vec![git("one", "dockerfile")]);
    let crate::sdk::BuildOutcome::Built { receipt, .. } = session
        .build(built, None)
        .unwrap()
        .finished()
        .await
        .unwrap()
    else {
        panic!("an admitted build must finish with a receipt");
    };
    let receipt = *receipt;
    let deployment = input(&root, vec![git("one", "dockerfile")]).deployment;
    let outside = |commit: &str, receipt: Option<crate::sdk::BuildReceipt>| {
        session.outside_build(crate::sdk::OutsideBuildInput {
            deployment: deployment.clone(),
            commit: commit.to_owned(),
            receipt,
        })
    };
    let build = |outcome: crate::sdk::OutsideBuild| match outcome {
        crate::sdk::OutsideBuild::Build { platforms } => platforms,
        reused @ crate::sdk::OutsideBuild::Reuse { .. } => panic!("must build: {reused:?}"),
    };
    let crate::sdk::OutsideBuild::Reuse {
        receipt: reused,
        machine_name,
    } = outside(&"a".repeat(40), Some(receipt.clone()))
        .await
        .unwrap()
    else {
        panic!("the builder still holds the unchanged image");
    };
    assert_eq!(reused.image, receipt.image);
    assert_eq!(reused.machine_id, receipt.machine_id);
    assert_eq!(machine_name, "builder");

    // No receipt, another commit, or an image missing a platform its placements
    // run must build what the placements run.
    let amd64 = vec!["linux/amd64".to_owned()];
    assert_eq!(build(outside(&"a".repeat(40), None).await.unwrap()), amd64);
    assert_eq!(
        build(
            outside(&"b".repeat(40), Some(receipt.clone()))
                .await
                .unwrap()
        ),
        amd64
    );
    let mut uncovered = receipt.clone();
    uncovered.image.platforms = vec!["linux/arm64".into()];
    assert_eq!(
        build(outside(&"a".repeat(40), Some(uncovered)).await.unwrap()),
        amd64
    );
    // A free Build's receipt, kept from before the Service reached data, serves no
    // Builder outside the Cluster: GitHub builds it signed.
    let mut free = receipt.clone();
    free.free = Some(Box::new(ployz_core::FreeReceipt {
        image: ployz_core::ImageDigest::parse(receipt.image.reference.as_str()).unwrap(),
        mac: serde_json::from_value(json!("0".repeat(64))).unwrap(),
    }));
    assert_eq!(
        build(outside(&"a".repeat(40), Some(free)).await.unwrap()),
        amd64
    );
    // A Cluster that no longer holds the image must build.
    builds.stores.lock().unwrap().clear();
    assert_eq!(
        build(outside(&"a".repeat(40), Some(receipt)).await.unwrap()),
        amd64
    );
    assert_eq!(builds.definitions.lock().unwrap().len(), 1, "never builds");
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn an_outside_build_refuses_an_invalid_deployment_and_an_unbuildable_placement() {
    let (root, service, _) = fixture();
    let (sdk, server) = session(service.clone()).await;
    let outside = |deployment| crate::sdk::OutsideBuildInput {
        deployment,
        commit: "a".repeat(40),
        receipt: None,
    };
    let error = sdk
        .outside_build(outside(json!({"namespace": "app"})))
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    sdk.close().await;
    server.abort();

    // The Service may land on a Machine no build platform runs.
    let mut odd = machine('b', "odd");
    odd.machine.runtime.architecture = "riscv64".into();
    let (sdk, server) = session(service.with_machines(vec![odd])).await;
    let deployment = input(&root, vec![git("one", "dockerfile")]).deployment;
    let error = sdk.outside_build(outside(deployment)).await.unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert!(
        error.message.contains("odd") && error.message.contains("riscv64"),
        "{error:?}"
    );
    sdk.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

/// [`fixture`] whose builder and application Server advertise `builder` and `destination`.
fn free_fixture(
    builder: &[&str],
    destination: &[&str],
) -> (PathBuf, DeployService, Arc<BuildFixture>) {
    let root = std::env::temp_dir().join(format!("ployz-prepare-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("Dockerfile"), "FROM scratch\n").unwrap();
    let mut source = machine('a', "builder");
    let mut application = machine('b', "application");
    application.machine.accepts_builds = false;
    source.machine.accepts_services = false;
    source.machine.runtime.architecture = "x86_64".into();
    application.machine.runtime.architecture = "x86_64".into();
    let claimed = |names: &[&str]| {
        names
            .iter()
            .chain([&ployz_core::READ_ROUTES_BATCH_CAPABILITY])
            .map(|&name| name.to_owned())
            .collect()
    };
    source.machine.runtime.capabilities = claimed(builder);
    application.machine.runtime.capabilities = claimed(destination);
    let builds = Arc::new(BuildFixture::default());
    let mut service = DeployService::new(source.clone())
        .with_machines(vec![source, application])
        .with_exec_exit(0);
    service.builds = Some(builds.clone());
    (root, service, builds)
}

/// A Service that reaches no data builds free: on the free route, its image loaded under
/// no name, and every creation of it carries the receipt its builder gave.
#[tokio::test]
async fn a_free_service_builds_free_and_each_creation_carries_its_receipt() {
    let (root, service, builds) = free_fixture(
        &[ployz_core::BUILD_FREE_CAPABILITY],
        &[ployz_core::FREE_RECEIPT_CAPABILITY],
    );
    let carried = service.free_receipts();
    let mut free = input(&root, vec![git("one", "dockerfile")]);
    free.free = [ServiceName::parse("one").unwrap()].into();
    deploy(service, free).await.unwrap();
    let definitions = builds.definitions.lock().unwrap().clone();
    let [definition] = definitions.as_slice() else {
        panic!("{definitions:?}")
    };
    assert!(definition.retained_tags.is_empty(), "{definition:?}");
    let carried = carried.lock().unwrap().clone();
    let built = format!("sha256:{}", "1".repeat(64));
    assert!(!carried.is_empty());
    for (_, receipt) in &carried {
        assert_eq!(
            receipt.as_ref().map(|receipt| receipt.image.as_str()),
            Some(built.as_str())
        );
    }
    fs::remove_dir_all(root).unwrap();
}

/// A Server a free Service may run on that can't run a Free Build's image by its receipt
/// stops the Deploy before anything builds, and is named.
#[tokio::test]
async fn a_free_build_names_the_server_that_cant_run_it_before_anything_builds() {
    for (builder, destination, named) in [
        (
            ployz_core::BUILD_FREE_CAPABILITY,
            "",
            "application can't run one, which builds without approval. Upgrade application",
        ),
        (
            "",
            ployz_core::FREE_RECEIPT_CAPABILITY,
            "builder can't build one, which",
        ),
    ] {
        let (root, service, builds) = free_fixture(&[builder], &[destination]);
        let mut free = input(&root, vec![git("one", "dockerfile")]);
        free.free = [ServiceName::parse("one").unwrap()].into();
        let error = deploy(service, free).await.unwrap_err();
        let recorded = ployz_store::Failure::from(&error);
        let cause = recorded.cause.last().expect("a cause names the Server");
        assert!(cause.contains(named), "{cause}");
        assert!(builds.definitions.lock().unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}

/// A redeploy that reuses a free Build's image, with no source to build, still stops at a
/// Server the Service may run on that can't run it by its receipt, and names it.
#[tokio::test]
async fn a_reused_free_image_names_the_server_that_cant_run_it() {
    let one = ServiceName::parse("one").unwrap();
    let free_input = |root: &Path| {
        let mut free = input(root, vec![git("one", "dockerfile")]);
        free.free = [one.clone()].into();
        free
    };
    let (root, service, built) = free_fixture(
        &[ployz_core::BUILD_FREE_CAPABILITY],
        &[ployz_core::FREE_RECEIPT_CAPABILITY],
    );
    let (building, server) = session(service).await;
    let first = building
        .prepare(free_input(&root))
        .unwrap()
        .finished()
        .await
        .unwrap();
    let receipts: BTreeMap<_, _> = first
        .build_receipts()
        .iter()
        .map(|(service, receipt)| (service.clone(), vec![receipt.clone()]))
        .collect();
    assert!(
        receipts
            .get(&one)
            .and_then(|built| built.first())
            .is_some_and(|receipt| receipt.free.is_some())
    );
    first.close();
    building.close().await;
    server.abort();

    // The builder still holds the image; the application Server can't run it unsigned.
    let (_, behind, builds) = free_fixture(&[ployz_core::BUILD_FREE_CAPABILITY], &[]);
    *builds.stores.lock().unwrap() = built.stores.lock().unwrap().clone();
    let (redeploying, server) = session(behind).await;
    let mut redeploy = free_input(&root);
    redeploy.sources.clear();
    redeploy.build_receipts = receipts;
    let error = redeploying
        .prepare(redeploy)
        .unwrap()
        .finished()
        .await
        .err()
        .unwrap();
    let recorded = ployz_store::Failure::from(&error);
    let cause = recorded.cause.last().expect("a cause names the Server");
    assert!(
        cause.contains(
            "application can't run one, which builds without approval. Upgrade application"
        ),
        "{cause}"
    );
    assert!(builds.definitions.lock().unwrap().is_empty());
    redeploying.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

/// A Server too old to run a Free Build's image that joins while the Build runs gets none
/// of the Service's Containers: the plan reads the Servers again after the Build, and the
/// same rule that placement applies everywhere leaves it out there.
#[tokio::test]
async fn a_server_that_joins_during_a_free_build_gets_none_of_its_containers() {
    let (root, service, _) = free_fixture(
        &[ployz_core::BUILD_FREE_CAPABILITY],
        &[ployz_core::FREE_RECEIPT_CAPABILITY],
    );
    let mut late = machine('c', "late");
    late.machine.accepts_builds = false;
    late.machine.runtime.architecture = "x86_64".into();
    late.machine.runtime.capabilities = Default::default();
    let late_id = late.machine.id;
    let service = service.joins_while_building(late);
    let carried = service.free_receipts();
    let mut snapshot = git("one", "dockerfile");
    snapshot
        .pointer_mut("/config")
        .and_then(serde_json::Value::as_object_mut)
        .unwrap()
        .insert("replicas".into(), json!(2));
    let mut free = input(&root, vec![snapshot]);
    free.free = [ServiceName::parse("one").unwrap()].into();
    deploy(service, free).await.unwrap();
    let carried = carried.lock().unwrap().clone();
    assert_eq!(carried.len(), 2, "{carried:?}");
    for (machine, receipt) in &carried {
        assert_ne!(*machine, late_id, "{carried:?}");
        assert!(receipt.is_some(), "{carried:?}");
    }
    fs::remove_dir_all(root).unwrap();
}

/// A Server that stops taking Free receipts after the plan chose it gets no creation that
/// carries one: each creation reads the Servers again before it goes out.
#[tokio::test]
async fn a_server_rolled_back_after_the_plan_gets_no_free_creation() {
    let (root, service, _) = free_fixture(
        &[ployz_core::BUILD_FREE_CAPABILITY],
        &[ployz_core::FREE_RECEIPT_CAPABILITY],
    );
    let application = machine('b', "application").machine.id;
    let service = service.rolls_back_on_delivery(application);
    let carried = service.free_receipts();
    let mut free = input(&root, vec![git("one", "dockerfile")]);
    free.free = [ServiceName::parse("one").unwrap()].into();
    let (session, server) = session(service).await;
    let outcome = session
        .prepare(free)
        .unwrap()
        .finished()
        .await
        .unwrap()
        .confirm()
        .unwrap()
        .finished()
        .await
        .unwrap();
    session.close().await;
    server.abort();
    let refused = format!("{outcome:?}");
    assert!(refused.contains("Upgrade application first"), "{refused}");
    let carried = carried.lock().unwrap().clone();
    assert!(carried.is_empty(), "{carried:?}");
    fs::remove_dir_all(root).unwrap();
}

/// A redeploy that reuses a free Service's image and builds only a signed one needs no
/// Builder that runs a Free Build.
#[tokio::test]
async fn a_reused_free_image_leaves_the_builder_to_the_signed_build() {
    let one = ServiceName::parse("one").unwrap();
    let both = |root: &Path| {
        let mut both = input(
            root,
            vec![git("one", "dockerfile"), git("two", "dockerfile")],
        );
        both.free = [one.clone()].into();
        both
    };
    let (root, service, built) = free_fixture(
        &[ployz_core::BUILD_FREE_CAPABILITY],
        &[ployz_core::FREE_RECEIPT_CAPABILITY],
    );
    let (building, server) = session(service).await;
    let first = building
        .prepare(both(&root))
        .unwrap()
        .finished()
        .await
        .unwrap();
    let receipts: BTreeMap<_, _> = first
        .build_receipts()
        .iter()
        .filter(|(service, _)| **service == one)
        .map(|(service, receipt)| (service.clone(), vec![receipt.clone()]))
        .collect();
    first.close();
    building.close().await;
    server.abort();

    // The builder no longer runs Free Builds; only two needs building.
    let (_, older, builds) = free_fixture(&[], &[ployz_core::FREE_RECEIPT_CAPABILITY]);
    *builds.stores.lock().unwrap() = built.stores.lock().unwrap().clone();
    let (redeploying, server) = session(older).await;
    let mut redeploy = both(&root);
    redeploy.build_receipts = receipts;
    let prepared = redeploying
        .prepare(redeploy)
        .unwrap()
        .finished()
        .await
        .unwrap();
    let definitions = builds.definitions.lock().unwrap().clone();
    assert_eq!(definitions.len(), 1, "{definitions:?}");
    prepared.close();
    redeploying.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

/// A free Service runs only an image a Free Build vouched for, so only such a receipt serves
/// it; and a Service that runs signed never reuses one.
#[test]
fn only_a_free_builds_receipt_serves_a_free_service() {
    let (root, _, _) = fixture();
    let one = ServiceName::parse("one").unwrap();
    let captured =
        crate::sdk::preparation::capture(input(&root, vec![git("one", "dockerfile")])).unwrap();
    let (fingerprint, _) = captured.fingerprints.get(&one).unwrap().clone();
    let receipt = |free: bool| crate::sdk::BuildReceipt {
        fingerprint: fingerprint.clone(),
        variables: crate::sdk::BuildVariables::All,
        image: ployz_build::BuiltImage {
            reference: format!("sha256:{}", "1".repeat(64)),
            tags: Vec::new(),
            platforms: vec!["linux/amd64".into()],
            location: "unused".into(),
        },
        machine_id: machine('a', "builder").machine.id,
        free: free.then(|| {
            Box::new(ployz_core::FreeReceipt {
                image: ployz_core::ImageDigest::parse(format!("sha256:{}", "1".repeat(64)))
                    .unwrap(),
                mac: serde_json::from_value(json!("0".repeat(64))).unwrap(),
            })
        }),
        source: None,
        rule_built: None,
    };
    for (free, receipt_free, reused) in [
        (true, false, false),
        (true, true, true),
        (false, true, false),
        (false, false, true),
    ] {
        let mut prepared = input(&root, vec![git("one", "dockerfile")]);
        if free {
            prepared.free = [one.clone()].into();
        }
        prepared.build_receipts = BTreeMap::from([(one.clone(), vec![receipt(receipt_free)])]);
        let reusable = crate::sdk::preparation::capture(prepared).unwrap().reusable;
        assert_eq!(
            reusable.len(),
            usize::from(reused),
            "free {free}, free receipt {receipt_free}"
        );
        assert!(reusable.iter().all(|built| built.free.is_some() == free));
    }
    fs::remove_dir_all(root).unwrap();
}

/// Two slow destinations take both of the founder's slots. A destination that reports
/// every layer received frees its slot while its pull still runs, so a third is served
/// meanwhile; one that predates the report holds its slot until its pull ends.
#[tokio::test]
async fn a_holder_serves_the_next_pull_once_a_slow_destination_reports_its_layers_received() {
    for reports in [true, false] {
        let (root, service, builds) = fixture();
        let native = |hex, name| {
            let mut machine = machine(hex, name);
            machine.machine.runtime.architecture = "x86_64".into();
            machine
        };
        let (founder, first, second, next) = (
            native('a', "founder"),
            native('b', "first"),
            native('c', "second"),
            native('d', "next"),
        );
        let image = &format!("docker.io/library/busybox@sha256:{}", "4".repeat(64));
        builds.stores.lock().unwrap().insert(
            founder.machine.id,
            MachineImages {
                containerd_store: true,
                images: vec![ployz_core::ImageSummary {
                    id: format!("sha256:{}", "4".repeat(64)),
                    repo_tags: Vec::new(),
                    created: 0,
                    size: 1,
                    containers: 0,
                    platforms: vec!["linux/amd64".into()],
                    last_tagged: None,
                }],
                docker_root: None,
            },
        );
        let release = [first.machine.id, second.machine.id].map(|slow| {
            let release = Arc::new(tokio::sync::Notify::new());
            builds
                .pull_holds
                .lock()
                .unwrap()
                .insert(slow, release.clone());
            if reports {
                builds.reports_sent.lock().unwrap().insert(slow);
            }
            release
        });
        let (client, server) = connected(service.with_machines(vec![
            founder.clone(),
            first.clone(),
            second.clone(),
            next.clone(),
        ]))
        .await;
        let holders = crate::image::ImageHolders::default();
        let pull = |dest: ployz_core::MachineId| {
            let (client, holders) = (&client, &holders);
            async move {
                crate::image::ensure_cluster_image(
                    client,
                    holders,
                    &dest,
                    image,
                    ployz_core::PullPolicy::Missing,
                )
                .await
                .unwrap();
            }
        };
        let slow = async { tokio::join!(pull(first.machine.id), pull(second.machine.id)) };
        let mut slow = std::pin::pin!(slow);
        let pulled = |id| {
            builds
                .pulls
                .lock()
                .unwrap()
                .iter()
                .position(|(machine, _)| *machine == id)
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::select! {
                _ = &mut slow => unreachable!("the slow pulls are held"),
                () = async {
                    while builds.opened.lock().unwrap().len() < 2 {
                        tokio::task::yield_now().await;
                    }
                } => {}
            }
            if reports {
                tokio::select! {
                    _ = &mut slow => unreachable!("the slow pulls are held"),
                    () = pull(next.machine.id) => {}
                }
                assert_eq!(pulled(first.machine.id), None, "still writing");
                release.iter().for_each(|release| release.notify_one());
                slow.await;
            } else {
                // Only the first slow pull ends; the next pull can be served only after it.
                release[0].notify_one();
                tokio::join!(
                    async {
                        pull(next.machine.id).await;
                        release[1].notify_one();
                    },
                    slow
                );
            }
        })
        .await
        .expect("a pull waited on a slot nothing frees");
        let order = (
            pulled(first.machine.id).unwrap(),
            pulled(next.machine.id).unwrap(),
        );
        assert_eq!(order.1 < order.0, reports, "reports: {reports}");
        server.abort();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_railpack_build_alone_covers_the_servers_of_the_services_that_run_its_image() {
    let (root, _, _) = fixture();
    let placed = |role: &str, architecture: &str, mut observed: ployz_core::MachineObservation| {
        observed.machine.labels.insert(
            ployz_core::MachineLabelKey::parse("role").unwrap(),
            ployz_core::MachineLabelValue::parse(role).unwrap(),
        );
        observed.machine.runtime.architecture = architecture.into();
        observed
    };
    let machines = [
        placed("web", "x86_64", machine('b', "application")),
        placed("jobs", "aarch64", machine('c', "jobs")),
    ];
    let mut input = sharing_input(&root);
    let snapshots = input.deployment.pointer_mut("/snapshots").unwrap();
    for (snapshot, role) in snapshots
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(["web", "jobs"])
    {
        let config = snapshot.pointer_mut("/config").unwrap();
        config.as_object_mut().unwrap().insert(
            "replicas".into(),
            json!([{"count": 1, "labels": {"role": role}}]),
        );
        *config.pointer_mut("/build/buildMethod").unwrap() = json!("railpack");
    }
    let app = ServiceName::parse("app").unwrap();
    input.deployment = crate::sdk::run_support::for_build(&input.deployment, &app).unwrap();
    let mut captured = crate::sdk::preparation::capture(input).unwrap();
    captured
        .build
        .cover_machines(&captured.intent, &machines)
        .unwrap();
    let platforms: Vec<_> = (captured.build.to_targets().into_iter())
        .flat_map(|target| target.platforms)
        .collect();
    assert_eq!(platforms, ["linux/amd64", "linux/arm64"]);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn an_outside_build_reuses_an_image_only_where_every_service_running_it_can_run_it() {
    let (root, service, _) = fixture();
    let role = |role: &str, architecture: &str, mut observed: ployz_core::MachineObservation| {
        observed.machine.labels.insert(
            ployz_core::MachineLabelKey::parse("role").unwrap(),
            ployz_core::MachineLabelValue::parse(role).unwrap(),
        );
        observed.machine.runtime.architecture = architecture.into();
        observed.machine.accepts_builds = false;
        observed
    };
    let mut builder = machine('a', "builder");
    builder.machine.accepts_services = false;
    builder.machine.runtime.architecture = "x86_64".into();
    let service = service.with_machines(vec![
        builder,
        role("web", "x86_64", machine('b', "application")),
        role("jobs", "aarch64", machine('c', "jobs")),
    ]);
    let placed = |worker: &str| {
        let mut input = sharing_input(&root);
        let snapshots = input.deployment.pointer_mut("/snapshots").unwrap();
        for (snapshot, role) in snapshots
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip(["web", worker])
        {
            snapshot
                .pointer_mut("/config")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert(
                    "replicas".into(),
                    json!([{"count": 1, "labels": {"role": role}}]),
                );
        }
        input
    };
    let (session, server) = session(service).await;
    let crate::sdk::BuildOutcome::Built { receipt, .. } = session
        .build(placed("web"), None)
        .unwrap()
        .finished()
        .await
        .unwrap()
    else {
        panic!("an admitted build must finish with a receipt");
    };
    let receipt = *receipt;
    let app = ServiceName::parse("app").unwrap();
    let outside = |worker: &str| {
        let deployment =
            crate::sdk::run_support::for_build(&placed(worker).deployment, &app).unwrap();
        session.outside_build(crate::sdk::OutsideBuildInput {
            deployment,
            commit: "a".repeat(40),
            receipt: Some(receipt.clone()),
        })
    };
    assert!(
        matches!(
            outside("web").await.unwrap(),
            crate::sdk::OutsideBuild::Reuse { .. }
        ),
        "app and worker both run where app's image runs"
    );
    let crate::sdk::OutsideBuild::Build { platforms } = outside("jobs").await.unwrap() else {
        panic!("worker runs on arm64, which app's image doesn't cover");
    };
    assert_eq!(platforms, ["linux/amd64", "linux/arm64"]);
    session.close().await;
    server.abort();
    fs::remove_dir_all(root).unwrap();
}
