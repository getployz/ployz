use ployz_core::{ContainerObservation, MachineSuccess, PartialResult, derive_live_services};
use serde_json::{Value, json};

use super::*;
use crate::global_fixtures::{machine, running_on};

/// The copy of `spec` that `server` ran at `gen`.
fn copy(server: char, r#gen: u64, more: Value) -> PeerSpec {
    let on = machine(server, &format!("machine-{server}"));
    let mut copy = json!({
        "machine_id": on.id, "machine_name": on.name, "namespace": "app", "gen": r#gen,
        "spec": running_on(&on, 'c').resolved_spec, "copied_at": 1_800_000_000,
    });
    for (key, value) in more.as_object().unwrap() {
        match copy.get_mut(key) {
            Some(Value::Object(held)) if value.is_object() => {
                held.extend(value.as_object().unwrap().clone());
            }
            _ => copy[key] = value.clone(),
        }
    }
    serde_json::from_value(copy).unwrap()
}

/// Servers 1 and 2, of which only 1 answers, with `runs`.
fn live(runs: Vec<ContainerObservation>) -> Observed {
    let [answers, silent] = ['1', '2'].map(|id| machine(id, &format!("machine-{id}")));
    let read = PartialResult {
        successes: vec![MachineSuccess {
            machine_id: answers.id,
            value: runs,
        }],
        failures: Vec::new(),
        omissions: vec![silent.id],
    };
    let up = |server| MachineObservation::new(server, ployz_core::MembershipObservation::Up);
    Observed::of(
        vec![up(answers), up(silent)],
        derive_live_services(read),
        None,
    )
}

fn lost(copies: Vec<PeerSpec>, live: &Observed) -> Vec<Lost> {
    let kept = PeerSpecs {
        specs: copies,
        whole: Vec::new(),
    };
    Copies::from(vec![kept]).lost(live)
}

/// A copy never makes a Service that still runs, or that a Server that answers let go of,
/// start again.
#[test]
fn only_a_service_no_server_that_answers_runs_is_lost() {
    let here = machine('1', "machine-1");
    assert_eq!(lost(vec![copy('2', 5, json!({}))], &live(vec![])).len(), 1);
    assert_eq!(
        lost(
            vec![copy('2', 5, json!({}))],
            &live(vec![running_on(&here, 'd')])
        )
        .len(),
        0,
        "it runs on another Server"
    );
    assert_eq!(
        lost(vec![copy('1', 5, json!({}))], &live(vec![])).len(),
        0,
        "its own Server answers that it doesn't run"
    );
    let old_name = || json!({"machine_name": "old-name"});
    let left = lost(vec![copy('3', 5, old_name())], &live(vec![]));
    assert!(
        left[0].server_left,
        "a forgotten Server's copy still counts"
    );
    assert_eq!(left[0].server.as_str(), "old-name");
    let renamed = lost(vec![copy('2', 5, old_name())], &live(vec![]));
    assert_eq!(renamed[0].server.as_str(), "machine-2");
}

#[test]
fn the_newest_copy_says_what_a_lost_service_was() {
    let image = |image: &str| {
        let container = json!({"image": image, "pull_policy": "missing"});
        json!({"spec": {"container": container}})
    };
    let old = copy('3', 5, image("web:old"));
    let new = copy('2', 6, image("web:new"));
    for copies in [vec![old.clone(), new.clone()], vec![new, old]] {
        let lost = lost(copies, &live(vec![]));
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].spec.container.image, "web:new");
        assert_eq!(lost[0].server.as_str(), "machine-2");
    }
}

