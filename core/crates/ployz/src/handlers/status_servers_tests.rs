use std::net::Ipv4Addr;

use std::num::NonZeroU32;
use std::time::{Duration, SystemTime};

use ployz_core::{
    ContainerAddress, ContainerKind, ContainerObservation, ContainerObservationParts, ContainerRun,
    ContainerRuntimeObservation, DeploymentLogId, HealthObservation, Machine, MachineFailure,
    MachineSuccess, MembershipEvidence, PartialResult, RpcErrorCode, ServiceMode, ServiceName,
    labels, service_containers,
};
use serde_json::json;

use super::*;
use crate::global_fixtures::{container_id, machine, qualified, running_on, service_id};

fn machines() -> [Machine; 3] {
    [
        machine('a', "machine-1"),
        machine('b', "machine-2"),
        machine('c', "machine-3"),
    ]
}

fn rotated_on(machine: &Machine, hex: char, rotation: CopyRotation) -> ContainerObservation {
    let mut copy = running_on(machine, hex);
    copy.try_update(|parts| {
        parts.rotation = Some(rotation);
        parts.address = Some(ContainerAddress(Ipv4Addr::new(10, 210, 0, 1)));
        parts.resolved_spec.ports = vec![ployz_core::PortPublication::Ingress {
            hostname: ployz_core::IngressHost::parse("web.example.com").unwrap(),
            load_balancer_port: std::num::NonZeroU16::new(443).unwrap(),
            container_port: std::num::NonZeroU16::new(80).unwrap(),
            http_protocol: ployz_core::HttpProtocol::Http,
            login: None,
        }];
    })
    .unwrap();
    copy
}

fn routed_on(machine: &Machine, hex: char) -> ContainerObservation {
    rotated_on(machine, hex, CopyRotation::In)
}

fn held() -> CopyRotation {
    CopyRotation::Held(DeploymentLogId::parse("run").unwrap())
}

fn service(name: &str, id: char, copies: [ContainerObservation; 2]) -> ServiceObservation {
    ServiceObservation {
        identity: qualified("app", name),
        service_id: service_id(id),
        containers: service_containers(copies),
        hook_containers: Vec::new(),
    }
}

fn web(copies: [ContainerObservation; 2]) -> ServiceObservation {
    service("web", 'a', copies)
}

fn routes_as_ployzd_answers(acked: &[(&Machine, &[char])], down: &[&Machine]) -> RoutesRead {
    RoutesRead {
        routes: acked
            .iter()
            .map(|(machine, copies)| {
                let copies = copies
                    .iter()
                    .map(|copy| (container_id(*copy), ployz_core::Routed::In))
                    .collect();
                (machine.id, Some(copies))
            })
            .chain(down.iter().map(|machine| (machine.id, None)))
            .collect(),
        complete: true,
        down: down.iter().map(|machine| machine.id).collect(),
        token: None,
    }
}

fn listed(up: &[&Machine], down: &[&Machine]) -> Vec<MachineObservation> {
    let up = up
        .iter()
        .map(|machine| MachineObservation::new((*machine).clone(), MembershipObservation::Up));
    let down = down.iter().map(|machine| MachineObservation {
        membership_evidence: Some(MembershipEvidence::Down),
        ..MachineObservation::new((*machine).clone(), MembershipObservation::Down)
    });
    up.chain(down).collect()
}

fn unavailable(message: &str) -> RpcError {
    RpcError::unavailable(message.to_owned())
}

fn listing(failed: &[&Machine]) -> LiveServices<RpcError> {
    LiveServices {
        containers: PartialResult {
            successes: Vec::new(),
            failures: failed
                .iter()
                .map(|machine| MachineFailure {
                    machine_id: machine.id,
                    error: unavailable("connection refused"),
                })
                .collect(),
            omissions: Vec::new(),
        },
    }
}

fn checked(
    machines: Vec<MachineObservation>,
    reads: Vec<(ServiceObservation, Result<RoutesRead, RpcError>)>,
) -> Check {
    checked_routing(machines, reads, BTreeMap::new())
}

fn checked_routing(
    machines: Vec<MachineObservation>,
    reads: Vec<(ServiceObservation, Result<RoutesRead, RpcError>)>,
    routed: BTreeMap<MachineId, RoutedAddresses>,
) -> Check {
    judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines,
        copies: Copies::Listed {
            live: listing(&[]),
            reads,
            routed: routed
                .into_iter()
                .map(|(machine, routed)| (machine, Ok(routed)))
                .collect(),
            handed: BTreeMap::new(),
        },
    })
}

fn web_routed_at(copies: &[(char, [u8; 4])]) -> RoutedAddresses {
    RoutedAddresses {
        routes: Some(BTreeMap::from([(
            qualified("app", "web"),
            copies
                .iter()
                .map(|(hex, address)| {
                    (
                        container_id(*hex),
                        ContainerAddress(Ipv4Addr::from(*address)),
                    )
                })
                .collect(),
        )])),
    }
}

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn judged_in_app(observed: Observed) -> Check {
    judged_deploying(observed, &[])
}

/// `deployed` pairs each Service's name with the name its containers carry. Each is
/// also in Working State.
fn judged_deploying(observed: Observed, deployed: &[(&str, &str)]) -> Check {
    let authored: Vec<&str> = deployed.iter().map(|(name, _)| *name).collect();
    judged_authoring(observed, deployed, &authored)
}

fn judged_authoring(observed: Observed, deployed: &[(&str, &str)], authored: &[&str]) -> Check {
    let deployed: BTreeMap<ServiceName, ServiceName> = deployed
        .iter()
        .map(|(name, runtime)| {
            (
                ServiceName::parse(*name).unwrap(),
                ServiceName::parse(*runtime).unwrap(),
            )
        })
        .collect();
    let authored: BTreeSet<ServiceName> = authored
        .iter()
        .map(|name| ServiceName::parse(*name).unwrap())
        .collect();
    judge(
        observed,
        &qualified("app", "web").namespace,
        now(),
        &deployed,
        Some(&authored),
        BTreeMap::new(),
        |words| format!("ployz {}", words.join(" ")),
    )
}

fn warned(check: &Check) -> Vec<String> {
    check.warn();
    let (_, json) = crate::ui::captured(|| crate::ui::Answer::granted().show(&json!({})));
    json.and_then(|json| json.get("warnings").cloned())
        .map(|warnings| serde_json::from_value(warnings).unwrap())
        .unwrap_or_default()
}

fn web_copy(
    machine: &Machine,
    hex: char,
    rotation: CopyRotation,
    runtime: ContainerRuntimeObservation,
    replicas: u32,
    created: i64,
) -> ContainerObservation {
    let mut copy = rotated_on(machine, hex, rotation);
    copy.try_update(|parts| {
        parts.runtime = runtime;
        parts.created_at_unix_nanos = created;
        parts.resolved_spec.name = ServiceName::parse("web").unwrap();
        parts.resolved_spec.mode = ServiceMode::Replicated {
            replicas: NonZeroU32::new(replicas).unwrap(),
        };
    })
    .unwrap();
    copy
}

fn listed_copies(copies: Vec<ContainerObservation>) -> LiveServices<RpcError> {
    let mut by_machine: Vec<MachineSuccess<Vec<ContainerObservation>>> = Vec::new();
    for copy in copies {
        match by_machine
            .iter_mut()
            .find(|success| success.machine_id == copy.machine_id)
        {
            Some(success) => success.value.push(copy),
            None => by_machine.push(MachineSuccess {
                machine_id: copy.machine_id,
                value: vec![copy],
            }),
        }
    }
    LiveServices {
        containers: PartialResult {
            successes: by_machine,
            failures: Vec::new(),
            omissions: Vec::new(),
        },
    }
}

fn judged(machines: Vec<MachineObservation>, live: LiveServices<RpcError>) -> Check {
    judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines,
        copies: Copies::Listed {
            live,
            reads: Vec::new(),
            routed: BTreeMap::new(),
            handed: BTreeMap::new(),
        },
    })
}

#[test]
fn status_names_a_server_whose_docker_disk_is_nearly_full() {
    let [mut one, mut two, _] = machines();
    for (machine, nearly_full) in [(&mut one, true), (&mut two, false)] {
        machine.runtime.docker_disk_flags = Some(ployz_core::DockerDiskFlags {
            nearly_full,
            under_build_floor: false,
        });
    }
    let attention = disk_attention(&listed(&[&one, &two], &[]));
    assert_eq!(
        serde_json::to_value(&attention).unwrap(),
        json!([{
            "reason": "disk_full",
            "message": "Its disk is nearly full. \
                        Pulling an image onto it can fail until you free space.",
            "machine": "machine-1",
        }])
    );
}

#[test]
fn status_names_a_service_whose_copies_crash() {
    let [one, two, three] = machines();
    let check = judged(
        listed(&[&one, &two, &three], &[]),
        listed_copies(vec![
            restarted(
                web_copy(
                    &one,
                    '1',
                    CopyRotation::In,
                    ContainerRuntimeObservation::Restarting,
                    2,
                    1,
                ),
                7,
                Duration::from_secs(9),
            ),
            restarted(
                web_copy(
                    &two,
                    '2',
                    CopyRotation::In,
                    ContainerRuntimeObservation::Exited { code: 1 },
                    2,
                    1,
                ),
                5,
                Duration::from_secs(3),
            ),
        ]),
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "copies_not_serving",
            "message": "Serving 0 of 2 copies. machine-1 restarting, machine-2 exited with code 1.",
            "next": "ployz logs web",
            "service": "app/web",
            "serving": 0,
            "wanted": 2,
            "copies": [
                {"machine": "machine-1", "container": "1".repeat(64), "rotation": "in", "runtime": {"state": "restarting"}, "run": {"restart_count": 7, "started_at_unix_nanos": 1_799_999_991_000_000_000_i64}},
                {"machine": "machine-2", "container": "2".repeat(64), "rotation": "in", "runtime": {"state": "exited", "code": 1}, "run": {"restart_count": 5, "started_at_unix_nanos": 1_799_999_997_000_000_000_i64}},
            ],
        }])
    );
    assert!(warned(&check).is_empty());
    assert_eq!(
        super::super::status::rendered(check.attention),
        "organization  ?\nsigned in as  local\nweb           Serving 0 of 2 copies. machine-1 restarting, machine-2 exited with code 1.\n"
    );
}

fn restarted(copy: ContainerObservation, restarts: i64, up: Duration) -> ContainerObservation {
    started_at(copy, restarts, now() - up)
}

fn started_at(
    copy: ContainerObservation,
    restarts: i64,
    started: SystemTime,
) -> ContainerObservation {
    edited(copy, |parts| {
        parts.run = Some(ContainerRun {
            restart_count: restarts,
            started_at_unix_nanos: started
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                .try_into()
                .unwrap(),
        });
    })
}

