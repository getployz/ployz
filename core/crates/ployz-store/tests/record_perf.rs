//! How long a runner's records take while a large Deploy's copies finish: 100
//! Services of 3 copies each, every copy a full Container spec in the Deploy Preview,
//! the runner recording each Service's rows and then confirming it. Ignored; run it
//! with `--ignored` before and after a change and compare what it prints. Set
//! `PLOYZ_STORE_TEST_POSTGRES` to time it on Postgres, as Cloud runs.
//!
//! ```text
//! cargo nextest run -p ployz-store -E 'binary(integration) & test(/^record_perf::/)' --run-ignored all --no-capture
//! ```

use std::time::{Duration, Instant};

use ployz_core::{DeployOutcome, DeployPreview, ExecutionError, MachineId, ServiceName};
use ployz_store::{
    Actor, Change, ConfigStore, CreateProject, CreateService, Edit, EnvironmentId, EnvironmentRef,
    OrganizationId, ProjectId, ProjectName, RowPhase, RowState, RunEvidence, RunnerId,
    ServerProgress, ServiceLineageId, SettingPath,
};
use serde_json::{Value, json};

use ployz_store::testing::backend;

const SERVICES: usize = 100;
const COPIES: usize = 3;
const SERVERS: usize = 50;

fn who() -> Actor {
    Actor::system(OrganizationId::parse("org").unwrap())
}

fn name(n: usize) -> String {
    format!("w{n:03}")
}

fn machine(n: usize) -> String {
    format!("{n:032x}")
}

/// Project `stress` with `SERVICES` Services of `COPIES` copies each, on `image`.
fn stress(url: &str) -> ConfigStore {
    let store = ConfigStore::open(url, backend::key()).unwrap();
    store
        .write(
            &who(),
            &CreateProject {
                id: ProjectId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                name: ProjectName::parse("stress").unwrap(),
                default_environment: EnvironmentId::parse("00000000-0000-4000-8000-000000000002")
                    .unwrap(),
                region: None,
            },
        )
        .unwrap();
    for n in 0..SERVICES {
        store
            .write(
                &who(),
                &CreateService {
                    id: ServiceLineageId::parse(format!("00000000-0000-4000-8001-{n:012}"))
                        .unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse(name(n)).unwrap(),
                    image: Some("nginx:1".into()),
                    template: None,
                },
            )
            .unwrap();
    }
    edit(&store, |n| (format!("{}.replicas", name(n)), json!(COPIES)));
    store
}

fn edit(store: &ConfigStore, change: impl Fn(usize) -> (String, Value)) {
    store
        .write(
            &who(),
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: (0..SERVICES)
                    .map(|n| {
                        let (path, value) = change(n);
                        Change::Set {
                            path: SettingPath::parse(&path).unwrap(),
                            value,
                        }
                    })
                    .collect(),
            },
        )
        .unwrap();
}

/// A copy of Service `service` replaced on Server `server`, as a Deploy Preview holds it.
fn replace(index: usize, service: &str, server: usize) -> Value {
    json!({
        "index": index, "machine_id": machine(server), "machine_name": format!("s{server:03}"),
        "display_name": format!("{service}-{index:012x}"), "service_name": service,
        "status": {"type": "pending"},
        "operation": {
            "type": "replace_container", "machine_id": machine(server),
            "old_container_id": format!("{index:064x}"), "skip_health_monitor": false,
            "spec": {
                "mode": {"mode": "replicated", "replicas": COPIES}, "name": service,
                "ports": [{"mode": "ingress", "hostname": format!("{service}.example.com"),
                           "http_protocol": "https", "container_port": 80, "load_balancer_port": 443}],
                "mounts": [], "update": {"order": "start_first", "monitor_millis": null},
                "configs": [], "volumes": [], "pre_deploy": null,
                "placement": {"constraints": ["node.labels.region==default"]},
                "service_id": format!("{index:032x}"),
                "container": container(index)
            }
        }
    })
}

fn container(index: usize) -> Value {
    let resources = json!({
        "devices": [], "ulimits": {}, "cpu_nanos": 100_000_000, "memory_bytes": 33_554_432,
        "device_reservations": [], "shared_memory_bytes": null, "memory_reservation_bytes": null
    });
    json!({
        "tty": false, "init": null, "user": null,
        "image": format!("nginx:1.28-alpine@sha256:{}", "a".repeat(64)),
        "labels": {"cloud.ployz.service.id": format!("00000000-0000-4000-8001-{index:012}")},
        "cap_add": [], "command": [], "restart": {"name": "unless-stopped"},
        "sysctls": {}, "cap_drop": [], "hostname": null, "pid_mode": null,
        "resources": resources,
        "entrypoint": [], "open_stdin": false, "privileged": false, "environment": {},
        "extra_hosts": [], "healthcheck": {"state": "disabled"}, "pull_policy": "missing",
        "config_mounts": [], "stop_timeout_secs": 30, "working_directory": null
    })
}

/// Server `n`'s row of `service`, in `state`.
fn row(service: &ServiceName, n: usize, state: RowState) -> ServerProgress {
    ServerProgress {
        service: service.clone(),
        machine: MachineId::parse(machine(n)).unwrap(),
        server: format!("s{n:03}"),
        state,
        stopped: false,
        at: None,
        exec: None,
        seq: None,
    }
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times.get(times.len() / 2).copied().unwrap_or_default()
}

