//! The order of Docker calls on the paths that stop, retire, create and repair the Ingress
//! doors, recorded against the fake Docker.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, atomic::Ordering},
};

use ployz_core::{ContainerId, ContainerKind, Namespace};

use super::{
    ContainerRuntime, Error,
    lifecycle::ContainerRequest,
    recovery::Repair,
    refused::RefusedStarts,
    test_support::{FakeDocker, container_request, fake_runtime_with, machine},
};
use crate::images::DoorSpecs;

type Containers = Arc<Mutex<BTreeMap<String, serde_json::Value>>>;

const PORT_TAKEN: &str = "failed to bind host port 0.0.0.0:80/tcp: address already in use";

struct Doors {
    runtime: ContainerRuntime,
    fake: FakeDocker,
    containers: Containers,
    holder: ContainerId,
    caddy: ContainerId,
}

impl Doors {
    async fn new() -> Self {
        let containers = Containers::default();
        let (runtime, fake) = fake_runtime_with(FakeDocker {
            named_containers: Some(containers.clone()),
            list_named: true,
            ..Default::default()
        })
        .await;
        let specs = DoorSpecs::public(ployz_core::ServiceId::random());
        let holder = create(&runtime, &specs.holder, "holder").await;
        let mut doors = Self {
            runtime,
            fake,
            containers,
            holder,
            caddy: holder,
        };
        doors.set_state(
            &holder,
            serde_json::json!({"Status": "running", "Running": true}),
        );
        doors.caddy = create(&doors.runtime, &specs.proxy, "caddy").await;
        doors.set_state(
            &doors.caddy,
            serde_json::json!({"Status": "running", "Running": true}),
        );
        doors
    }

    fn set_state(&self, id: &ContainerId, state: serde_json::Value) {
        let mut containers = self.containers.lock().unwrap();
        let container = containers
            .values_mut()
            .find(|container| container["Id"] == id.as_str())
            .unwrap();
        container["State"] = state;
    }

    fn restart_policy(&self, id: &ContainerId) -> String {
        let containers = self.containers.lock().unwrap();
        let container = containers
            .values()
            .find(|container| container["Id"] == id.as_str())
            .unwrap();
        container
            .pointer("/HostConfig/RestartPolicy/Name")
            .and_then(serde_json::Value::as_str)
            .unwrap()
            .to_owned()
    }

    fn fail_start(&self, id: &ContainerId) {
        self.set_state(
            id,
            serde_json::json!({"Status": "created", "ExitCode": 128, "Error": PORT_TAKEN}),
        );
    }