fn up_without_a_check() -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Running {
        health: HealthObservation::NotConfigured,
    }
}

#[test]
fn status_names_a_crash_looping_copy_while_it_is_briefly_up() {
    let [_, two, _] = machines();
    let check = judged_copies(vec![restarted(
        web_copy(&two, '2', CopyRotation::In, up_without_a_check(), 1, 1),
        6,
        Duration::from_secs(3),
    )]);

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "copies_not_serving",
            "message": "Serving 0 of 1 copy. machine-2 restarted 6 times, up 3 s.",
            "next": "ployz logs web",
            "service": "app/web",
            "serving": 0,
            "wanted": 1,
            "copies": [{
                "machine": "machine-2",
                "container": "2".repeat(64),
                "rotation": "in",
                "runtime": {"state": "running", "health": "not_configured"},
                "run": {"restart_count": 6, "started_at_unix_nanos": 1_799_999_997_000_000_000_i64},
            }],
        }])
    );
    assert_eq!(
        super::super::status::rendered(check.attention),
        "organization  ?\nsigned in as  local\nweb           Serving 0 of 1 copy. machine-2 restarted 6 times, up 3 s.\n"
    );
}

#[test]
fn a_copy_that_stays_up_after_docker_restarted_it_is_no_row() {
    let [_, two, _] = machines();
    let check = judged_copies(vec![restarted(
        web_copy(&two, '2', CopyRotation::In, up_without_a_check(), 1, 1),
        6,
        Duration::from_secs(60),
    )]);

    assert!(check.attention.is_empty(), "{:?}", messages(&check));
}

#[test]
fn a_restarted_copy_that_started_after_the_cli_clock_reads_is_no_row() {
    let [_, two, _] = machines();
    let check = judged_copies(vec![started_at(
        web_copy(&two, '2', CopyRotation::In, up_without_a_check(), 1, 1),
        1,
        now() + Duration::from_secs(5),
    )]);

    assert!(check.attention.is_empty(), "{:?}", messages(&check));
}

#[test]
fn an_exited_copy_docker_gave_up_restarting_keeps_its_exit_code() {
    let [one, two, _] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 2, 1),
        restarted(
            web_copy(
                &two,
                '2',
                CopyRotation::In,
                ContainerRuntimeObservation::Exited { code: 2 },
                2,
                1,
            ),
            3,
            Duration::from_secs(2),
        ),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 1 of 2 copies. machine-2 exited with code 2."]
    );
}

#[test]
fn status_names_a_service_left_draining() {
    let [one, two, three] = machines();
    let running = || ContainerRuntimeObservation::Running {
        health: HealthObservation::Healthy,
    };
    let check = judged(
        listed(&[&one, &two, &three], &[]),
        listed_copies(vec![
            web_copy(&one, '1', CopyRotation::Out, running(), 3, 1),
            web_copy(&two, '2', CopyRotation::Out, running(), 3, 1),
            web_copy(&three, '3', CopyRotation::In, running(), 3, 2),
        ]),
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "copies_not_serving",
            "message": "Serving 1 of 3 copies. machine-1 draining, machine-2 draining.",
            "next": "ployz deploy web",
            "service": "app/web",
            "serving": 1,
            "wanted": 3,
            "copies": [
                {"machine": "machine-1", "container": "1".repeat(64), "rotation": "out", "runtime": {"state": "running", "health": "healthy"}},
                {"machine": "machine-2", "container": "2".repeat(64), "rotation": "out", "runtime": {"state": "running", "health": "healthy"}},
            ],
        }])
    );
    assert!(warned(&check).is_empty());
    assert_eq!(
        super::super::status::rendered(check.attention),
        "organization  ?\nsigned in as  local\nweb           Serving 1 of 3 copies. machine-1 draining, machine-2 draining.\n"
    );
}

fn healthy() -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Running {
        health: HealthObservation::Healthy,
    }
}

fn edited(
    mut copy: ContainerObservation,
    edit: impl FnOnce(&mut ContainerObservationParts),
) -> ContainerObservation {
    copy.try_update(edit).unwrap();
    copy
}

fn judged_copies(copies: Vec<ContainerObservation>) -> Check {
    let [one, two, three] = machines();
    judged(listed(&[&one, &two, &three], &[]), listed_copies(copies))
}

fn messages(check: &Check) -> Vec<&str> {
    check
        .attention
        .iter()
        .map(|attention| attention.message())
        .collect()
}

#[test]
fn no_row_while_the_old_copies_of_a_finished_deploy_still_drain() {
    let [one, two, _] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 2, 2),
        web_copy(&two, '2', CopyRotation::In, healthy(), 2, 2),
        web_copy(&one, '3', CopyRotation::Out, healthy(), 2, 1),
        web_copy(&two, '4', CopyRotation::Out, healthy(), 2, 1),
    ]);

    assert!(check.attention.is_empty());
    assert!(warned(&check).is_empty());
}

#[test]
fn while_a_deploy_is_cancelling_status_skips_the_copy_check() {
    let [one, two, three] = machines();
    let check = judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines: listed(&[&one, &two, &three], &[]),
        copies: Copies::RollingOut(rolling_out(&[deployment(12, "cancelling")]).unwrap()),
    });

    assert!(check.attention.is_empty());
    assert_eq!(
        warned(&check),
        [
            "Not checking which copies serve or which Servers picked up the new copies while deployment #12 is in progress."
        ]
    );
}

#[test]
fn a_count_left_high_by_a_scale_down_is_no_row() {
    let [one, ..] = machines();
    let check = judged_copies(vec![web_copy(&one, '1', CopyRotation::In, healthy(), 3, 1)]);

    assert!(check.attention.is_empty());
}

#[test]
fn a_copy_the_user_stopped_is_no_row() {
    let [one, ..] = machines();
    let stopped = edited(
        web_copy(
            &one,
            '1',
            held(),
            ContainerRuntimeObservation::Exited { code: 0 },
            1,
            1,
        ),
        |parts| parts.stopped = true,
    );

    assert!(judged_copies(vec![stopped]).attention.is_empty());
}

#[test]
fn an_out_copy_that_exited_is_no_row() {
    let [one, ..] = machines();
    let check = judged_copies(vec![web_copy(
        &one,
        '1',
        CopyRotation::Out,
        ContainerRuntimeObservation::Exited { code: 1 },
        1,
        1,
    )]);

    assert!(check.attention.is_empty());
}

#[test]
fn a_pending_copy_that_restarts_is_left_over_not_short() {
    let [one, ..] = machines();
    let check = judged_copies(vec![web_copy(
        &one,
        '1',
        CopyRotation::Pending,
        ContainerRuntimeObservation::Restarting,
        1,
        1,
    )]);

    assert_eq!(
        messages(&check),
        ["1 copy no deploy brought into routing takes no traffic. machine-1 restarting."]
    );
}

#[test]
fn status_names_a_copy_a_failed_deploy_left_running_beside_the_serving_one() {
    let [one, two, three] = machines();
    let unhealthy = ContainerRuntimeObservation::Running {
        health: HealthObservation::Unhealthy,
    };
    let check = judged_deploying(
        Observed {
            down_with_full_disk: BTreeSet::new(),
            machines: listed(&[&one, &two, &three], &[]),
            copies: Copies::Listed {
                live: listed_copies(vec![
                    web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1),
                    web_copy(&one, '2', CopyRotation::Pending, unhealthy, 1, 2),
                ]),
                reads: Vec::new(),
                routed: BTreeMap::new(),
                handed: BTreeMap::new(),
            },
        },
        &[("web", "web")],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "copies_left_pending",
            "message": "1 copy no deploy brought into routing takes no traffic. machine-1 running, unhealthy.",
            "next": "ployz deploy web",
            "service": "app/web",
            "copies": [{
                "machine": "machine-1",
                "container": "2".repeat(64),
                "rotation": "pending",
                "runtime": {"state": "running", "health": "unhealthy"},
            }],
        }])
    );
    assert!(warned(&check).is_empty());
}

fn stopped_by(
    machine: &Machine,
    hex: char,
    run: &DeploymentLogId,
    replicas: u32,
    replacement: char,
) -> ContainerObservation {
    edited(
        web_copy(
            machine,
            hex,
            CopyRotation::Held(run.clone()),
            ContainerRuntimeObservation::Exited { code: 0 },
            replicas,
            1,
        ),
        |parts| {
            parts.stopped = true;
            parts.handed_off = Some(run.clone());
            parts.replaced_by = Some(container_id(replacement));
        },
    )
}

fn made_by(copy: ContainerObservation, run: &DeploymentLogId) -> ContainerObservation {
    edited(copy, |parts| {
        parts
            .labels
            .insert(labels::DEPLOYMENT_ID.into(), run.to_string());
    })
}

fn judged_web(copies: Vec<ContainerObservation>) -> Check {
    let [one, two, three] = machines();
    judged_deploying(
        Observed {
            down_with_full_disk: BTreeSet::new(),
            machines: listed(&[&one, &two, &three], &[]),
            copies: Copies::Listed {
                live: listed_copies(copies),
                reads: Vec::new(),
                routed: BTreeMap::new(),
                handed: BTreeMap::new(),
            },
        },
        &[("web", "web")],
    )
}

#[test]
fn a_copy_a_deploy_stopped_to_replace_names_its_server_and_service_start() {
    let [one, two, _] = machines();
    let run = DeploymentLogId::parse("dead-run").unwrap();
    let check = judged_web(vec![
        stopped_by(&one, '1', &run, 2, '2'),
        made_by(
            web_copy(&one, '2', CopyRotation::Pending, healthy(), 2, 2),
            &run,
        ),
        web_copy(&two, '3', CopyRotation::In, healthy(), 2, 1),
    ]);

    let attention = serde_json::to_value(&check.attention).unwrap();
    assert_eq!(
        attention,
        json!([{
            "reason": "stopped_for_deploy",
            "message": "A deploy is replacing it on machine-1, or stopped partway there. If no deploy is running, run `ployz service start web` to bring the old version back.",
            "next": "ployz service start web",
            "service": "app/web",
            "copies": [{
                "machine": "machine-1",
                "container": "1".repeat(64),
                "rotation": {"held": "dead-run"},
                "runtime": {"state": "exited", "code": 0},
            }],
        }])
    );
}