/// A Deploy that replaces every Service, claimed and prepared: its Store, id and
/// runner, the Services in order and the operations it completes.
struct Prepared {
    _dir: tempfile::TempDir,
    store: ConfigStore,
    id: ployz_store::DeploymentId,
    runner: RunnerId,
    services: Vec<ServiceName>,
    operations: Vec<Value>,
}

fn prepared() -> Prepared {
    let dir = tempfile::tempdir().unwrap();
    let store = stress(&backend::fresh_url(&dir));
    // The first Deploy puts every Service in Applied State; the one measured replaces them.
    backend::deploy(&store, &who(), "production", 1);
    edit(&store, |n| (format!("{}.image", name(n)), json!("nginx:2")));
    let id = backend::admit(&store, &who(), "production", 2);
    let runner = RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&id, &runner).unwrap();
    let services: Vec<ServiceName> = claimed
        .intent
        .target
        .iter()
        .map(|service| service.name.clone())
        .collect();
    assert_eq!(services.len(), SERVICES);
    let mut operations = Vec::new();
    for (s, service) in services.iter().enumerate() {
        for copy in 0..COPIES {
            let index = operations.len();
            operations.push(replace(index, service.as_str(), (s + copy) % SERVERS));
        }
    }
    let completed = operations
        .iter()
        .map(|row| row["operation"].clone())
        .collect();
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": claimed.intent.namespace, "operations": operations,
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store
        .record(&id, &runner, RunEvidence::Prepared(preview))
        .unwrap();
    Prepared {
        _dir: dir,
        store,
        id,
        runner,
        services,
        operations: completed,
    }
}

/// Record the outcome; how long it took.
fn executed(run: &Prepared) -> Duration {
    let outcome: DeployOutcome<ExecutionError> =
        serde_json::from_value(json!({"type": "success", "completed": run.operations})).unwrap();
    let started = Instant::now();
    let summary = run
        .store
        .record(
            &run.id,
            &run.runner,
            RunEvidence::Executed {
                outcome: Box::new(outcome),
                removed: Vec::new(),
                progress: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(summary.status, ployz_store::DeploymentStatus::Applied);
    started.elapsed()
}

/// A runner that records every row as it moves and confirms each Service as it
/// finishes: what it does while it keeps up with the Servers.
#[test]
#[ignore = "timing: run with --run-ignored all --no-capture"]
fn services_finishing_one_by_one() {
    let run = prepared();
    let (store, id, runner) = (&run.store, &run.id, &run.runner);
    let (mut progress, mut confirmed) = (Vec::new(), Vec::new());
    let (mut progress_statements, mut confirmed_statements) = (0, 0);
    let tail = Instant::now();
    for (s, service) in run.services.iter().enumerate() {
        // One record per row that moved, as the runner sends them: each copy's old
        // Container stopping, then each copy done.
        let stopping = RowState::Running {
            phase: RowPhase::StoppingContainer,
            serving: true,
            wait: None,
        };
        for state in [stopping, RowState::Completed] {
            for copy in 0..COPIES {
                let row = row(service, (s + copy) % SERVERS, state.clone());
                let started = Instant::now();
                let ((), statements) = backend::statements(|| {
                    store
                        .record(id, runner, RunEvidence::Progress(vec![row]))
                        .unwrap();
                });
                progress.push(started.elapsed());
                progress_statements += statements;
            }
        }
        let started = Instant::now();
        let ((), statements) = backend::statements(|| {
            store
                .record(id, runner, RunEvidence::Confirmed(vec![service.clone()]))
                .unwrap();
        });
        confirmed.push(started.elapsed());
        confirmed_statements += statements;
    }
    let tail = tail.elapsed();
    let executed = executed(&run);
    println!(
        "{SERVICES} Services x {COPIES} copies, one by one: every Service's records {tail:?} \
         ({:?} per Service); {} Progress records, median {:?}, {progress_statements} statements; \
         Confirmed median {:?} (last {:?}), {confirmed_statements} statements; \
         Executed {executed:?}",
        tail / u32::try_from(SERVICES).unwrap(),
        progress.len(),
        median(progress.clone()),
        median(confirmed.clone()),
        confirmed.last().copied().unwrap_or_default(),
    );
}

/// A runner that fell behind its events and records everything they carried at
/// once: one Progress of every row change in order, one confirmation of every Service.
#[test]
#[ignore = "timing: run with --run-ignored all --no-capture"]
fn services_recorded_together() {
    let run = prepared();
    // Every row's stop, then every row done, in the order they happened.
    let stopping = RowState::Running {
        phase: RowPhase::StoppingContainer,
        serving: true,
        wait: None,
    };
    let mut rows = Vec::new();
    for state in [stopping, RowState::Completed] {
        for (s, service) in run.services.iter().enumerate() {
            for copy in 0..COPIES {
                rows.push(row(service, (s + copy) % SERVERS, state.clone()));
            }
        }
    }
    let tail = Instant::now();
    let ((), statements) = backend::statements(|| {
        run.store
            .record(&run.id, &run.runner, RunEvidence::Progress(rows))
            .unwrap();
        run.store
            .record(
                &run.id,
                &run.runner,
                RunEvidence::Confirmed(run.services.clone()),
            )
            .unwrap();
    });
    let tail = tail.elapsed();
    let executed = executed(&run);
    println!(
        "{SERVICES} Services x {COPIES} copies, together: every Service's records {tail:?}, \
         {statements} statements; Executed {executed:?}"
    );
}
