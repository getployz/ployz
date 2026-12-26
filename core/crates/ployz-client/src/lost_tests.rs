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
    let off = BTreeSet::from([machine('2', "machine-2").id]);
    Copies::from(vec![kept]).lost(live, &off).unwrap()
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
    let stale = vec![copy('1', 6, json!({})), copy('2', 5, json!({}))];
    assert_eq!(
        lost(stale, &live(vec![])).len(),
        1,
        "a stopped restore just removed its copy here, and another Server hasn't heard yet"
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

/// How a Server takes this client's calls.
#[derive(Clone, Copy, PartialEq)]
enum Is {
    Answers,
    /// It answers all but what it runs.
    Broken,
    /// This client has a route to it and hears nothing.
    Mute,
    /// This client has no route to it.
    NoRoute,
}

/// Service `s<server>`, as `server` runs it.
fn own(server: char, on: char) -> ContainerObservation {
    let mut copy = serde_json::to_value(running_on(&machine(on, "any"), server)).unwrap();
    copy["resolved_spec"]["name"] = format!("s{server}").into();
    copy["resolved_spec"]["service_id"] = server.to_string().repeat(32).into();
    serde_json::from_value(copy).unwrap()
}

/// A Server is off only when every Server that answers sees its link down, and this client
/// can't ask it or hears nothing. A Service is lost only when every Server that ran it is off.
#[tokio::test(start_paused = true)]
async fn a_service_is_lost_only_when_every_server_that_ran_it_is_known_to_be_off() {
    use Is::{Answers, Broken, Mute, NoRoute};
    use Seen::{OutOfReach, Silent, Up};
    /// Servers 1 and up, the first the entry, with who sees whose link down.
    struct Row {
        case: &'static str,
        servers: &'static [Is],
        down: &'static [(char, char)],
        lost: Option<&'static [&'static str]>,
        unsure: &'static [(char, Seen)],
    }
    let row = |case, servers, down, lost, unsure| Row {
        case,
        servers,
        down,
        lost,
        unsure,
    };
    for Row {
        case,
        servers,
        down,
        lost,
        unsure,
    } in [
        row(
            "only this client is cut off from it",
            &[Answers, Mute, Answers],
            &[],
            Some(&[]),
            &[('2', Silent)],
        ),
        row(
            "all up, no Device key",
            &[Answers, NoRoute, NoRoute],
            &[],
            Some(&[]),
            &[('2', Up), ('3', Up)],
        ),
        row(
            "only the entry is cut off from it",
            &[Answers, NoRoute, Answers],
            &[('1', '2')],
            Some(&[]),
            &[('2', Silent)],
        ),
        row(
            "the entry is cut off from all",
            &[Answers, NoRoute, NoRoute],
            &[('1', '2'), ('1', '3')],
            Some(&[]),
            &[('2', OutOfReach), ('3', OutOfReach)],
        ),
        row(
            "the entry is cut off, it answers",
            &[Answers, Broken],
            &[('1', '2')],
            Some(&[]),
            &[('2', Up)],
        ),
        row(
            "one dead",
            &[Answers, Mute, Answers],
            &[('1', '2'), ('3', '2')],
            Some(&["s2"]),
            &[],
        ),
        row(
            "one dead, one --connect",
            &[Answers, NoRoute, Answers],
            &[('1', '2'), ('3', '2')],
            Some(&["s2"]),
            &[],
        ),
        row(
            "one of two dead",
            &[Answers, NoRoute],
            &[('1', '2')],
            Some(&["s2"]),
            &[],
        ),
        row(
            "the entry's clock jumped, and it still hears the other",
            &[Answers, NoRoute],
            &[('1', '2')],
            Some(&[]),
            &[('2', Up)],
        ),
        row(
            "two dead",
            &[Answers, Mute, Mute],
            &[('1', '2'), ('1', '3')],
            Some(&["s2", "s3"]),
            &[],
        ),
        row(
            "one dead, one broken",
            &[Answers, Mute, Broken],
            &[('1', '2'), ('3', '2')],
            Some(&["s2"]),
            &[('3', Up)],
        ),
        row(
            "one dead, one broken nobody has whole copies of",
            &[Answers, Mute, Broken],
            &[('1', '2'), ('3', '2')],
            None,
            &[('3', Up)],
        ),
        row(
            "one moved off the dead one to a broken one",
            &[Answers, Mute, Broken],
            &[('1', '2'), ('3', '2')],
            Some(&["s2"]),
            &[('3', Up)],
        ),
    ] {
        let all: Vec<_> = (['1', '2', '3'].into_iter().zip(servers))
            .map(|(server, is)| {
                let mut on = machine(server, &format!("machine-{server}"));
                on.runtime.capabilities = [LIST_PEER_SPECS_CAPABILITY.to_owned()].into();
                (server, *is, on)
            })
            .collect();
        let ran = |server: char| json!({"spec": own(server, server).resolved_spec});
        let mut kept = PeerSpecs {
            specs: (all.iter())
                .map(|(server, ..)| copy(*server, 5, ran(*server)))
                .collect(),
            whole: all.iter().map(|(.., on)| on.id).collect(),
        };
        if case.contains("nobody has") {
            kept.whole.retain(|whole| *whole != all[2].2.id);
        }
        if case.contains("moved") {
            kept.specs.push(copy('2', 4, ran('3')));
        }
        let ids = |wanted: &[Is]| -> Vec<_> {
            (all.iter())
                .filter(|(_, is, _)| wanted.contains(is))
                .map(|(.., on)| on.id)
                .collect()
        };
        let mute = ids(&[Mute]);
        let served = all.clone();
        let mut client = crate::connect::test_support::fleet_routes(
            crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
            &ids(&[Answers, Broken]),
            &mute,
            move |asked, rpc: tonic::Request<ployz_core::OpaquePayload>| {
                let (server, is, _) = served
                    .iter()
                    .find(|(.., on)| on.id == asked)
                    .unwrap()
                    .clone();
                let sees = |of: char| down.contains(&(server, of));
                let list = || {
                    let machines = (served.iter()).map(|(of, _, on)| {
                        let (mut heard, link) = match sees(*of) {
                            true => (
                                ployz_core::MembershipObservation::Unknown,
                                WireGuardObservation::Down {
                                    since_handshake_secs: Some(300),
                                },
                            ),
                            false => (
                                ployz_core::MembershipObservation::Up,
                                WireGuardObservation::Up,
                            ),
                        };
                        if case.contains("still hears") {
                            heard = ployz_core::MembershipObservation::Up;
                        }
                        let mut seen = MachineObservation::new(on.clone(), heard);
                        seen.wireguard = Some(link);
                        seen
                    });
                    ployz_core::MachineList {
                        enrollment: None,
                        machines: machines.collect(),
                    }
                };
                let asked = rpc.into_inner().decode_request().unwrap().body;
                let answer: ployz_core::RpcResponse =
                    if let ployz_core::RpcRequestBody::ListPeerSpecs(_) = asked {
                        kept.clone().into()
                    } else if let ployz_core::RpcRequestBody::ListMachines(_) = asked {
                        list().into()
                    } else if is == Answers {
                        let containers = vec![own(server, server)];
                        ployz_core::ContainerList { containers }.into()
                    } else {
                        ployz_core::RpcError::docker_down().into()
                    };
                async move { Ok(tonic::Response::new(answer.encode().unwrap())) }
            },
            &[],
            |_, _: tonic::Request<tonic::Streaming<ployz_core::OpaquePayload>>| async {
                Err::<tonic::Response<futures_util::stream::Empty<_>>, _>(
                    tonic::Status::unimplemented("no stream"),
                )
            },
        )
        .await;
        let cut: &[char] = match case {
            "the entry is cut off from all" | "two dead" => &['2', '3'],
            "only this client is cut off from it"
            | "all up, no Device key"
            | "only the entry is cut off from it"
            | "the entry's clock jumped, and it still hears the other" => &[],
            _ => &['2'],
        };
        let cut = (all.iter().filter(|(server, ..)| cut.contains(server))).map(|(.., on)| on.id);
        assert_eq!(cut_off(&client).await, cut.collect(), "{case}");
        let live = crate::patch::read_live(&mut client).await.unwrap();
        let found = read(&client, &live).await;
        let names = found.lost.map(|lost| {
            (lost.into_iter())
                .map(|lost| lost.service.to_string())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            names,
            lost.map(|lost| lost.iter().map(|name| (*name).to_owned()).collect()),
            "{case}"
        );
        let unsure: Vec<_> = (unsure.iter())
            .map(|(server, seen)| Unsure {
                server: format!("machine-{server}").parse().unwrap(),
                seen: *seen,
            })
            .collect();
        assert_eq!(found.unsure, unsure, "{case}");
    }
}