#[test]
fn a_copy_handed_to_a_server_that_went_away_names_start_anyway() {
    let [one, two, three] = machines();
    let run = DeploymentLogId::parse("dead-run").unwrap();
    let namespace = qualified("app", "web").namespace;
    let docker = ployz_store::docker_volume(&namespace, "d36cf060").unwrap();
    let stopped = edited(stopped_by(&one, '1', &run, 1, '2'), |parts| {
        let mut spec = serde_json::to_value(&parts.resolved_spec).unwrap();
        let fields = spec.as_object_mut().unwrap();
        fields.insert(
            "volumes".into(),
            json!([{"reference": "data", "source": {"kind": "provisioned",
            "name": docker, "maximum_bytes": 1_073_741_824_u64,
            "scope": {"namespace": "app", "logical_name": "vol-d36cf060"}}}]),
        );
        fields.insert(
            "mounts".into(),
            json!([{"volume": "data", "target": "/data"}]),
        );
        parts.resolved_spec = serde_json::from_value(spec).unwrap();
    });
    let web = ServiceName::parse("web").unwrap();
    let deployed = BTreeMap::from([(web.clone(), web.clone())]);
    let authored = BTreeSet::from([web]);
    let judged = |successor: &Machine, down: &[&Machine], volumes| {
        let up: Vec<&Machine> = [&one, &two, &three]
            .into_iter()
            .filter(|machine| !down.iter().any(|down| down.id == machine.id))
            .collect();
        judge(
            Observed {
                down_with_full_disk: BTreeSet::new(),
                machines: listed(&up, down),
                copies: Copies::Listed {
                    live: listed_copies(vec![stopped.clone()]),
                    reads: Vec::new(),
                    routed: BTreeMap::new(),
                    handed: BTreeMap::from([((one.id, qualified("app", "web")), successor.id)]),
                },
            },
            &namespace,
            now(),
            &deployed,
            Some(&authored),
            volumes,
            |words| format!("ployz {}", words.join(" ")),
        )
    };
    let stopped_for_deploy = |check: &Check| {
        check
            .attention
            .iter()
            .find(|attention| attention.reason() == "stopped_for_deploy")
            .map(|attention| serde_json::to_value(attention).unwrap())
            .unwrap_or_else(|| panic!("{:?}", messages(check)))
    };
    let named = || BTreeMap::from([(docker.clone(), VolumeName::parse("fdata-7").unwrap())]);

    let silent = stopped_for_deploy(&judged(&three, &[&three], named()));
    assert_eq!(
        silent.get("next"),
        Some(&json!("ployz volume start-anyway fdata-7 --on machine-1")),
    );
    assert_eq!(
        silent.get("message"),
        Some(&json!(
            "It was handed to machine-3, which isn't answering, so Ployz can't tell if it runs there. Deploy again once machine-3 answers, or run `ployz volume start-anyway fdata-7 --on machine-1` to start it on machine-1 now."
        )),
    );

    let unnamed = stopped_for_deploy(&judged(&three, &[&three], BTreeMap::new()));
    assert_eq!(unnamed.get("next"), Some(&json!("ployz service start web")));

    let answering = stopped_for_deploy(&judged(&three, &[], named()));
    assert_eq!(
        answering.get("next"),
        Some(&json!("ployz service start web"))
    );
}

#[test]
fn a_copy_whose_own_replacement_took_over_is_not_named_stopped_for_a_deploy() {
    let [one, ..] = machines();
    let run = DeploymentLogId::parse("dead-run").unwrap();
    let check = judged_web(vec![
        stopped_by(&one, '1', &run, 1, '2'),
        made_by(web_copy(&one, '2', CopyRotation::In, healthy(), 1, 2), &run),
    ]);

    assert!(check.attention.is_empty(), "{:?}", messages(&check));
}

#[test]
fn a_copy_is_named_stopped_for_a_deploy_until_its_own_replacement_takes_over() {
    let [one, ..] = machines();
    let run = DeploymentLogId::parse("dead-run").unwrap();
    let check = judged_web(vec![
        stopped_by(&one, '1', &run, 2, '2'),
        made_by(web_copy(&one, '2', CopyRotation::In, healthy(), 2, 2), &run),
        stopped_by(&one, '3', &run, 2, '4'),
        made_by(
            web_copy(&one, '4', CopyRotation::Pending, healthy(), 2, 2),
            &run,
        ),
    ]);

    let stopped = check
        .attention
        .iter()
        .find(|attention| attention.reason() == "stopped_for_deploy")
        .map(|attention| serde_json::to_value(attention).unwrap());
    assert_eq!(
        stopped.as_ref().map(|stopped| stopped["copies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|copy| copy["container"].clone())
            .collect::<Vec<_>>()),
        Some(vec![json!("3".repeat(64))]),
        "{:?}",
        messages(&check)
    );
}

fn left_pending_hint(deployed: &[(&str, &str)], authored: &[&str]) -> Vec<Option<String>> {
    let [one, two, three] = machines();
    let check = judged_authoring(
        Observed {
            down_with_full_disk: BTreeSet::new(),
            machines: listed(&[&one, &two, &three], &[]),
            copies: Copies::Listed {
                live: listed_copies(vec![
                    web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1),
                    web_copy(&one, '2', CopyRotation::Pending, healthy(), 1, 2),
                ]),
                reads: Vec::new(),
                routed: BTreeMap::new(),
                handed: BTreeMap::new(),
            },
        },
        deployed,
        authored,
    );
    check
        .attention
        .into_iter()
        .filter(|attention| attention.reason() == "copies_left_pending")
        .map(|attention| attention.command().map(str::to_owned))
        .collect()
}

#[test]
fn a_left_pending_copy_points_at_the_service_by_its_authored_name() {
    assert_eq!(
        left_pending_hint(&[("site", "web")], &["site"]),
        [Some("ployz deploy site".to_owned())]
    );
}

#[test]
fn a_left_pending_copy_of_a_removed_service_points_at_a_whole_deploy() {
    assert_eq!(
        left_pending_hint(&[("web", "web")], &[]),
        [Some("ployz deploy".to_owned())]
    );
}

#[test]
fn a_left_pending_copy_when_the_store_does_not_say_what_is_authored_names_the_service() {
    let [one, two, three] = machines();
    let deployed: BTreeMap<ServiceName, ServiceName> = [(
        ServiceName::parse("site").unwrap(),
        ServiceName::parse("web").unwrap(),
    )]
    .into();
    let check = judge(
        Observed {
            down_with_full_disk: BTreeSet::new(),
            machines: listed(&[&one, &two, &three], &[]),
            copies: Copies::Listed {
                live: listed_copies(vec![
                    web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1),
                    web_copy(&one, '2', CopyRotation::Pending, healthy(), 1, 2),
                ]),
                reads: Vec::new(),
                routed: BTreeMap::new(),
                handed: BTreeMap::new(),
            },
        },
        &qualified("app", "web").namespace,
        now(),
        &deployed,
        None,
        BTreeMap::new(),
        |words| format!("ployz {}", words.join(" ")),
    );
    let hints: Vec<_> = check
        .attention
        .iter()
        .filter(|attention| attention.reason() == "copies_left_pending")
        .map(|attention| attention.command().map(str::to_owned))
        .collect();
    assert_eq!(hints, [Some("ployz deploy site".to_owned())]);
}

#[test]
fn a_copy_with_no_recorded_rotation_is_not_named_left_pending() {
    let [one, ..] = machines();
    let check = judged_copies(vec![edited(
        web_copy(&one, '1', CopyRotation::Pending, healthy(), 1, 1),
        |parts| parts.rotation = None,
    )]);

    assert!(
        check
            .attention
            .iter()
            .all(|attention| attention.reason() != "copies_left_pending")
    );
}

#[test]
fn a_copy_left_pending_on_a_down_server_is_not_named() {
    let [one, two, three] = machines();
    let check = judged(
        listed(&[&one, &three], &[&two]),
        listed_copies(vec![
            web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1),
            web_copy(&two, '2', CopyRotation::Pending, healthy(), 1, 2),
        ]),
    );

    assert_eq!(
        check
            .attention
            .iter()
            .map(|attention| attention.reason())
            .collect::<Vec<_>>(),
        ["machine_down"]
    );
}

fn cut_for_a_volume_move(machine: &Machine) -> ContainerObservation {
    web_copy(
        machine,
        '1',
        CopyRotation::In,
        ContainerRuntimeObservation::Exited { code: 143 },
        1,
        1,
    )
}

#[test]
fn status_names_the_copy_a_volume_move_cut_until_its_new_copy_is_in() {
    let [one, ..] = machines();
    let check = judged_copies(vec![cut_for_a_volume_move(&one)]);

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "copies_not_serving",
            "message": "Serving 0 of 1 copy. machine-1 exited with code 143.",
            "next": "ployz logs web",
            "service": "app/web",
            "serving": 0,
            "wanted": 1,
            "copies": [
                {"machine": "machine-1", "container": "1".repeat(64), "rotation": "in", "runtime": {"state": "exited", "code": 143}},
            ],
        }])
    );
}

#[test]
fn a_volume_move_whose_new_copy_is_in_is_no_row() {
    let [one, two, _] = machines();
    let check = judged_copies(vec![
        cut_for_a_volume_move(&one),
        web_copy(&two, '2', CopyRotation::In, healthy(), 1, 2),
    ]);

    assert!(check.attention.is_empty());
}

#[test]
fn a_crashing_copy_on_a_down_machine_shows_only_the_down_row() {
    let [one, two, three] = machines();
    let check = judged(
        listed(&[&one, &two], &[&three]),
        omitted_by(
            listed_copies(vec![web_copy(
                &three,
                '3',
                CopyRotation::In,
                ContainerRuntimeObservation::Restarting,
                1,
                1,
            )]),
            &three,
        ),
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "machine_down",
            "message": "Down. Its copies serve again once it's back.",
            "machine": "machine-3",
        }])
    );
}

fn web_running_beside_deployed(
    machines: Vec<MachineObservation>,
    live: LiveServices<RpcError>,
    deployed: &[(&str, &str)],
) -> Check {
    judged_deploying(
        Observed {
            down_with_full_disk: BTreeSet::new(),
            machines,
            copies: Copies::Listed {
                live,
                reads: Vec::new(),
                routed: BTreeMap::new(),
                handed: BTreeMap::new(),
            },
        },
        deployed,
    )
}

#[test]
fn status_names_a_deployed_service_with_no_copies() {
    let [one, two, three] = machines();
    let check = web_running_beside_deployed(
        listed(&[&one, &two, &three], &[]),
        listed_copies(vec![web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1)]),
        &[("web", "web"), ("api", "api")],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "no_copies",
            "message": NO_COPIES,
            "next": "ployz deploy api",
            "service": "app/api",
        }])
    );
    assert!(warned(&check).is_empty());
    assert_eq!(
        super::super::status::rendered(check.attention),
        format!("organization  ?\nsigned in as  local\napi           {NO_COPIES}\n")
    );
}