/// Data is never started empty, whatever kind of mount holds it.
#[test]
fn a_service_with_data_a_stop_or_a_preview_is_held() {
    let mounting = |source: Value| {
        json!({"spec": {
            "volumes": [{"reference": "data", "source": source}],
            "mounts": [{"volume": "data", "target": "/data"}],
        }})
    };
    let scope = json!({"namespace": "app", "logical_name": "data"});
    let ordinary = json!({"kind": "ordinary", "name": "app_data", "scope": scope, "driver": {"name": "local", "options": {}}});
    let managed =
        json!({"kind": "provisioned", "name": "app_data", "scope": scope, "maximum_bytes": 1024});
    let held = |more| {
        lost(vec![copy('2', 5, more)], &live(vec![]))[0]
            .held
            .clone()
    };
    for (source, said) in [
        (ordinary, "data"),
        (managed, "data"),
        (json!({"kind": "external", "name": "shared"}), "data"),
        (
            json!({"kind": "bind", "machine_path": "/srv/files"}),
            "/srv/files",
        ),
    ] {
        let volumes = vec![said.to_owned()];
        assert_eq!(held(mounting(source)), Some(Held::Data { volumes }));
    }
    assert_eq!(held(mounting(json!({"kind": "tmpfs"}))), None);
    assert_eq!(held(json!({"stopped": true})), Some(Held::Stopped));
    assert_eq!(
        held(json!({"namespace": "pv-0123456789abcdef-0011aabb-00c0ffee"})),
        Some(Held::Preview)
    );
}

/// A Server counts as gone only when this client asked it and heard nothing, or can't ask it
/// and the entry's link to it is down. Until then nothing it may run is lost.
#[tokio::test]
async fn nothing_is_lost_while_a_server_that_did_not_answer_may_be_up() {
    use ployz_core::MembershipObservation::{Unknown, Up};
    let mut entry = machine('1', "machine-1");
    entry.runtime.capabilities = [LIST_PEER_SPECS_CAPABILITY.to_owned()].into();
    let away = machine('2', "machine-2").id;
    enum Route {
        Missing,
        Answers,
        Dead,
    }
    for (membership, linked, route, lists) in [
        (Up, true, Route::Missing, false),
        (Up, false, Route::Missing, false),
        (Unknown, true, Route::Missing, false),
        (Unknown, false, Route::Missing, true),
        (Unknown, true, Route::Answers, false),
        (Unknown, false, Route::Answers, false),
        (Unknown, true, Route::Dead, true),
    ] {
        let (answering, dead) = match route {
            Route::Missing => (vec![entry.id], vec![]),
            Route::Answers => (vec![entry.id, away], vec![]),
            Route::Dead => (vec![entry.id], vec![away]),
        };
        let client = crate::connect::test_support::fleet_routes(
            crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
            &answering,
            &dead,
            |_, rpc: tonic::Request<ployz_core::OpaquePayload>| async move {
                let asked = rpc.into_inner().decode_request().unwrap().body;
                let answer = match matches!(asked, ployz_core::RpcRequestBody::ListPeerSpecs(_)) {
                    true => ployz_core::RpcResponse::from(PeerSpecs {
                        specs: vec![copy('2', 5, json!({}))],
                        whole: Vec::new(),
                    }),
                    false => ployz_core::RpcError::internal("it is up").into(),
                };
                Ok(tonic::Response::new(answer.encode().unwrap()))
            },
            &[],
            |_, _: tonic::Request<tonic::Streaming<ployz_core::OpaquePayload>>| async {
                Err::<tonic::Response<futures_util::stream::Empty<_>>, _>(
                    tonic::Status::unimplemented("no stream"),
                )
            },
        )
        .await;
        let said = format!("{membership:?}, linked: {linked}, lists: {lists}");
        let mut seen = live(vec![]);
        seen.machines[0].machine = entry.clone();
        seen.machines[1].membership = membership.clone();
        seen.machines[1].wireguard = Some(match linked {
            true => WireGuardObservation::Up,
            false => WireGuardObservation::Down {
                since_handshake_secs: Some(300),
            },
        });
        if membership == Up {
            seen.omitted.clear();
            seen.failures.push(ployz_core::MachineFailure {
                machine_id: away,
                error: unanswered_kept(crate::connect::ConnectError::NoRoute {
                    target: Some(away),
                }),
            });
        }
        let lost = read(&client, &seen, Duration::from_secs(10)).await;
        assert_eq!(lost.map(|lost| lost.len()), lists.then_some(1), "{said}");
    }
}
