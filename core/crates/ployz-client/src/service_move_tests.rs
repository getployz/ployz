use std::collections::BTreeMap;

use ployz_core::{
    BridgeEndpointCapacity, ContainerId, ContainerObservationParts, ContainerRuntimeObservation,
    Gen, HealthObservation, MachineId, MachineObservation, Namespace, ResolvedServiceSpec,
    WireGuardPublicKey,
};
use serde_json::json;

use super::*;

fn server(hex: char) -> MachineObservation {
    MachineObservation::new(
        Machine {
            labels: BTreeMap::from([("region".parse().unwrap(), "eu".parse().unwrap())]),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: false,
            id: id(hex),
            name: MachineName::parse(format!("s{hex}")).unwrap(),
            subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
                .parse()
                .unwrap(),
            public_key: WireGuardPublicKey([hex as u8; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        },
        MembershipObservation::Up,
    )
}

fn id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

fn labelled(mut observed: MachineObservation, key: &str, value: &str) -> MachineObservation {
    observed
        .machine
        .labels
        .insert(key.parse().unwrap(), value.parse().unwrap());
    observed
}

fn web(mode: serde_json::Value) -> ResolvedServiceSpec {
    serde_json::from_value(json!({
        "service_id": "a".repeat(32),
        "name": "web",
        "mode": mode,
        "container": { "image": format!("web@sha256:{}", "7".repeat(64)), "pull_policy": "missing" },
    }))
    .unwrap()
}

fn replicated(replicas: u32) -> ResolvedServiceSpec {
    web(json!({ "mode": "replicated", "replicas": replicas }))
}

fn copy(hex: char, on: char, r#gen: u64, spec: &ResolvedServiceSpec) -> ContainerObservation {
    made(hex, on, (r#gen, 0), spec)
}

fn made(
    hex: char,
    on: char,
    (r#gen, created_at_unix_nanos): (u64, i64),
    spec: &ResolvedServiceSpec,
) -> ContainerObservation {
    ContainerObservation::try_from(ContainerObservationParts {
        rotation: Some(CopyRotation::In),
        r#gen: Some(Gen::new(r#gen)),
        container_id: ContainerId::parse(hex.to_string().repeat(64)).unwrap(),
        display_name: format!("web-{hex}"),
        created_at_unix_nanos,
        machine_id: id(on),
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec: spec.clone(),
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

fn rotated(copy: ContainerObservation, rotation: CopyRotation) -> ContainerObservation {
    ContainerObservation::try_from(ContainerObservationParts {
        rotation: Some(rotation),
        ..ContainerObservationParts::from(copy)
    })
    .unwrap()
}

fn made_by_move_of(copy: ContainerObservation, old: &ContainerObservation) -> ContainerObservation {
    let parts = ContainerObservationParts::from(copy);
    let mut labels = parts.labels.clone();
    labels.insert(
        ployz_core::labels::CREATION_KEY.into(),
        format!("move:{}:0f3a", old.container_id),
    );
    ContainerObservation::try_from(ContainerObservationParts { labels, ..parts }).unwrap()
}

fn cluster(copies: Vec<ContainerObservation>) -> DeploySnapshot {
    DeploySnapshot {
        machines: vec![server('1'), server('2'), server('3')],
        containers: copies,
        ..DeploySnapshot::default()
    }
}

fn on(snapshot: &mut DeploySnapshot, hex: char) -> &mut MachineObservation {
    snapshot
        .machines
        .iter_mut()
        .find(|observed| observed.machine.id == id(hex))
        .expect("the cluster has this server")
}

fn target(name: &str) -> MachineTarget {
    MachineTarget::parse(name).unwrap()
}

fn moving(snapshot: &DeploySnapshot, to: &str, from: Option<&str>) -> Result<Planned, MoveRefusal> {
    let planned = plan(
        snapshot,
        &ServiceSelector::parse("web").unwrap(),
        &target(to),
        from.map(target).as_ref(),
    )?;
    planned.fits(snapshot)?;
    Ok(planned)
}

fn refusal(snapshot: &DeploySnapshot, to: &str, from: Option<&str>) -> String {
    moving(snapshot, to, from).unwrap_err().to_string()
}

#[test]
fn a_move_takes_the_newest_copy_on_its_only_server() {
    let spec = replicated(2);
    let snapshot = cluster(vec![copy('a', '1', 3, &spec), copy('b', '1', 5, &spec)]);

    let planned = moving(&snapshot, "s2", None).unwrap();

    assert_eq!(planned.copy.machine_id, id('1'));
    assert_eq!(planned.copy.copy_gen(), Gen::new(5));
    assert_eq!(planned.to.id, id('2'));
    assert!(planned.avoids.is_none());
}

#[test]
fn copies_of_one_deploy_move_the_one_made_last_whatever_the_listing_order() {
    let spec = replicated(2);
    let older = made('a', '1', (4, 10), &spec);
    let newer = made('b', '1', (4, 20), &spec);
    for listed in [
        vec![older.clone(), newer.clone()],
        vec![newer.clone(), older],
    ] {
        let planned = moving(&cluster(listed), "s2", None).unwrap();

        assert_eq!(planned.copy.container_id, newer.container_id);
    }
}

#[test]
fn copies_on_several_servers_need_from() {
    let spec = replicated(2);
    let snapshot = cluster(vec![copy('a', '1', 1, &spec), copy('b', '2', 1, &spec)]);

    assert_eq!(
        refusal(&snapshot, "s3", None),
        "app/web runs on s1, s2; add --from s1 or --from s2"
    );
    assert_eq!(
        moving(&snapshot, "s3", Some("s2")).unwrap().copy.machine_id,
        id('2')
    );
    assert_eq!(
        refusal(&snapshot, "s1", Some("s3")),
        "app/web has no copy on s3; it runs on s1, s2"
    );
    assert_eq!(
        refusal(&snapshot, "s2", Some("s2")),
        "app/web already runs on s2; name another server with --to"
    );
}

#[test]
fn two_servers_under_one_name_are_two_holders() {
    let spec = replicated(2);
    let mut snapshot = cluster(vec![copy('a', '1', 1, &spec), copy('b', '2', 1, &spec)]);
    on(&mut snapshot, '2').machine.name = MachineName::parse("s1").unwrap();

    let (one, two) = (id('1').to_string(), id('2').to_string());
    assert_eq!(
        refusal(&snapshot, "s3", None),
        format!("app/web runs on {one}, {two}; add --from {one} or --from {two}")
    );
    assert_eq!(
        moving(&snapshot, "s3", Some(&two)).unwrap().copy.machine_id,
        id('2')
    );
}

#[test]
fn a_holder_sharing_its_name_with_any_server_is_named_by_id() {
    let spec = replicated(1);
    let mut snapshot = cluster(vec![copy('a', '1', 1, &spec)]);
    on(&mut snapshot, '3').machine.name = MachineName::parse("s1").unwrap();

    let one = id('1').to_string();
    let MoveRefusal::NoCopy { servers, .. } = plan(
        &snapshot,
        &ServiceSelector::parse("web").unwrap(),
        &target("s2"),
        Some(&target(&id('3').to_string())),
    )
    .unwrap_err() else {
        panic!("the server renamed s1 holds no copy");
    };
    assert_eq!(servers, [MachineTarget::parse(one).unwrap()]);
}

#[test]
fn a_server_that_takes_no_new_copies_refuses_the_move() {
    let spec = replicated(1);
    let mut snapshot = cluster(vec![copy('a', '1', 1, &spec)]);
    on(&mut snapshot, '2').machine.accepts_services = false;
    on(&mut snapshot, '3').membership = MembershipObservation::Down;

    assert_eq!(
        refusal(&snapshot, "s2", None),
        "s2 doesn't take services: its services role is off, or a drain turned it off"
    );
    assert_eq!(
        refusal(&snapshot, "s3", None),
        "s3 doesn't take services: it is down"
    );

    on(&mut snapshot, '3').membership = MembershipObservation::Suspect;
    assert_eq!(moving(&snapshot, "s3", None).unwrap().to.id, id('3'));
    on(&mut snapshot, '3').membership = MembershipObservation::Unknown;
    assert_eq!(
        refusal(&snapshot, "s3", None),
        "s3 doesn't take services: it isn't reachable right now"
    );
}

#[test]
fn a_server_outside_every_row_refuses_the_move() {
    let mut spec = replicated(1);
    spec.rows = vec![
        serde_json::from_value(json!({ "region": "eu", "labels": { "disk": "nvme" }, "count": 1 }))
            .unwrap(),
    ];
    let mut snapshot = cluster(vec![copy('a', '1', 1, &spec)]);
    *on(&mut snapshot, '1') = labelled(server('1'), "disk", "nvme");
    *on(&mut snapshot, '3') = labelled(server('3'), "disk", "nvme");

    assert_eq!(
        refusal(&snapshot, "s2", None),
        "s2 is in none of app/web's replicas rows (eu · disk=nvme); pick a server one of them admits"
    );
    assert_eq!(moving(&snapshot, "s3", None).unwrap().to.id, id('3'));
}

#[test]
fn what_a_move_would_lose_refuses_it() {
    let volume: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": "a".repeat(32),
        "name": "web",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "web:1", "pull_policy": "missing" },
        "volumes": [{ "reference": "data", "source": {
            "kind": "provisioned",
            "name": "app_data",
            "maximum_bytes": 1_073_741_824,
            "scope": { "namespace": "app", "logical_name": "data" }
        } }],
        "mounts": [{ "volume": "data", "target": "/data" }],
    }))
    .unwrap();
    assert_eq!(
        refusal(&cluster(vec![copy('a', '1', 1, &volume)]), "s2", None),
        "app/web mounts a volume, so its copy stays with it; mirror the volume onto that server with ployz volume mirror, then move the service there and deploy"
    );

    let mut shared = cluster(vec![copy('a', '1', 1, &volume)]);
    for (named, to) in [("s9", Some("s2")), ("s2", None)] {
        on(&mut shared, '3').machine.name = MachineName::parse(named).unwrap();
        let Err(MoveRefusal::Volume { to: hinted, .. }) = plan(
            &shared,
            &ServiceSelector::parse("web").unwrap(),
            &target(&id('2').to_string()),
            None,
        ) else {
            panic!("a volume holds the copy");
        };
        assert_eq!(
            hinted,
            to.map(|to| MachineName::parse(to).unwrap()),
            "s3 named {named}"
        );
    }

    let global = web(json!({ "mode": "global" }));
    assert_eq!(
        refusal(&cluster(vec![copy('a', '1', 1, &global)]), "s2", None),
        "app/web runs on every server; there is no copy to move"
    );

    let spec = replicated(2);
    let mut newer = spec.clone();
    newer.container.image = format!("web@sha256:{}", "8".repeat(64));
    assert_eq!(
        refusal(
            &cluster(vec![copy('a', '1', 1, &spec), copy('b', '1', 2, &newer)]),
            "s2",
            None
        ),
        "app/web can't move now: mid-rollout: deploy it first"
    );

    let pending = rotated(copy('c', '2', 1, &spec), CopyRotation::Pending);
    assert_eq!(
        refusal(
            &cluster(vec![copy('b', '1', 2, &newer), pending]),
            "s3",
            None
        ),
        "app/web can't move now: mid-rollout: deploy it first"
    );
}

#[test]
fn a_name_two_services_share_refuses_the_move_even_by_id() {
    let mut other = replicated(1);
    other.service_id = ployz_core::ServiceId::parse("b".repeat(32)).unwrap();
    let snapshot = cluster(vec![
        copy('a', '1', 1, &replicated(1)),
        copy('b', '1', 2, &other),
    ]);

    let refused = plan(
        &snapshot,
        &ServiceSelector::from(&replicated(1).service_id),
        &target("s2"),
        None,
    )
    .unwrap_err();

    assert!(
        matches!(
            refused,
            MoveRefusal::Service(ployz_core::ServiceSelectorError::NameAmbiguity { .. })
        ),
        "{refused}"
    );
}

#[test]
fn unknown_names_refuse_the_move() {
    let snapshot = cluster(vec![copy('a', '1', 1, &replicated(1))]);
    assert_eq!(
        plan(
            &snapshot,
            &ServiceSelector::parse("api").unwrap(),
            &target("s2"),
            None
        )
        .unwrap_err()
        .to_string(),
        "No running Service \"api\"; ployz ps lists what's running"
    );
    assert_eq!(refusal(&snapshot, "s9", None), "Server s9 was not found");
}

#[test]
fn a_full_server_refuses_the_move() {
    let mut snapshot = cluster(vec![copy('a', '1', 1, &replicated(1))]);
    snapshot.capacity = Some(
        ['1', '2', '3']
            .into_iter()
            .map(|hex| {
                let free = u64::from(hex != '2');
                (id(hex), BridgeEndpointCapacity::new(free, 0))
            })
            .collect(),
    );

    let refused = refusal(&snapshot, "s2", None);

    assert!(
        refused.starts_with("app/web doesn't fit on s2: "),
        "{refused}"
    );
    assert_eq!(moving(&snapshot, "s3", None).unwrap().to.id, id('3'));
}

#[test]
fn an_avoided_server_takes_the_move_and_says_so() {
    let mut spec = replicated(1);
    spec.preferences = Some(Box::new(
        serde_json::from_value(json!({ "avoid": { "labels": { "spot": "true" } } })).unwrap(),
    ));
    let mut snapshot = cluster(vec![copy('a', '1', 1, &spec)]);
    *on(&mut snapshot, '2') = labelled(server('2'), "spot", "TRUE");

    let planned = moving(&snapshot, "s2", None).unwrap();

    assert_eq!(planned.to.id, id('2'));
    assert_eq!(planned.avoids.as_deref(), Some("spot=true"));
    assert!(moving(&snapshot, "s3", None).unwrap().avoids.is_none());
}

#[test]
fn a_move_is_weighed_on_the_spec_its_copy_sends() {
    let plain = replicated(2);
    let mut avoiding = plain.clone();
    avoiding.preferences = Some(Box::new(
        serde_json::from_value(json!({ "avoid": { "labels": { "spot": "true" } } })).unwrap(),
    ));
    let mut snapshot = cluster(vec![
        copy('a', '1', 1, &avoiding),
        copy('b', '3', 2, &plain),
    ]);
    *on(&mut snapshot, '2') = labelled(server('2'), "spot", "true");

    let planned = moving(&snapshot, "s2", Some("s1")).unwrap();

    assert_eq!(planned.avoids.as_deref(), Some("spot=true"));
}

#[test]
fn a_rerun_finishes_the_move_that_left_both_copies_in() {
    let spec = replicated(1);
    let old = copy('a', '1', 1, &spec);
    let new = made_by_move_of(copy('b', '2', 1, &spec), &old);
    let snapshot = cluster(vec![old.clone(), new.clone()]);

    let planned = moving(&snapshot, "s2", None).unwrap();

    assert_eq!(planned.copy.container_id, old.container_id);
    assert_eq!(
        planned.already_in_on_to.map(|copy| copy.container_id),
        Some(new.container_id)
    );
}

#[test]
fn a_rerun_removes_the_copy_an_earlier_move_took_out_before_moving_another() {
    let spec = replicated(2);
    let taken_out = rotated(copy('a', '1', 2, &spec), CopyRotation::Out);
    let other = copy('b', '1', 1, &spec);
    let new = made_by_move_of(copy('c', '2', 2, &spec), &taken_out);
    let snapshot = cluster(vec![taken_out.clone(), other, new.clone()]);

    let planned = moving(&snapshot, "s2", Some("s1")).unwrap();

    assert_eq!(planned.copy.container_id, taken_out.container_id);
    assert_eq!(
        planned.already_in_on_to.map(|copy| copy.container_id),
        Some(new.container_id)
    );
}

#[test]
fn a_rerun_removes_an_old_copy_stopped_but_not_removed_beside_another_copy() {
    let spec = replicated(2);
    let stopped = ContainerObservation::try_from(ContainerObservationParts {
        runtime: ContainerRuntimeObservation::Exited { code: 0 },
        ..ContainerObservationParts::from(rotated(copy('a', '1', 2, &spec), CopyRotation::Out))
    })
    .unwrap();
    let other = copy('b', '1', 1, &spec);
    let new = made_by_move_of(copy('c', '2', 2, &spec), &stopped);
    let snapshot = cluster(vec![stopped.clone(), other, new.clone()]);

    for from in [None, Some("s1")] {
        let planned = moving(&snapshot, "s2", from).unwrap();

        assert_eq!(planned.copy.container_id, stopped.container_id);
        assert_eq!(
            planned.already_in_on_to.map(|copy| copy.container_id),
            Some(new.container_id)
        );
    }
}

#[test]
fn a_down_server_leaves_the_copy_beside_it_a_source_and_reads_down_itself() {
    let spec = replicated(1);
    let mut snapshot = DeploySnapshot {
        machines: vec![server('1'), server('2')],
        containers: vec![copy('a', '1', 3, &spec)],
        container_omissions: vec![id('2')],
        ..DeploySnapshot::default()
    };
    on(&mut snapshot, '2').membership = MembershipObservation::Down;
    let (mut snapshot, missing) = snapshot.without_unread();

    let sources =
        move_sources(&snapshot, &missing, &ServiceSelector::parse("web").unwrap()).unwrap();

    assert_eq!(sources, vec![id('1')]);
    assert_eq!(
        unread_refused(on(&mut snapshot, '2')),
        DestinationRefused::Down
    );
}

#[test]
fn a_stopped_copy_is_no_source() {
    let spec = replicated(2);
    let stopped = ContainerObservation::try_from(ContainerObservationParts {
        runtime: ContainerRuntimeObservation::Exited { code: 0 },
        ..ContainerObservationParts::from(copy('b', '2', 3, &spec))
    })
    .unwrap();
    let snapshot = cluster(vec![copy('a', '1', 3, &spec), stopped]);

    let sources = move_sources(
        &snapshot,
        &Default::default(),
        &ServiceSelector::parse("web").unwrap(),
    )
    .unwrap();

    assert_eq!(sources, vec![id('1')]);
}