const NO_COPIES: &str = "No copies running. For a global Service, no Server matches its placement.";

#[test]
fn a_service_removed_from_config_with_no_copies_points_at_a_plain_deploy() {
    let [one, two, three] = machines();
    let check = judged_authoring(
        Observed {
            down_with_full_disk: BTreeSet::new(),
            machines: listed(&[&one, &two, &three], &[]),
            copies: Copies::Listed {
                live: listed_copies(vec![web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1)]),
                reads: Vec::new(),
                routed: BTreeMap::new(),
                handed: BTreeMap::new(),
            },
        },
        &[("web", "web"), ("api", "api")],
        &["web"],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "no_copies",
            "message": NO_COPIES,
            "next": "ployz deploy",
            "service": "app/api",
        }])
    );
}

#[test]
fn a_renamed_service_is_found_by_the_name_its_copies_carry() {
    let [one, two, three] = machines();
    let check = web_running_beside_deployed(
        listed(&[&one, &two, &three], &[]),
        listed_copies(vec![web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1)]),
        &[("site", "web")],
    );

    assert!(check.attention.is_empty());
}

#[test]
fn a_down_server_hides_a_deployed_service_with_no_copies_behind_its_down_row() {
    let [one, two, three] = machines();
    let check = web_running_beside_deployed(
        listed(&[&one, &two], &[&three]),
        omitted_by(
            listed_copies(vec![web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1)]),
            &three,
        ),
        &[("web", "web"), ("api", "api")],
    );

    let reasons: Vec<&str> = check
        .attention
        .iter()
        .map(|attention| attention.reason())
        .collect();
    assert_eq!(reasons, ["machine_down"]);
}

#[test]
fn an_unanswered_server_hides_a_deployed_service_with_no_copies_behind_its_warning() {
    let [one, two, three] = machines();
    let check = web_running_beside_deployed(
        listed(&[&one, &two, &three], &[]),
        unanswered_by(
            listed_copies(vec![web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1)]),
            &two,
        ),
        &[("web", "web"), ("api", "api")],
    );

    assert!(check.attention.is_empty());
    assert_eq!(warned(&check), [MACHINE_2_DID_NOT_ANSWER]);
}

#[test]
fn status_names_a_global_service_with_a_copy_that_restarts() {
    let [one, two, _] = machines();
    let check = judged_copies(vec![
        global(web_copy(&one, '1', CopyRotation::In, healthy(), 1, 1)),
        global(web_copy(
            &two,
            '2',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            1,
            1,
        )),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 1 of 2 copies. machine-2 restarting."]
    );
}

fn global(copy: ContainerObservation) -> ContainerObservation {
    edited(copy, |parts| parts.resolved_spec.mode = ServiceMode::Global)
}

#[test]
fn a_global_copy_left_draining_on_a_drained_server_is_no_row() {
    let [one, two, three] = machines();
    let check = judged_copies(vec![
        global(web_copy(&one, '1', CopyRotation::In, healthy(), 1, 2)),
        global(web_copy(&two, '2', CopyRotation::In, healthy(), 1, 2)),
        global(web_copy(&three, '3', CopyRotation::Out, healthy(), 1, 1)),
    ]);

    assert!(check.attention.is_empty());
}

#[test]
fn a_global_copy_replaced_on_its_server_is_no_row() {
    let [one, ..] = machines();
    let check = judged_copies(vec![
        global(web_copy(&one, '1', CopyRotation::Out, healthy(), 1, 1)),
        global(web_copy(&one, '2', CopyRotation::In, healthy(), 1, 2)),
    ]);

    assert!(check.attention.is_empty());
}

#[test]
fn a_copy_held_through_a_restart_beside_a_surplus_out_copy_is_no_row() {
    let [one, two, three] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 2, 2),
        web_copy(&two, '2', held(), healthy(), 2, 2),
        web_copy(&three, '3', CopyRotation::Out, healthy(), 2, 1),
    ]);

    assert!(check.attention.is_empty());
}

fn stopped_after_a_failed_deploy(copy: ContainerObservation) -> ContainerObservation {
    edited(copy, |parts| {
        parts.runtime = ContainerRuntimeObservation::Exited { code: 143 };
        parts.stopped = true;
    })
}

#[test]
fn a_new_copy_held_by_a_failed_deploy_does_not_hide_the_old_copy_restarting() {
    let [one, _, three] = machines();
    let check = judged_copies(vec![
        web_copy(
            &one,
            '1',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            1,
            1,
        ),
        stopped_after_a_failed_deploy(web_copy(&three, '3', held(), healthy(), 1, 2)),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 0 of 1 copy. machine-1 restarting."]
    );
}

#[test]
fn a_copy_held_under_its_own_deploy_does_not_hide_a_restarting_copy() {
    let [one, two, three] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 2, 1),
        web_copy(
            &two,
            '2',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            2,
            1,
        ),
        edited(
            stopped_after_a_failed_deploy(web_copy(&three, '3', held(), healthy(), 2, 2)),
            |parts| {
                parts
                    .labels
                    .insert(labels::DEPLOYMENT_ID.to_owned(), "run".to_owned());
            },
        ),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 1 of 2 copies. machine-2 restarting."]
    );
}

#[test]
fn a_held_copy_is_not_counted_among_the_copies_that_should_serve() {
    let [one, two, three] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 3, 1),
        web_copy(&two, '2', held(), healthy(), 3, 1),
        web_copy(
            &three,
            '3',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            3,
            1,
        ),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 1 of 2 copies. machine-3 restarting."]
    );
}

#[test]
fn the_count_comes_from_the_in_copies_not_from_an_out_copy_a_failed_deploy_left() {
    let [one, two, three] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 2, 1),
        web_copy(&two, '2', CopyRotation::In, healthy(), 2, 1),
        web_copy(&three, '3', CopyRotation::Out, healthy(), 3, 2),
    ]);

    assert!(check.attention.is_empty());
}

#[test]
fn the_mode_comes_from_the_in_copies_not_from_a_newer_out_copy() {
    let [one, two, three] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 2, 1),
        web_copy(&two, '2', CopyRotation::Out, healthy(), 2, 1),
        global(web_copy(&three, '3', CopyRotation::Out, healthy(), 2, 2)),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 1 of 2 copies. machine-2 draining, machine-3 draining."]
    );
}

#[test]
fn a_leftover_out_copy_after_a_scale_down_is_named_until_a_deploy_removes_it() {
    let [one, two, three] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 3, 2),
        web_copy(&two, '2', CopyRotation::In, healthy(), 3, 2),
        web_copy(&three, '3', CopyRotation::Out, healthy(), 3, 1),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 2 of 3 copies. machine-3 draining."]
    );
}

#[test]
fn the_count_comes_from_the_newest_kept_copy_not_from_a_failed_deploy() {
    let [one, two, three] = machines();
    let restarting = || ContainerRuntimeObservation::Restarting;
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 4, 1),
        web_copy(&two, '2', CopyRotation::In, healthy(), 4, 1),
        web_copy(&three, '3', CopyRotation::In, restarting(), 4, 1),
        web_copy(&one, '4', CopyRotation::In, restarting(), 4, 1),
        web_copy(&two, '5', CopyRotation::Pending, healthy(), 2, 2),
        web_copy(&three, '6', CopyRotation::Pending, healthy(), 2, 2),
    ]);

    assert_eq!(
        messages(&check),
        [
            "Serving 2 of 4 copies. machine-1 restarting, machine-3 restarting.",
            "2 copies no deploy brought into routing take no traffic. machine-2 running, healthy, machine-3 running, healthy."
        ]
    );
}

#[test]
fn a_hook_container_counts_neither_as_serving_nor_as_kept() {
    let [one, two, three] = machines();
    let hook = |copy| edited(copy, |parts| parts.kind = ContainerKind::PreDeployHook);
    let check = judged_copies(vec![
        web_copy(
            &one,
            '1',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            3,
            1,
        ),
        hook(web_copy(&two, '2', CopyRotation::In, healthy(), 3, 2)),
        hook(web_copy(
            &three,
            '3',
            CopyRotation::In,
            ContainerRuntimeObservation::Exited { code: 1 },
            3,
            2,
        )),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 0 of 1 copy. machine-1 restarting."]
    );
}

fn unanswered_by(mut live: LiveServices<RpcError>, machine: &Machine) -> LiveServices<RpcError> {
    live.containers.failures.push(MachineFailure {
        machine_id: machine.id,
        error: unavailable("connection refused"),
    });
    live
}

const MACHINE_2_DID_NOT_ANSWER: &str = "machine-2 did not answer, so status may miss copies that do not serve and Servers that have not picked up the new copies.";

fn omitted_by(mut live: LiveServices<RpcError>, machine: &Machine) -> LiveServices<RpcError> {
    live.containers.omissions.push(machine.id);
    live
}

fn draining_beside(omitted: MachineObservation) -> Check {
    let [one, two, three] = machines();
    let mut observed = listed(&[&one, &two, &three], &[]);
    let machine = omitted.machine.clone();
    observed.push(omitted);
    judged(
        observed,
        omitted_by(
            listed_copies(vec![
                web_copy(&one, '1', CopyRotation::In, healthy(), 3, 2),
                web_copy(&two, '2', CopyRotation::In, healthy(), 3, 2),
                web_copy(&three, '3', CopyRotation::Out, healthy(), 3, 1),
            ]),
            &machine,
        ),
    )
}

#[test]
fn a_server_that_never_arrived_does_not_hide_a_draining_copy() {
    let unarrived = MachineObservation::new(machine('d', "machine-4"), MembershipObservation::Down);
    assert!(unarrived.unarrived());

    let check = draining_beside(unarrived);

    assert!(
        messages(&check).contains(&"Serving 2 of 3 copies. machine-3 draining."),
        "{:?}",
        messages(&check)
    );
    assert!(warned(&check).is_empty());
    assert!(
        !check.partial(),
        "a Server that never arrived holds no copies to miss"
    );
}

#[test]
fn a_server_that_has_not_joined_names_how_to_forget_it_by_id() {
    let [one, two, _] = machines();
    let never = machine('d', "machine-4");
    let mut observed = listed(&[&one], &[&two]);
    observed.push(MachineObservation::new(
        never.clone(),
        MembershipObservation::Down,
    ));

    let check = checked(observed, Vec::new());

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([
            {
                "reason": "machine_down",
                "message": "Down. Its copies serve again once it's back.",
                "machine": "machine-2",
            },
            {
                "reason": "machine_joining",
                "message": format!(
                    "Hasn't joined and may still be joining. Once that Server is deleted or won't \
                     join, take it out with `ployz server forget {}`.",
                    never.id.as_str()
                ),
                "machine": "machine-4",
            },
        ])
    );
}