    /// Every Docker request since the last call, naming each Container.
    fn calls(&self) -> Vec<String> {
        let names = [(self.holder, "holder"), (self.caddy, "caddy")];
        self.fake
            .requests
            .lock()
            .unwrap()
            .drain(..)
            .map(|(method, path)| {
                let mut path = path;
                for (id, name) in names {
                    path = path.replace(id.as_str(), name);
                }
                if path.starts_with("/images/") {
                    path = "/images/<pinned image>/json".to_owned();
                }
                path = path
                    .split('/')
                    .map(|part| {
                        if part.starts_with("ingress-") {
                            "<new caddy>"
                        } else {
                            part
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("/");
                format!("{method} {path}")
            })
            .collect()
    }
}

async fn create(
    runtime: &ContainerRuntime,
    spec: &ployz_core::ResolvedServiceSpec,
    key: &str,
) -> ContainerId {
    let namespace = Namespace::system();
    runtime
        .lifecycle()
        .create_with_admission::<_, _, Error>(
            &machine(),
            ContainerRequest {
                creation_key: key,
                ..container_request(
                    ContainerKind::ServiceContainer,
                    &namespace,
                    spec,
                    std::future::ready(None),
                )
            },
        )
        .await
        .unwrap()
        .container_id
}

fn lines(calls: &[&str]) -> Vec<String> {
    calls.iter().map(|call| (*call).to_owned()).collect()
}

#[tokio::test]
async fn a_stop_inspects_the_container_then_stops_it() {
    let doors = Doors::new().await;
    doors.calls();

    doors
        .runtime
        .lifecycle()
        .stop(&doors.caddy, None, None)
        .await
        .unwrap();

    assert_eq!(
        doors.calls(),
        lines(&[
            "GET /containers/caddy/json",
            "POST /containers/caddy/update",
            "POST /containers/caddy/stop",
        ]),
    );
}

#[tokio::test]
async fn a_stop_of_a_container_docker_lost_asks_docker_once_and_never_stops() {
    let doors = Doors::new().await;
    doors.containers.lock().unwrap().clear();
    doors.calls();

    let stopped = doors
        .runtime
        .lifecycle()
        .stop(&doors.caddy, None, None)
        .await;

    assert!(matches!(stopped, Err(Error::ContainerNotFound(id)) if id == doors.caddy));
    assert_eq!(doors.calls(), lines(&["GET /containers/caddy/json"]));
}

#[tokio::test]
async fn a_stop_that_a_refusal_wins_sends_no_stop_and_holds_nothing() {
    let doors = Doors::new().await;
    doors.fail_start(&doors.caddy);
    doors.calls();

    let stopped = doors
        .runtime
        .lifecycle()
        .stop_if(&doors.caddy, None, None, async { Ok::<_, Error>(false) })
        .await;

    assert!(matches!(stopped, Ok(false)));
    assert_eq!(doors.calls(), lines(&["GET /containers/caddy/json"]));
    assert!(
        !doors
            .runtime
            .lifecycle()
            .recovery
            .is_held(&doors.caddy)
            .await
    );
}

#[tokio::test]
async fn a_requested_stop_holds_the_door_and_a_requested_start_lifts_the_hold() {
    let doors = Doors::new().await;
    doors.fail_start(&doors.caddy);
    doors.calls();

    doors
        .runtime
        .lifecycle()
        .stop(&doors.caddy, None, None)
        .await
        .unwrap();
    assert!(
        doors
            .runtime
            .lifecycle()
            .recovery
            .is_held(&doors.caddy)
            .await
    );
    doors.calls();
    let creates = doors.runtime.docker.creates();
    doors
        .runtime
        .lifecycle()
        .recover(
            Repair::StartCaddy {
                holder: Some(doors.holder),
                caddy: doors.caddy,
            },
            creates,
        )
        .await;
    assert!(
        doors.calls().is_empty(),
        "a held door is not even inspected"
    );

    doors.runtime.lifecycle().start(&doors.caddy).await.unwrap();
    assert!(
        !doors
            .runtime
            .lifecycle()
            .recovery
            .is_held(&doors.caddy)
            .await
    );
    assert_eq!(
        doors.calls(),
        lines(&[
            "GET /containers/caddy/json",
            "POST /containers/caddy/start",
            "POST /containers/caddy/update",
        ]),
    );
}

#[tokio::test]
async fn a_stopped_container_holds_no_restart_policy_until_its_start_puts_the_spec_back() {
    let doors = Doors::new().await;
    let created = doors.restart_policy(&doors.caddy);
    assert_ne!(created, "no");

    doors
        .runtime
        .lifecycle()
        .stop(&doors.caddy, None, None)
        .await
        .unwrap();
    assert_eq!(doors.restart_policy(&doors.caddy), "no");

    doors.runtime.lifecycle().start(&doors.caddy).await.unwrap();
    assert_eq!(doors.restart_policy(&doors.caddy), created);
}

#[tokio::test]
async fn a_stop_whose_restart_policy_docker_keeps_is_never_sent() {
    let doors = Doors::new().await;
    doors.fail_start(&doors.caddy);
    doors.calls();
    doors.fake.refuse_update.store(true, Ordering::SeqCst);

    assert!(
        doors
            .runtime
            .lifecycle()
            .stop(&doors.caddy, None, None)
            .await
            .is_err()
    );
    assert_eq!(
        doors.calls(),
        lines(&[
            "GET /containers/caddy/json",
            "POST /containers/caddy/update"
        ]),
    );
    assert!(
        !doors
            .runtime
            .lifecycle()
            .recovery
            .is_held(&doors.caddy)
            .await
    );
}

#[tokio::test]
async fn a_start_docker_refuses_leaves_the_container_without_its_restart_policy() {
    let doors = Doors::new().await;
    doors
        .runtime
        .lifecycle()
        .stop(&doors.caddy, None, None)
        .await
        .unwrap();
    doors.fake.refuse_start.store(true, Ordering::SeqCst);

    assert!(doors.runtime.lifecycle().start(&doors.caddy).await.is_err());
    assert_eq!(doors.restart_policy(&doors.caddy), "no");
}

#[tokio::test]
async fn a_caddy_whose_start_failed_is_started_once_its_holder_runs() {
    let doors = Doors::new().await;
    doors.fail_start(&doors.caddy);
    doors.calls();

    let creates = doors.runtime.docker.creates();
    doors
        .runtime
        .lifecycle()
        .recover(
            Repair::StartCaddy {
                holder: Some(doors.holder),
                caddy: doors.caddy,
            },
            creates,
        )
        .await;

    assert_eq!(
        doors.calls(),
        lines(&[
            "GET /containers/caddy/json",
            "GET /containers/holder/json",
            "POST /containers/caddy/start",
        ]),
    );
}

#[tokio::test]
async fn a_caddy_is_left_alone_while_its_holder_is_stopped() {
    let doors = Doors::new().await;
    doors.fail_start(&doors.caddy);
    doors.set_state(&doors.holder, serde_json::json!({"Status": "exited"}));
    doors.calls();

    let creates = doors.runtime.docker.creates();
    doors
        .runtime
        .lifecycle()
        .recover(
            Repair::StartCaddy {
                holder: Some(doors.holder),
                caddy: doors.caddy,
            },
            creates,
        )
        .await;

    assert_eq!(
        doors.calls(),
        lines(&["GET /containers/caddy/json", "GET /containers/holder/json",]),
    );
}

#[tokio::test]
async fn a_holder_whose_start_failed_is_started() {
    let doors = Doors::new().await;
    doors.fail_start(&doors.holder);
    doors.calls();

    let creates = doors.runtime.docker.creates();
    doors
        .runtime
        .lifecycle()
        .recover(Repair::StartHolder(doors.holder), creates)
        .await;

    assert_eq!(
        doors.calls(),
        lines(&[
            "GET /containers/holder/json",
            "GET /networks/ployz",
            "GET /containers/json",
            "POST /networks/ployz/connect",
            "POST /containers/holder/start",
        ]),
    );
}

#[tokio::test]
async fn a_rejoin_that_finds_both_doors_in_one_network_does_nothing() {
    let doors = Doors::new().await;
    doors.calls();

    let creates = doors.runtime.docker.creates();
    doors
        .runtime
        .lifecycle()
        .recover(
            Repair::Rejoin {
                owner: doors.holder,
                joined: doors.caddy,
            },
            creates,
        )
        .await;

    assert_eq!(
        doors.calls(),
        lines(&["GET /containers/holder/json", "GET /containers/caddy/json",]),
    );
}

#[tokio::test]
async fn leaving_retires_the_caddy_before_the_holder_it_joins() {
    let doors = Doors::new().await;
    doors.calls();

    doors
        .runtime
        .lifecycle()
        .remove_all_managed()
        .await
        .unwrap();

    let calls = doors.calls();
    let position = |call: &str| {
        calls
            .iter()
            .position(|seen| seen == call)
            .unwrap_or_else(|| panic!("{call} not in {calls:?}"))
    };
    let retired = [
        "POST /containers/caddy/stop",
        "DELETE /containers/caddy",
        "POST /containers/holder/stop",
        "DELETE /containers/holder",
    ]
    .map(position);
    assert!(retired.is_sorted(), "{calls:?}");
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.starts_with("POST") || call.starts_with("DELETE"))
            .cloned()
            .collect::<Vec<_>>(),
        lines(&[
            "POST /containers/caddy/stop",
            "DELETE /containers/caddy",
            "POST /containers/holder/stop",
            "DELETE /containers/holder",
        ]),
    );
    assert!(doors.containers.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_leave_marks_the_machine_departing_until_it_fails() {
    let doors = Doors::new().await;
    assert!(!doors.runtime.lifecycle().departing());

    doors
        .runtime
        .lifecycle()
        .remove_all_managed()
        .await
        .unwrap();
    assert!(
        doors.runtime.lifecycle().departing(),
        "a committed Leave keeps the mark"
    );

    doors.runtime.lifecycle().departure_failed();
    assert!(
        !doors.runtime.lifecycle().departing(),
        "a failed Leave clears it"
    );
}

#[tokio::test]
async fn a_leave_that_cannot_retire_a_container_still_marks_the_machine_departing() {
    let doors = Doors::new().await;
    doors
        .fake
        .refuse_remove_of
        .lock()
        .unwrap()
        .insert("ingress".to_owned());

    assert!(
        doors
            .runtime
            .lifecycle()
            .remove_all_managed()
            .await
            .is_err()
    );

    assert!(
        doors.runtime.lifecycle().departing(),
        "the caller clears it when the Leave fails"
    );
}

#[tokio::test]
async fn creating_a_door_asks_docker_for_nothing_it_does_not_need() {
    let doors = Doors::new().await;
    doors.calls();
    let specs = DoorSpecs::public(ployz_core::ServiceId::random());

    create(&doors.runtime, &specs.proxy, "caddy-again").await;

    assert_eq!(
        doors.calls(),
        lines(&[
            "GET /containers/<new caddy>/json",
            "GET /containers/json",
            "GET /containers/holder/json",
            "GET /images/<pinned image>/json",
            "GET /containers/<new caddy>/json",
            "POST /containers/create",
        ])
    );
}

const MOUNT_REFUSED: &str = "error while mounting volume '/var/lib/ployz-volumes/app-production_vol-1': a Ployz installation or upgrade is active";

#[tokio::test]
async fn a_container_an_upgrade_refused_starts_once_the_upgrade_is_over() {
    let doors = Doors::new().await;
    doors.set_state(
        &doors.holder,
        serde_json::json!({"Status": "exited", "ExitCode": 128, "Error": MOUNT_REFUSED}),
    );
    let dirs = tempfile::tempdir().unwrap();
    let gate = crate::mutation::MutationGate::new(dirs.path(), dirs.path());
    gate.mark_active("upgrade").unwrap();
    doors.calls();

    let during = doors
        .runtime
        .lifecycle()
        .start_refused(&gate, &[doors.holder])
        .await
        .unwrap();
    assert_eq!(during, RefusedStarts::InstallationActive);
    assert!(doors.calls().is_empty());

    gate.clear_active("upgrade").unwrap();
    let after = doors
        .runtime
        .lifecycle()
        .start_refused(&gate, &[doors.holder])
        .await
        .unwrap();
    assert_eq!(
        after,
        RefusedStarts::Started {
            still_down: Vec::new()
        }
    );
    assert!(
        doors
            .calls()
            .contains(&"POST /containers/holder/start".to_owned())
    );
}

#[tokio::test]
async fn a_container_ployz_stopped_stays_down_after_an_upgrade() {
    let doors = Doors::new().await;
    doors
        .runtime
        .lifecycle()
        .stop(&doors.holder, None, None)
        .await
        .unwrap();
    doors.set_state(
        &doors.holder,
        serde_json::json!({"Status": "exited", "ExitCode": 128, "Error": MOUNT_REFUSED}),
    );
    let dirs = tempfile::tempdir().unwrap();
    let gate = crate::mutation::MutationGate::new(dirs.path(), dirs.path());
    doors.calls();

    let after = doors
        .runtime
        .lifecycle()
        .start_refused(&gate, &[doors.holder])
        .await
        .unwrap();

    assert_eq!(
        after,
        RefusedStarts::Started {
            still_down: Vec::new()
        }
    );
    assert!(
        !doors
            .calls()
            .contains(&"POST /containers/holder/start".to_owned())
    );
}

#[tokio::test]
async fn a_container_an_upgrade_refused_that_still_wont_start_is_named() {
    let doors = Doors::new().await;
    doors.set_state(
        &doors.holder,
        serde_json::json!({"Status": "exited", "ExitCode": 128, "Error": MOUNT_REFUSED}),
    );
    doors.fake.refuse_start.store(true, Ordering::SeqCst);
    let dirs = tempfile::tempdir().unwrap();
    let gate = crate::mutation::MutationGate::new(dirs.path(), dirs.path());

    let down = doors
        .runtime
        .lifecycle()
        .start_refused(&gate, &[doors.holder])
        .await
        .unwrap();

    let RefusedStarts::Started { still_down: down } = down else {
        panic!("no installation is active");
    };
    let names: Vec<_> = down
        .iter()
        .map(|still| {
            still
                .service
                .as_ref()
                .map(|service| service.name.to_string())
        })
        .collect();
    assert_eq!(names, [Some("ingress-holder".to_owned())]);
}

#[tokio::test]
async fn a_container_whose_pool_was_missing_at_boot_starts_once_storage_answers() {
    let doors = Doors::new().await;
    doors.set_state(
        &doors.holder,
        serde_json::json!({
            "Status": "exited",
            "ExitCode": 255,
            "Error": "error while checking if volume \"app-production_vol-1\" exists in driver \"ployz\": Post \"http://plugin.moby.localhost/VolumeDriver.Get\": EOF",
        }),
    );
    let dirs = tempfile::tempdir().unwrap();
    let gate = crate::mutation::MutationGate::new(dirs.path(), dirs.path());
    doors.calls();

    let after = doors
        .runtime
        .lifecycle()
        .start_refused(&gate, &[doors.holder])
        .await
        .unwrap();

    assert_eq!(
        after,
        RefusedStarts::Started {
            still_down: Vec::new()
        }
    );
    assert!(
        doors
            .calls()
            .contains(&"POST /containers/holder/start".to_owned())
    );
}