#[test]
fn a_live_server_left_unasked_hides_a_draining_copy_behind_its_warning() {
    let unrecognized = MachineObservation {
        membership_evidence: Some(MembershipEvidence::Unrecognized {
            raw: "paused".to_owned(),
        }),
        ..MachineObservation::new(
            machine('d', "machine-4"),
            MembershipObservation::Unrecognized("paused".to_owned()),
        )
    };
    assert!(!unrecognized.unarrived());

    let check = draining_beside(unrecognized);

    assert!(check.attention.is_empty());
    assert_eq!(
        warned(&check),
        [
            "machine-4 did not answer, so status may miss copies that do not serve and Servers that have not picked up the new copies."
        ]
    );
}

#[test]
fn an_out_copy_does_not_stand_in_for_a_copy_on_a_server_that_did_not_answer() {
    let [one, two, three] = machines();
    let check = judged(
        listed(&[&one, &two, &three], &[]),
        unanswered_by(
            listed_copies(vec![
                web_copy(&one, '1', CopyRotation::In, healthy(), 2, 2),
                web_copy(&three, '3', CopyRotation::Out, healthy(), 2, 1),
            ]),
            &two,
        ),
    );

    assert!(check.attention.is_empty());
    assert_eq!(warned(&check), [MACHINE_2_DID_NOT_ANSWER]);
}

#[test]
fn a_restarting_copy_is_named_against_the_copies_status_saw() {
    let [one, two, three] = machines();
    let check = judged(
        listed(&[&one, &two, &three], &[]),
        unanswered_by(
            listed_copies(vec![web_copy(
                &one,
                '1',
                CopyRotation::In,
                ContainerRuntimeObservation::Restarting,
                2,
                1,
            )]),
            &two,
        ),
    );

    assert_eq!(
        messages(&check),
        ["Serving 0 of 1 copy. machine-1 restarting."]
    );
    assert_eq!(warned(&check), [MACHINE_2_DID_NOT_ANSWER]);
}

#[test]
fn an_out_copy_beside_a_down_server_leaves_only_the_down_row() {
    let [one, two, three] = machines();
    let check = judged(
        listed(&[&one, &two], &[&three]),
        omitted_by(
            listed_copies(vec![
                web_copy(&one, '1', CopyRotation::In, healthy(), 3, 2),
                web_copy(&one, '4', CopyRotation::In, healthy(), 3, 2),
                web_copy(&two, '2', CopyRotation::Out, healthy(), 3, 1),
            ]),
            &three,
        ),
    );

    let reasons: Vec<&str> = check
        .attention
        .iter()
        .map(|attention| attention.reason())
        .collect();
    assert_eq!(reasons, ["machine_down"]);
}

#[test]
fn a_crashing_copy_in_another_namespace_is_no_row() {
    let [one, ..] = machines();
    let elsewhere = edited(
        web_copy(
            &one,
            '1',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            1,
            1,
        ),
        |parts| parts.namespace = Namespace::parse("other").unwrap(),
    );

    assert!(judged_copies(vec![elsewhere]).attention.is_empty());
}

#[test]
fn a_copy_that_exited_cleanly_is_named_exited_not_crashed() {
    let [one, two, _] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 2, 1),
        web_copy(
            &two,
            '2',
            CopyRotation::In,
            ContainerRuntimeObservation::Exited { code: 0 },
            2,
            1,
        ),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 1 of 2 copies. machine-2 exited with code 0."]
    );
}

#[test]
fn status_names_an_in_copy_that_runs_unhealthy() {
    let [one, ..] = machines();
    let check = judged_copies(vec![web_copy(
        &one,
        '1',
        CopyRotation::In,
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Unhealthy,
        },
        1,
        1,
    )]);

    assert_eq!(
        messages(&check),
        ["Serving 0 of 1 copy. machine-1 running, unhealthy."]
    );
}

#[test]
fn status_names_each_copy_on_one_machine() {
    let [one, ..] = machines();
    let check = judged_copies(vec![
        web_copy(
            &one,
            '1',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            2,
            1,
        ),
        web_copy(
            &one,
            '2',
            CopyRotation::In,
            ContainerRuntimeObservation::Exited { code: 1 },
            2,
            1,
        ),
    ]);

    assert_eq!(
        messages(&check),
        ["Serving 0 of 2 copies. machine-1 restarting, machine-1 exited with code 1."]
    );
}

#[test]
fn status_names_every_copy_on_machines_that_share_a_name() {
    let [first, second] = [machine('a', "twin"), machine('b', "twin")];
    let restarting = |machine, hex| {
        web_copy(
            machine,
            hex,
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            2,
            1,
        )
    };
    let check = judged(
        listed(&[&first, &second], &[]),
        listed_copies(vec![restarting(&second, '1'), restarting(&first, '2')]),
    );

    let [attention] = check.attention.as_slice() else {
        panic!("one copies_not_serving row");
    };
    let Some(Subject::NotServing { copies, .. }) = attention.subject() else {
        panic!("one copies_not_serving row");
    };
    assert_eq!(
        attention.message(),
        "Serving 0 of 2 copies. twin restarting, twin restarting."
    );
    let containers: Vec<ContainerId> = copies.iter().map(|copy| copy.container).collect();
    assert_eq!(containers, [container_id('2'), container_id('1')]);
}

#[test]
fn status_points_to_the_logs_when_a_named_copy_is_in() {
    let [one, two, three] = machines();
    let check = judged_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 3, 2),
        web_copy(
            &two,
            '2',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            3,
            2,
        ),
        web_copy(&three, '3', CopyRotation::Out, healthy(), 3, 1),
    ]);

    let hints: Vec<Option<&str>> = check
        .attention
        .iter()
        .map(|attention| attention.command())
        .collect();
    assert_eq!(hints, [Some("ployz logs web")]);
}

#[test]
fn status_names_a_crashing_copy_before_a_machine_that_lacks_a_route() {
    let [one, two, three] = machines();
    let live = listed_copies(vec![
        web_copy(&one, '1', CopyRotation::In, healthy(), 2, 1),
        web_copy(
            &two,
            '2',
            CopyRotation::In,
            ContainerRuntimeObservation::Restarting,
            2,
            1,
        ),
    ]);
    let reads = live
        .services()
        .into_iter()
        .map(|service| {
            let read =
                routes_as_ployzd_answers(&[(&one, &['1']), (&two, &['1']), (&three, &['0'])], &[]);
            (service, Ok(read))
        })
        .collect();
    let check = judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines: listed(&[&one, &two, &three], &[]),
        copies: Copies::Listed {
            live,
            reads,
            routed: BTreeMap::new(),
            handed: BTreeMap::new(),
        },
    });

    let reasons: Vec<&str> = check
        .attention
        .iter()
        .map(|attention| attention.reason())
        .collect();
    assert_eq!(reasons, ["copies_not_serving", "routes_not_acked"]);
}

#[test]
fn status_names_no_machine_when_every_proxy_acks_the_new_copies() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&two, '2')]),
            Ok(routes_as_ployzd_answers(
                &[
                    (&one, &['1', '2']),
                    (&two, &['1', '2']),
                    (&three, &['1', '2']),
                ],
                &[],
            )),
        )],
    );

    assert!(check.attention.is_empty());
    assert!(warned(&check).is_empty());
}

#[test]
fn status_judges_a_copy_without_a_hostname_by_its_own_spec() {
    let [one, two, three] = machines();
    let mut private = routed_on(&two, '2');
    private
        .try_update(|parts| parts.resolved_spec.ports.clear())
        .unwrap();
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), private]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1']), (&three, &['1'])],
                &[],
            )),
        )],
    );

    assert!(check.attention.is_empty());
}

#[test]
fn status_names_a_live_machine_whose_proxy_lacks_a_new_copy() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&two, '2')]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1', '2']), (&two, &['1', '2']), (&three, &['0'])],
                &[],
            )),
        )],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "routes_not_acked",
            "message": "machine-3 has not picked up the new copies. Check its network.",
            "service": "app/web",
            "machines": ["machine-3"],
        }])
    );
    assert_eq!(
        super::super::status::rendered(check.attention),
        "organization  ?\nsigned in as  local\nweb           machine-3 has not picked up the new copies. Check its network.\n"
    );
}

#[test]
fn status_names_a_machine_whose_proxy_routes_a_copy_at_an_address_its_owner_does_not_report() {
    let [one, two, three] = machines();
    let check = checked_routing(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&two, '2')]),
            Ok(routes_as_ployzd_answers(
                &[
                    (&one, &['1', '2']),
                    (&two, &['1', '2']),
                    (&three, &['1', '2']),
                ],
                &[],
            )),
        )],
        BTreeMap::from([
            (
                one.id,
                web_routed_at(&[('1', [10, 210, 0, 1]), ('2', [10, 210, 0, 1])]),
            ),
            (
                three.id,
                web_routed_at(&[('1', [10, 210, 2, 2]), ('2', [10, 210, 0, 1])]),
            ),
        ]),
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "routes_stale_address",
            "message": "machine-3 routes a copy to 10.210.2.2, which its owner does not report. Check its network.",
            "service": "app/web",
            "machine": "machine-3",
            "addresses": ["10.210.2.2"],
        }])
    );
    assert_eq!(
        super::super::status::rendered(check.attention),
        "organization  ?\nsigned in as  local\nweb           machine-3 routes a copy to 10.210.2.2, which its owner does not report. Check its network.\n"
    );
}

fn routing_a_removed_copy(
    listed_machines: Vec<MachineObservation>,
    unanswered: &[&Machine],
    removed_at: [u8; 4],
) -> Check {
    let [one, two, three] = machines();
    judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines: listed_machines,
        copies: Copies::Listed {
            live: listing(unanswered),
            reads: vec![(
                web([routed_on(&one, '1'), routed_on(&three, '3')]),
                Ok(routes_as_ployzd_answers(
                    &[
                        (&one, &['1', '3']),
                        (&two, &['1', '3']),
                        (&three, &['1', '3']),
                    ],
                    &[],
                )),
            )],
            routed: BTreeMap::from([(
                two.id,
                Ok(web_routed_at(&[('1', [10, 210, 0, 1]), ('0', removed_at)])),
            )]),
            handed: BTreeMap::new(),
        },
    })
}

#[test]
fn status_names_a_machine_whose_proxy_routes_a_copy_its_owner_removed() {
    let [one, two, three] = machines();
    let check = routing_a_removed_copy(listed(&[&one, &two, &three], &[]), &[], [10, 210, 12, 5]);

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "routes_stale_address",
            "message": "machine-2 routes a copy to 10.210.12.5, which its owner does not report. Check its network.",
            "service": "app/web",
            "machine": "machine-2",
            "addresses": ["10.210.12.5"],
        }])
    );
}

#[test]
fn status_names_no_machine_for_a_removed_copy_whose_owner_did_not_answer() {
    let [one, two, three] = machines();
    let check = routing_a_removed_copy(
        listed(&[&one, &two, &three], &[]),
        &[&three],
        [10, 210, 12, 5],
    );

    assert_eq!(serde_json::to_value(&check.attention).unwrap(), json!([]));
}

#[test]
fn status_names_no_machine_for_a_removed_copy_when_an_unanswered_machine_shares_its_subnet() {
    let [mut one, two, three] = machines();
    one.subnet = three.subnet;
    let check = routing_a_removed_copy(
        listed(&[&one, &two, &three], &[]),
        &[&three],
        [10, 210, 12, 5],
    );

    assert_eq!(serde_json::to_value(&check.attention).unwrap(), json!([]));
}

#[test]
fn status_names_no_machine_for_a_removed_copy_when_a_down_machine_shares_its_subnet() {
    let [mut one, two, three] = machines();
    one.subnet = three.subnet;
    let check = routing_a_removed_copy(listed(&[&one, &two], &[&three]), &[], [10, 210, 12, 5]);

    assert!(
        check
            .attention
            .iter()
            .all(|attention| attention.reason() == "machine_down"),
        "{}",
        serde_json::to_value(&check.attention).unwrap()
    );
}

#[test]
fn status_names_no_machine_for_a_removed_copy_whose_owner_is_down() {
    let [one, two, three] = machines();
    let check = routing_a_removed_copy(listed(&[&one, &two], &[&three]), &[], [10, 210, 12, 5]);

    assert!(
        check
            .attention
            .iter()
            .all(|attention| attention.reason() == "machine_down"),
        "{}",
        serde_json::to_value(&check.attention).unwrap()
    );
}

#[test]
fn status_names_no_machine_for_a_removed_copy_whose_owner_the_reader_calls_down() {
    let [one, two, three] = machines();
    let check = judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines: listed(&[&one, &two, &three], &[]),
        copies: Copies::Listed {
            live: listing(&[]),
            reads: vec![(
                web([routed_on(&one, '1'), routed_on(&three, '3')]),
                Ok(routes_as_ployzd_answers(
                    &[(&one, &['1', '3']), (&two, &['1', '3'])],
                    &[&three],
                )),
            )],
            routed: BTreeMap::from([(
                two.id,
                Ok(web_routed_at(&[
                    ('1', [10, 210, 0, 1]),
                    ('0', [10, 210, 12, 5]),
                ])),
            )]),
            handed: BTreeMap::new(),
        },
    });

    assert!(
        check
            .attention
            .iter()
            .all(|attention| attention.reason() != "routes_stale_address"),
        "{}",
        serde_json::to_value(&check.attention).unwrap()
    );
}

#[test]
fn status_names_no_machine_whose_listing_failed_for_what_its_proxy_routes() {
    let [one, two, three] = machines();
    let check = routing_a_removed_copy(
        listed(&[&one, &two, &three], &[]),
        &[&two],
        [10, 210, 12, 5],
    );

    assert_eq!(serde_json::to_value(&check.attention).unwrap(), json!([]));
    assert_eq!(
        warned(&check),
        [
            "machine-2 did not answer, so status may miss copies that do not serve and Servers that have not picked up the new copies."
        ]
    );
}

#[test]
fn status_names_no_machine_for_a_removed_copy_at_an_address_no_machine_owns() {
    let [one, two, three] = machines();
    let check = routing_a_removed_copy(listed(&[&one, &two, &three], &[]), &[], [10, 210, 99, 5]);

    assert_eq!(serde_json::to_value(&check.attention).unwrap(), json!([]));
}

#[test]
fn status_warns_that_it_skips_a_machine_whose_proxy_config_is_unconfirmed() {
    let [one, two, three] = machines();
    let check = checked_routing(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&three, '3')]),
            Ok(routes_as_ployzd_answers(
                &[
                    (&one, &['1', '3']),
                    (&two, &['1', '3']),
                    (&three, &['1', '3']),
                ],
                &[],
            )),
        )],
        BTreeMap::from([
            (one.id, web_routed_at(&[('1', [10, 210, 0, 1])])),
            (two.id, RoutedAddresses { routes: None }),
        ]),
    );

    assert_eq!(serde_json::to_value(&check.attention).unwrap(), json!([]));
    assert_eq!(
        warned(&check),
        [
            "machine-2 has not confirmed what its proxy serves, so status is not checking it for stale addresses."
        ]
    );
}

#[test]
fn status_warns_that_it_skips_a_machine_whose_routed_addresses_it_could_not_read() {
    let [one, two, three] = machines();
    let mut unsupported = unavailable("unknown method");
    unsupported.code = RpcErrorCode::Unsupported;
    let check = judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines: listed(&[&one, &two, &three], &[]),
        copies: Copies::Listed {
            live: listing(&[]),
            reads: vec![(
                web([routed_on(&one, '1'), routed_on(&three, '3')]),
                Ok(routes_as_ployzd_answers(
                    &[
                        (&one, &['1', '3']),
                        (&two, &['1', '3']),
                        (&three, &['1', '3']),
                    ],
                    &[],
                )),
            )],
            routed: BTreeMap::from([
                (one.id, Ok(web_routed_at(&[('1', [10, 210, 0, 1])]))),
                (two.id, Err(unavailable("deadline exceeded"))),
                (three.id, Err(unsupported)),
            ]),
            handed: BTreeMap::new(),
        },
    });

    assert_eq!(serde_json::to_value(&check.attention).unwrap(), json!([]));
    assert_eq!(
        warned(&check),
        [
            "machine-2 has not confirmed what its proxy serves, so status is not checking it for stale addresses."
        ],
        "an older Server that lacks the check stays silent"
    );
}

fn checked_with_an_old_copy(rotation: CopyRotation) -> Check {
    let [one, two, three] = machines();
    checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), rotated_on(&two, '0', rotation)]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1']), (&three, &['1', '0'])],
                &[],
            )),
        )],
    )
}

#[test]
fn status_names_a_live_machine_whose_proxy_still_routes_an_out_copy() {
    let check = checked_with_an_old_copy(CopyRotation::Out);

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "routes_not_acked",
            "message": "machine-3 has not picked up the new copies. Check its network.",
            "service": "app/web",
            "machines": ["machine-3"],
        }])
    );
    assert!(warned(&check).is_empty());
}

#[test]
fn status_names_a_proxy_that_still_routes_the_old_copy_after_a_hostname_removal() {
    let [one, two, three] = machines();
    let mut private = routed_on(&two, '2');
    private
        .try_update(|parts| parts.resolved_spec.ports.clear())
        .unwrap();
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([rotated_on(&one, '1', CopyRotation::Out), private]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &[]), (&two, &[]), (&three, &['1'])],
                &[],
            )),
        )],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "routes_not_acked",
            "message": "machine-3 still routes the old copies. Check its network.",
            "service": "app/web",
            "machines": ["machine-3"],
        }])
    );
}

#[test]
fn status_judges_no_private_old_copy_as_routed() {
    let [one, two, three] = machines();
    let mut private_out = rotated_on(&two, '2', CopyRotation::Out);
    private_out
        .try_update(|parts| parts.resolved_spec.ports.clear())
        .unwrap();
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), private_out]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1']), (&three, &['1', '2'])],
                &[],
            )),
        )],
    );

    assert!(check.attention.is_empty());
}

#[test]
fn status_names_a_live_machine_whose_proxy_still_routes_a_held_copy() {
    let check = checked_with_an_old_copy(held());

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "routes_not_acked",
            "message": "machine-3 has not picked up the new copies. Check its network.",
            "service": "app/web",
            "machines": ["machine-3"],
        }])
    );
    assert!(warned(&check).is_empty());
}

#[test]
fn status_names_once_each_machine_that_lacks_a_new_copy_or_routes_an_old_one() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([
                routed_on(&one, '1'),
                rotated_on(&two, '0', CopyRotation::Out),
            ]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['0']), (&three, &['1', '0'])],
                &[],
            )),
        )],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "routes_not_acked",
            "message": "machine-2, machine-3 have not picked up the new copies. Check their network.",
            "service": "app/web",
            "machines": ["machine-2", "machine-3"],
        }])
    );
}

#[test]
fn status_names_no_machine_for_routing_an_out_copy_on_a_down_machine() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &three], &[&two]),
        vec![(
            web([
                routed_on(&one, '1'),
                rotated_on(&two, '0', CopyRotation::Out),
            ]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&three, &['1', '0'])],
                &[],
            )),
        )],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "machine_down",
            "message": "Down. Its copies serve again once it's back.",
            "machine": "machine-2",
        }])
    );
    assert!(warned(&check).is_empty());
}

#[test]
fn a_proxy_keeping_an_out_copy_while_every_in_copy_is_down_is_not_named() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &three], &[&two]),
        vec![(
            web([
                routed_on(&two, '1'),
                rotated_on(&one, '0', CopyRotation::Out),
            ]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['0']), (&three, &['0'])],
                &[],
            )),
        )],
    );

    assert_eq!(check.attention.len(), 1, "only machine-2's Down row");
    assert!(warned(&check).is_empty());
}

#[test]
fn status_names_no_machine_when_every_proxy_routes_only_the_new_copy() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([
                routed_on(&one, '1'),
                rotated_on(&two, '0', CopyRotation::Out),
            ]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1']), (&three, &['1'])],
                &[],
            )),
        )],
    );

    assert!(check.attention.is_empty());
    assert!(warned(&check).is_empty());
}

#[test]
fn status_shows_a_machine_down_on_the_entry_and_the_reader_as_down_only() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &two], &[&three]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&three, '3')]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1'])],
                &[&three],
            )),
        )],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "machine_down",
            "message": "Down. Its copies serve again once it's back.",
            "machine": "machine-3",
        }])
    );
    assert!(warned(&check).is_empty());
    assert_eq!(
        super::super::status::rendered(check.attention),
        "organization  ?\nsigned in as  local\nmachine-3     Down. Its copies serve again once it's back.\n"
    );
}

#[test]
fn status_shows_a_machine_down_only_on_the_entry_as_down_and_never_as_not_picking_up() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &two], &[&three]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&three, '3')]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1']), (&three, &[])],
                &[],
            )),
        )],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "machine_down",
            "message": "Down. Its copies serve again once it's back.",
            "machine": "machine-3",
        }])
    );
    assert!(warned(&check).is_empty());
}

#[test]
fn a_server_the_entry_has_not_learned_reads_unknown_not_down() {
    let [one, two, mut three] = machines();
    three.runtime.daemon_version = "0.4.0".to_owned();
    let states = BTreeMap::from([(two.management_address(), MembershipEvidence::Up)]);
    let observed = ployz_core::synthesize_membership(
        vec![one.clone(), two.clone(), three.clone()],
        &one.id,
        &states,
    );
    let check = checked(
        observed,
        vec![(
            web([routed_on(&one, '1'), routed_on(&three, '3')]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1'])],
                &[],
            )),
        )],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "machine_unknown",
            "message": "Unknown to the Server status asked. It may still be joining.",
            "machine": "machine-3",
        }])
    );
    assert!(warned(&check).is_empty());
    assert!(check.partial(), "status didn't check its copies");
}

#[test]
fn status_warns_it_skips_a_machine_only_the_reader_calls_down() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&three, '3')]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1'])],
                &[&three],
            )),
        )],
    );

    assert!(check.attention.is_empty(), "no routes_not_acked row");
    assert_eq!(
        warned(&check),
        [
            "The Server status asked sees machine-3 Down, so status is not checking what it routes or who routes its copies of web."
        ]
    );
}

#[test]
fn status_names_no_stale_address_for_a_machine_only_the_reader_calls_down() {
    let [one, two, three] = machines();
    let check = checked_routing(
        listed(&[&one, &two, &three], &[]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&three, '3')]),
            Ok(routes_as_ployzd_answers(
                &[(&one, &['1']), (&two, &['1'])],
                &[&three],
            )),
        )],
        BTreeMap::from([
            (
                two.id,
                web_routed_at(&[('1', [10, 210, 0, 1]), ('3', [10, 210, 2, 2])]),
            ),
            (
                three.id,
                web_routed_at(&[('1', [10, 210, 2, 2]), ('3', [10, 210, 0, 1])]),
            ),
        ]),
    );

    assert!(
        check.attention.is_empty(),
        "no routes_stale_address row for what machine-3 routes or for its copies"
    );
    assert_eq!(
        warned(&check),
        [
            "The Server status asked sees machine-3 Down, so status is not checking what it routes or who routes its copies of web."
        ]
    );
}

#[test]
fn a_service_whose_copies_are_all_on_down_machines_warns_nothing() {
    let [one, two, three] = machines();
    let mut read = routes_as_ployzd_answers(&[(&one, &[])], &[&two, &three]);
    read.complete = false;
    let check = checked(
        listed(&[&one, &two], &[&three]),
        vec![(
            web([routed_on(&three, '3'), routed_on(&three, '4')]),
            Ok(read),
        )],
    );

    assert_eq!(check.attention.len(), 1, "only machine-3's Down row");
    assert!(warned(&check).is_empty());
}

#[test]
fn status_says_the_check_is_partial_when_a_live_machine_did_not_list_its_copies() {
    let [one, two, three] = machines();
    let check = judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines: listed(&[&one, &two], &[&three]),
        copies: Copies::Listed {
            live: listing(&[&two, &three]),
            reads: Vec::new(),
            routed: BTreeMap::new(),
            handed: BTreeMap::new(),
        },
    });

    assert_eq!(check.attention.len(), 1, "only machine-3's Down row");
    assert_eq!(
        warned(&check),
        [
            "machine-2 did not answer, so status may miss copies that do not serve and Servers that have not picked up the new copies."
        ]
    );
}

#[test]
fn a_failed_routes_read_warns_for_its_service_and_keeps_the_down_row() {
    let [one, two, three] = machines();
    let check = checked(
        listed(&[&one, &two], &[&three]),
        vec![(
            web([routed_on(&one, '1'), routed_on(&two, '2')]),
            Err(unavailable("store not ready")),
        )],
    );

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "machine_down",
            "message": "Down. Its copies serve again once it's back.",
            "machine": "machine-3",
        }])
    );
    assert_eq!(
        warned(&check),
        ["Could not check which Servers picked up the new copies of web: store not ready"]
    );
}

#[test]
fn a_read_that_lacks_the_full_machine_list_is_never_an_all_clear() {
    let [one, two, three] = machines();
    let mut read = routes_as_ployzd_answers(&[(&one, &['1', '2']), (&two, &['1', '2'])], &[]);
    read.complete = false;
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(web([routed_on(&one, '1'), routed_on(&two, '2')]), Ok(read))],
    );

    assert!(check.attention.is_empty());
    assert_eq!(
        warned(&check),
        ["Could not check whether every Server picked up the new copies of web."]
    );
}

#[test]
fn a_machine_whose_routes_row_has_not_arrived_is_unreported_not_stale() {
    let [one, two, three] = machines();
    let mut read = routes_as_ployzd_answers(&[(&one, &['1', '2']), (&two, &['1', '2'])], &[]);
    read.routes.insert(three.id, None);
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![(web([routed_on(&one, '1'), routed_on(&two, '2')]), Ok(read))],
    );

    assert!(check.attention.is_empty(), "no routes_not_acked row");
    assert_eq!(
        warned(&check),
        ["machine-3 has not reported which copies it routes."]
    );
}

#[test]
fn a_read_that_lacks_the_full_machine_list_warns_once_for_every_service() {
    let [one, two, three] = machines();
    let mut read = routes_as_ployzd_answers(&[(&one, &['1', '2']), (&two, &['1', '2'])], &[]);
    read.complete = false;
    let copies = || [routed_on(&one, '1'), routed_on(&two, '2')];
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![
            (service("web", 'a', copies()), Ok(read.clone())),
            (service("api", 'b', copies()), Ok(read.clone())),
            (service("worker", 'c', copies()), Ok(read)),
        ],
    );

    assert_eq!(
        warned(&check),
        ["Could not check whether every Server picked up the new copies of web, api, worker."]
    );
}

#[test]
fn the_same_read_error_for_several_services_warns_once() {
    let [one, two, three] = machines();
    let copies = || [routed_on(&one, '1'), routed_on(&two, '2')];
    let check = checked(
        listed(&[&one, &two, &three], &[]),
        vec![
            (
                service("web", 'a', copies()),
                Err(unavailable("store not ready")),
            ),
            (
                service("api", 'b', copies()),
                Err(unavailable("store not ready")),
            ),
        ],
    );

    assert_eq!(
        warned(&check),
        ["Could not check which Servers picked up the new copies of web, api: store not ready"]
    );
}

fn deployment(number: u64, status: &str) -> DeploymentSummary {
    serde_json::from_value(json!({
        "id": "00000000-0000-4000-8000-000000000101",
        "environment_id": "00000000-0000-4000-8000-000000000002",
        "number": number, "status": status, "saved": 1, "services": [],
        "runner": null, "upload": null, "remove": false, "admitted_by": null,
        "admitted_at": 0, "started_at": null, "ended_at": null, "message": null,
        "push": null, "ci": null, "in_flight": true, "outcome": null,
    }))
    .unwrap()
}

#[test]
fn a_queued_deployment_does_not_turn_the_check_off() {
    assert_eq!(rolling_out(&[deployment(12, "queued")]), None);
}

#[test]
fn while_a_deployment_rolls_out_status_says_it_skips_the_check() {
    let [one, two, three] = machines();
    let deploying = [deployment(13, "queued"), deployment(12, "running")];
    let check = judged_in_app(Observed {
        down_with_full_disk: BTreeSet::new(),
        machines: listed(&[&one, &two], &[&three]),
        copies: Copies::RollingOut(rolling_out(&deploying).unwrap()),
    });

    assert_eq!(
        serde_json::to_value(&check.attention).unwrap(),
        json!([{
            "reason": "machine_down",
            "message": "Down. Its copies serve again once it's back.",
            "machine": "machine-3",
        }])
    );
    assert_eq!(
        warned(&check),
        [
            "Not checking which copies serve or which Servers picked up the new copies while deployment #12 is in progress."
        ]
    );
}

/// The check's warnings, and whether it was partial.
fn status_warnings(config: &std::path::Path, flags: &[&str]) -> (Vec<String>, bool) {
    let mut args = vec![
        "ployz",
        "status",
        "--ployz-config",
        config.to_str().unwrap(),
    ];
    args.extend(flags);
    let root = crate::cli::command().try_get_matches_from(args).unwrap();
    let namespace = qualified("app", "web").namespace;
    let check = attention(
        &root,
        &namespace,
        &BTreeMap::new(),
        None,
        BTreeMap::new(),
        &[],
    );
    assert!(check.attention.is_empty());
    let (_, json) = crate::ui::captured(|| crate::ui::Answer::granted().show(&json!({})));
    let warnings = json
        .and_then(|json| json.get("warnings").cloned())
        .map(|warnings| serde_json::from_value(warnings).unwrap())
        .unwrap_or_default();
    (warnings, check.partial)
}

#[test]
fn status_warns_when_the_context_it_was_given_does_not_exist() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    std::fs::write(&config, "contexts:\n  prod:\n    connections: []\n").unwrap();

    let (warnings, partial) = status_warnings(&config, &["--context", "typo"]);
    assert!(partial, "a check that couldn't run exits 3");

    let [warning] = warnings.as_slice() else {
        panic!("one warning: {warnings:?}");
    };
    assert!(
        warning.starts_with(&format!("{UNCHECKED}: context typo not found")),
        "{warning}"
    );
}

#[test]
fn status_checks_nothing_and_says_nothing_with_no_server_set_up() {
    if ployz_core::MachineLayout::production().socket().exists()
        || std::env::var_os(crate::env::KEY).is_some()
    {
        return;
    }
    let dir = tempfile::tempdir().unwrap();

    assert_eq!(
        status_warnings(&dir.path().join("config.yaml"), &[]),
        (Vec::new(), false)
    );
}

#[test]
fn a_check_that_could_not_see_every_server_is_partial() {
    let [one, two, three] = machines();
    let copies = || {
        listed_copies(vec![
            web_copy(&one, '1', CopyRotation::In, healthy(), 2, 1),
            web_copy(&two, '2', CopyRotation::In, healthy(), 2, 1),
        ])
    };
    assert!(
        !judged(listed(&[&one, &two, &three], &[]), copies()).partial(),
        "every Server answered"
    );
    assert!(
        judged(
            listed(&[&one, &two], &[&three]),
            omitted_by(copies(), &three)
        )
        .partial(),
        "a Down Server's copies went unchecked"
    );
    assert!(
        judged(
            listed(&[&one, &two, &three], &[]),
            omitted_by(copies(), &three)
        )
        .partial(),
        "a Server that didn't answer"
    );
    assert!(
        !judged_in_app(Observed {
            down_with_full_disk: BTreeSet::new(),
            machines: listed(&[&one, &two, &three], &[]),
            copies: Copies::RollingOut(rolling_out(&[deployment(12, "running")]).unwrap()),
        })
        .partial(),
        "status skips the copy check on purpose while a deploy runs"
    );
}

fn one_of_each_attention() -> Vec<Attention> {
    let [one, ..] = machines();
    let copy = || NotServingCopy {
        machine: "machine-1".to_owned(),
        container: container_id('1'),
        rotation: CopyRotation::In,
        runtime: ContainerRuntimeObservation::Exited { code: 143 },
        run: Some(ContainerRun {
            restart_count: 2,
            started_at_unix_nanos: 5,
        }),
    };
    vec![
        Attention::new(
            Some(Subject::Unanswered {
                servers: vec!["machine-1".to_owned(), "machine-2".to_owned()],
            }),
            "no_server_answers",
            "None answered.",
        ),
        Attention::new(None, "not_found", "No such Project.").next("ployz link --project PROJECT"),
        Attention::new(None, "deployment_failed", "Deployment 4 did not complete")
            .deployment(ployz_store::DeploymentId::parse("a".repeat(32)).unwrap())
            .next("ployz deploy status"),
        Attention::new(
            Some(Subject::NotServing {
                service: qualified("app", "web"),
                serving: 0,
                wanted: 1,
                copies: vec![copy()],
            }),
            "copies_not_serving",
            "Serving 0 of 1 copy.",
        )
        .next("ployz logs web"),
        Attention::new(
            Some(Subject::LeftPending {
                service: qualified("app", "web"),
                copies: vec![copy()],
            }),
            "copies_left_pending",
            "1 copy takes no traffic.",
        )
        .next("ployz deploy web"),
        Attention::new(
            Some(Subject::StoppedForDeploy {
                service: qualified("app", "web"),
                copies: vec![copy()],
            }),
            "stopped_for_deploy",
            "A deploy is replacing it on machine-1, or stopped partway there.",
        )
        .next("ployz service start web"),
        away_attention(&listed(&[], &[&one]).into_iter().next().unwrap(), false),
        Attention::new(
            Some(Subject::DiskFull {
                machine: one.name.clone(),
            }),
            "disk_full",
            "Its disk is nearly full.",
        ),
        {
            let mut stuck = listed(&[], &[&one]).into_iter().next().unwrap();
            stuck.machine.runtime.health = Some(ployz_core::MachineHealth {
                storage: Some(ployz_core::SubsystemHealth::StuckInKernel {
                    since_unix_seconds: 0,
                    command: "zpool list".to_owned(),
                }),
            });
            storage_attention(&[stuck], chrono::DateTime::from_timestamp(300, 0).unwrap()).remove(0)
        },
        no_copies(qualified("app", "web"), "deploy web".to_owned()),
        not_picked_up(
            qualified("app", "web"),
            vec!["machine-1".to_owned(), "machine-2".to_owned()],
        ),
        stale_address(
            qualified("app", "web"),
            "machine-1".to_owned(),
            BTreeSet::from([ContainerAddress(Ipv4Addr::new(10, 210, 0, 1))]),
        ),
    ]
}

#[test]
fn every_attention_and_subject_serializes_to_these_bytes() {
    let attention = one_of_each_attention();
    let bytes = attention
        .iter()
        .map(|attention| serde_json::to_string(attention).unwrap())
        .collect::<Vec<_>>();
    let copy = r#"{"machine":"machine-1","container":"%s","rotation":"in","runtime":{"state":"exited","code":143},"run":{"restart_count":2,"started_at_unix_nanos":5}}"#.replace("%s", &"1".repeat(64));
    assert_eq!(
        bytes,
        [
            r#"{"reason":"no_server_answers","message":"None answered.","servers":["machine-1","machine-2"]}"#.to_owned(),
            r#"{"reason":"not_found","message":"No such Project.","next":"ployz link --project PROJECT"}"#.to_owned(),
            r#"{"reason":"deployment_failed","message":"Deployment 4 did not complete","deployment":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","next":"ployz deploy status"}"#.to_owned(),
            format!(r#"{{"reason":"copies_not_serving","message":"Serving 0 of 1 copy.","next":"ployz logs web","service":"app/web","serving":0,"wanted":1,"copies":[{copy}]}}"#),
            format!(r#"{{"reason":"copies_left_pending","message":"1 copy takes no traffic.","next":"ployz deploy web","service":"app/web","copies":[{copy}]}}"#),
            format!(r#"{{"reason":"stopped_for_deploy","message":"A deploy is replacing it on machine-1, or stopped partway there.","next":"ployz service start web","service":"app/web","copies":[{copy}]}}"#),
            r#"{"reason":"machine_down","message":"Down. Its copies serve again once it's back.","machine":"machine-1"}"#.to_owned(),
            r#"{"reason":"disk_full","message":"Its disk is nearly full.","machine":"machine-1"}"#.to_owned(),
            r#"{"reason":"storage_not_answering","message":"Storage stopped answering 5m ago (`zpool list`). Run `zpool status` on it: `zpool clear` on a suspended Pool, or a reboot, frees it.","machine":"machine-1"}"#.to_owned(),
            r#"{"reason":"no_copies","message":"No copies running. For a global Service, no Server matches its placement.","next":"deploy web","service":"app/web"}"#.to_owned(),
            r#"{"reason":"routes_not_acked","message":"machine-1, machine-2 have not picked up the new copies. Check their network.","service":"app/web","machines":["machine-1","machine-2"]}"#.to_owned(),
            r#"{"reason":"routes_stale_address","message":"machine-1 routes a copy to 10.210.0.1, which its owner does not report. Check its network.","service":"app/web","machine":"machine-1","addresses":["10.210.0.1"]}"#.to_owned(),
        ]
    );
}

#[test]
fn every_attention_renders_under_the_label_its_subject_gives() {
    assert_eq!(
        super::super::status::rendered(one_of_each_attention()),
        "organization     ?\n\
         signed in as     local\n\
         needs attention  None answered.\n\
         needs attention  No such Project.\n\
         needs attention  Deployment 4 did not complete\n\
         web              Serving 0 of 1 copy.\n\
         web              1 copy takes no traffic.\n\
         web              A deploy is replacing it on machine-1, or stopped partway there.\n\
         machine-1        Down. Its copies serve again once it's back.\n\
         machine-1        Its disk is nearly full.\n\
         machine-1        Storage stopped answering 5m ago (`zpool list`). Run `zpool status` on it: `zpool clear` on a suspended Pool, or a reboot, frees it.\n\
         web              No copies running. For a global Service, no Server matches its placement.\n\
         web              machine-1, machine-2 have not picked up the new copies. Check their network.\n\
         web              machine-1 routes a copy to 10.210.0.1, which its owner does not report. Check its network.\n"
    );
}

fn on_a_managed_volume(mut copy: ContainerObservation) -> ContainerObservation {
    let mut source = ployz_core::RawVolumeSource::Provisioned {
        name: ployz_core::DockerVolumeName::parse("data").unwrap(),
        maximum_bytes: ployz_core::ProvisionedVolumeMaximumBytes::new(
            std::num::NonZeroU64::new(ployz_core::STORAGE_GIB).unwrap(),
        ),
        labels: Default::default(),
        birth: None,
    }
    .admit()
    .unwrap();
    source.scope_to_namespace(&qualified("app", "web").namespace);
    let reference = ployz_core::ServiceVolumeReference::parse("data").unwrap();
    let graph = ployz_core::ServiceVolumeGraph::parse(
        vec![ployz_core::ServiceVolume {
            reference: reference.clone(),
            source,
        }],
        vec![ployz_core::ServiceMount {
            volume: reference,
            target: ployz_core::ContainerPath::parse("/data").unwrap(),
            read_only: false,
            no_copy: false,
            subpath: None,
        }],
    )
    .unwrap();
    copy.try_update(|parts| {
        parts
            .resolved_spec
            .set_volume_graph(graph.try_into().unwrap())
            .unwrap();
    })
    .unwrap();
    copy
}

#[test]
fn a_copy_that_cannot_start_because_its_storage_pool_is_missing_says_so() {
    let [one, mut two, three] = machines();
    two.runtime.storage = Some(ployz_core::StorageReading {
        storage: None,
        observed_at_unix_seconds: 0,
    });
    let observed = listed(&[&one, &two, &three], &[]);
    let exited = ContainerRuntimeObservation::Exited { code: 255 };
    let copy = on_a_managed_volume(web_copy(&two, '1', CopyRotation::In, exited, 1, 1));

    let check = judged(observed, listed_copies(vec![copy]));

    assert_eq!(
        messages(&check),
        [
            "Serving 0 of 1 copy. The storage pool on machine-2 is missing; it starts again once the disk is back."
        ]
    );
    assert!(
        check
            .attention
            .iter()
            .all(|attention| attention.command().is_none())
    );
}

#[test]
fn start_anyway_names_the_mounted_volume_the_last_move_made() {
    let namespace = Namespace::parse("app").unwrap();
    let listing = |name: &str, mounts: &[&str], from: Option<&str>| ployz_store::VolumeListing {
        volume: ployz_store::VolumeSummary {
            id: ployz_store::VolumeId::parse(uuid::Uuid::new_v4().to_string()).unwrap(),
            name: VolumeName::parse(name).unwrap(),
            storage: ployz_core::config::VolumeKind::provisioned_default(),
            shared_writes: false,
        },
        mounts: mounts
            .iter()
            .map(|service| ployz_store::Mount {
                service: ServiceName::parse(*service).unwrap(),
                path: "/data".to_owned(),
            })
            .collect(),
        deployed: true,
        storage_locked: true,
        born: false,
        origin: None,
        recorded_storage: None,
        change: None,
        restore: from.map(|from| ployz_store::RestoreListing {
            from: Some(VolumeName::parse(from).unwrap()),
            at: 1,
            moved: true,
            took_over_mounts: false,
            state: ployz_store::RestoreState::Ready,
            source: None,
            source_birth: None,
            into: None,
            birth: None,
            backup: None,
            trash: None,
        }),
    };
    let listings = [
        listing("data", &[], None),
        listing("data-2", &[], Some("data")),
        listing("data-3", &["web"], Some("data-2")),
    ];
    let docker = |name: &str| {
        let listed = listings
            .iter()
            .find(|l| l.volume.name.as_str() == name)
            .unwrap();
        ployz_store::docker_volume(&namespace, listed.volume.id.as_str()).unwrap()
    };

    assert_eq!(
        start_anyway_volumes(&namespace, &listings),
        BTreeMap::from([(docker("data-2"), VolumeName::parse("data-3").unwrap())]),
    );
}
