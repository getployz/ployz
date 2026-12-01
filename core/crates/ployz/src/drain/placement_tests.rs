//! Where a drain may send a Service's copy.

use ployz_core::{
    AdvertisedEndpoint, MachineObservation, MembershipObservation, ServiceId, WireGuardPublicKey,
};
use serde_json::json;

use super::*;

/// A Server that takes Services, advertising `capabilities`. None claims nothing.
fn server(hex: char, capabilities: Option<&[&str]>) -> MachineObservation {
    let runtime = ployz_core::MachineRuntime {
        capabilities: capabilities
            .unwrap_or_default()
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
        ..Default::default()
    };
    MachineObservation::new(
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse(hex.to_string().repeat(32)).unwrap(),
            name: MachineName::parse(format!("server-{hex}")).unwrap(),
            subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
                .parse()
                .unwrap(),
            public_key: WireGuardPublicKey([hex as u8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::<AdvertisedEndpoint>::new(),
            runtime,
            join_approval: None,
            build_concurrency: None,
        },
        MembershipObservation::Up,
    )
}

fn spec(image: &str) -> ResolvedServiceSpec {
    serde_json::from_value(json!({
        "service_id": ServiceId::random(),
        "name": "api",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": image, "pull_policy": "missing"},
    }))
    .unwrap()
}

fn place(image: &str, servers: Vec<MachineObservation>) -> Result<MachineId, StayReason> {
    place_carrying(image, servers, false)
}

/// Where a copy goes, carrying a Free receipt when `free`.
fn place_carrying(
    image: &str,
    servers: Vec<MachineObservation>,
    free: bool,
) -> Result<MachineId, StayReason> {
    let spec = spec(image);
    let snapshot = DeploySnapshot {
        machines: servers,
        ..Default::default()
    };
    destination(
        &spec,
        &spec.to_requested(),
        &Namespace::parse("app").unwrap(),
        &snapshot,
        free,
    )
}

const PINNED: &[&str] = &[ENSURE_PINNED_CONTAINER_CAPABILITY];
const OLDER: &[&str] = &["ployz.container.ensure.v1"];

/// A tag spec moves only to a Server that runs its copy by image ID. An older Server
/// would start whatever its tag names, so it is passed over, and when only older Servers
/// fit the drain says to upgrade them rather than move the copy.
#[test]
fn a_tag_spec_moves_only_to_a_server_that_pins_its_image() {
    let older = server('a', Some(OLDER));
    let current = server('b', Some(PINNED));
    assert_eq!(
        place("app:v1", vec![older.clone(), current.clone()]),
        Ok(current.machine.id)
    );
    assert_eq!(
        place("app:v1", vec![older.clone()]),
        Err(StayReason::needs_upgrade(vec![MachineRef::from(
            &older.machine
        )]))
    );
    // A digest names its content, so any Server runs it.
    let digest = format!("app@sha256:{}", "7".repeat(64));
    assert_eq!(place(&digest, vec![older.clone()]), Ok(older.machine.id));
}

/// A copy that carries a Free receipt moves only to a Server that takes one, though an
/// older Server fits too; when only older Servers fit, the drain says to upgrade them.
#[test]
fn a_free_copy_moves_only_to_a_server_that_takes_its_receipt() {
    let image = format!("ployz-build/api@sha256:{}", "7".repeat(64));
    let older = server('a', Some(PINNED));
    let current = server(
        'b',
        Some(&[
            ENSURE_PINNED_CONTAINER_CAPABILITY,
            ployz_core::FREE_RECEIPT_CAPABILITY,
        ]),
    );
    for servers in [
        vec![older.clone(), current.clone()],
        vec![current.clone(), older.clone()],
    ] {
        assert_eq!(
            place_carrying(&image, servers, true),
            Ok(current.machine.id)
        );
    }
    let refused = place_carrying(&image, vec![older.clone()], true);
    assert_eq!(
        refused,
        Err(StayReason::needs_upgrade(vec![MachineRef::from(
            &older.machine
        )]))
    );
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .contains("upgrade with `ployz server upgrade`")
    );
    // A copy that carries none goes to any Server.
    assert_eq!(place(&image, vec![older.clone()]), Ok(older.machine.id));
}

/// A Server whose row claims nothing may still be asked. If its daemon then turns the
/// pinned route down, the move fails as a refusal from the source, with nothing left on
/// the destination, so another Server's drain is not held up by it. When a send may
/// still have made a Container there, the failure says so and holds that drain.
#[test]
fn an_unclaimed_server_that_turns_the_pin_down_needs_upgrading() {
    let unclaimed = server('c', None);
    assert_eq!(
        place("app:v1", vec![server('a', Some(OLDER)), unclaimed.clone()]),
        Ok(unclaimed.machine.id)
    );
    let (from, to) = (
        MachineRef::from(&server('d', Some(PINNED)).machine),
        MachineRef::from(&unclaimed.machine),
    );
    let failure = MoveFailure::of(
        MoveError {
            end: MoveEnd::NeedsUpgrade,
            replacement_removed: true,
        },
        from.clone(),
        to.clone(),
    );
    assert!(failure.clean_elsewhere(&unclaimed.machine.id));
    assert!(!failure.clean_elsewhere(&from.id));
    let unsettled = MoveFailure::of(
        MoveError {
            end: MoveEnd::NeedsUpgrade,
            replacement_removed: false,
        },
        from,
        to,
    );
    assert!(!unsettled.clean_elsewhere(&unclaimed.machine.id));
    assert!(unsettled.to_string().contains("upgrade"), "{unsettled}");
}

/// The drain's report as the 0.3.18 CLI reads it from Cloud, copied from that tag. It has
/// no fallback for a stage or reason it doesn't know, so one would lose the whole report.
#[expect(
    dead_code,
    reason = "a decode-only copy of that CLI's types; only what fails to decode matters"
)]
mod v0_3_18 {
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    pub struct MachineRef {
        pub name: String,
    }

    #[derive(Debug, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    pub enum StayReason {
        Unobserved { server: MachineRef },
        MidRollout,
        Global,
        BindMount { server: MachineRef },
        Volume { server: MachineRef },
        NoDestination { detail: String },
        LastIn,
    }

    #[derive(Debug, Deserialize)]
    #[serde(tag = "stage", rename_all = "snake_case")]
    pub enum MoveFailure {
        NoDestination {
            from: MachineRef,
            detail: String,
        },
        SourceTooOld {
            from: MachineRef,
        },
        ReadImage {
            from: MachineRef,
            to: MachineRef,
            detail: String,
        },
        CopyImage {
            from: MachineRef,
            to: MachineRef,
            detail: String,
        },
        NotServing {
            from: MachineRef,
            to: MachineRef,
            detail: String,
            replacement_removed: bool,
        },
        Cancelled {
            from: MachineRef,
            to: MachineRef,
            replacement_removed: bool,
        },
        Refused {
            reason: StayReason,
        },
    }

    #[derive(Debug, Deserialize)]
    #[serde(tag = "result", rename_all = "snake_case")]
    pub enum DrainOutcome {
        Failed {
            moves: Vec<serde_json::Value>,
            failure: MoveFailure,
        },
        Stays {
            reason: StayReason,
        },
    }
}

/// A drain that needs a Server upgraded reports it in shapes the 0.3.18 CLI reads, so
/// that CLI keeps the finished report Cloud hands it, with the upgrade in its words.
#[test]
fn a_needs_upgrade_report_reads_in_the_0_3_18_cli() {
    let (from, to) = (
        MachineRef::from(&server('d', Some(PINNED)).machine),
        MachineRef::from(&server('c', None).machine),
    );
    let ended = |replacement_removed| {
        MoveFailure::of(
            MoveError {
                end: MoveEnd::NeedsUpgrade,
                replacement_removed,
            },
            from.clone(),
            to.clone(),
        )
    };
    let old = |outcome: crate::drain::DrainOutcome| {
        serde_json::from_value::<v0_3_18::DrainOutcome>(serde_json::to_value(outcome).unwrap())
            .unwrap()
    };
    let failed = |failure| crate::drain::DrainOutcome::Failed {
        moves: Vec::new(),
        failure,
    };

    let v0_3_18::DrainOutcome::Failed {
        failure:
            v0_3_18::MoveFailure::NotServing {
                detail,
                replacement_removed: false,
                ..
            },
        ..
    } = old(failed(ended(false)))
    else {
        panic!("a send that may have left a copy reads as not serving, with that copy");
    };
    assert!(detail.contains("upgrade server-c"), "{detail}");

    let v0_3_18::DrainOutcome::Failed {
        failure:
            v0_3_18::MoveFailure::Refused {
                reason: v0_3_18::StayReason::NoDestination { detail },
            },
        ..
    } = old(failed(ended(true)))
    else {
        panic!("a refusal that left nothing reads as a refusal");
    };
    assert!(detail.contains("upgrade"), "{detail}");

    let reason = place("app:v1", vec![server('a', Some(OLDER))]).unwrap_err();
    let v0_3_18::DrainOutcome::Stays {
        reason: v0_3_18::StayReason::NoDestination { detail },
    } = old(crate::drain::DrainOutcome::Stays { reason })
    else {
        panic!("a Service only older Servers fit reads as staying for want of a Server");
    };
    assert!(detail.contains("server-a"), "{detail}");
}

fn labelled(hex: char, labels: &[(&str, &str)], accepts_services: bool) -> MachineObservation {
    let mut observed = server(hex, None);
    observed.machine.accepts_services = accepts_services;
    observed.machine.labels = labels
        .iter()
        .map(|(key, value)| (key.parse().unwrap(), value.parse().unwrap()))
        .collect();
    observed
}

fn by_rows(rows: serde_json::Value) -> ResolvedServiceSpec {
    serde_json::from_value(json!({
        "service_id": ServiceId::random(),
        "name": "api",
        "mode": {"mode": "replicated", "replicas": 2},
        "container": {
            "image": format!("app@sha256:{}", "7".repeat(64)),
            "pull_policy": "missing",
        },
        "regions": {"fsn": 2},
        "rows": rows,
    }))
    .unwrap()
}

fn copy_of(hex: char, on: &MachineObservation, spec: &ResolvedServiceSpec) -> ContainerObservation {
    ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ployz_core::ContainerId::parse(hex.to_string().repeat(64)).unwrap(),
        display_name: "api".into(),
        created_at_unix_nanos: 0,
        machine_id: on.machine.id,
        namespace: Namespace::parse("app").unwrap(),
        kind: ployz_core::ContainerKind::ServiceContainer,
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
    })
    .unwrap()
}

#[test]
fn a_moved_copy_keeps_to_the_row_the_others_leave_short() {
    let nvme = labelled('a', &[("region", "fsn"), ("disk", "nvme")], false);
    let plain = labelled('b', &[("region", "fsn")], true);
    let spare = labelled('c', &[("region", "fsn")], true);
    let spec = by_rows(json!([
        {"region": "fsn", "count": 1},
        {"region": "fsn", "labels": {"disk": "nvme"}, "count": 1},
    ]));
    let moved = copy_of('1', &nvme, &spec);
    let snapshot = DeploySnapshot {
        containers: vec![moved.clone(), copy_of('2', &plain, &spec)],
        machines: vec![nvme, plain, spare],
        ..Default::default()
    };
    let held = shares(&spec, &snapshot, &moved);
    assert_eq!(
        held.iter()
            .map(|held| held.rows.clone())
            .collect::<Vec<_>>(),
        vec![spec.rows.get(1..).unwrap().to_vec()]
    );
    assert!(matches!(
        destination_in(&spec, &held, &moved.namespace, &snapshot, false),
        Err(StayReason::NoDestination { .. })
    ));
}

#[test]
fn a_copy_off_a_server_that_left_its_pool_moves_into_the_pool() {
    let left_pool = labelled('a', &[("region", "fsn")], false);
    let boat = labelled('b', &[("region", "fsn"), ("pool", "boat")], true);
    let plain = labelled('c', &[("region", "fsn")], true);
    let spec = by_rows(json!([
        {"region": "fsn", "pool": "boat", "count": 1},
        {"region": "fsn", "count": 1},
    ]));
    let moved = copy_of('1', &left_pool, &spec);
    let snapshot = DeploySnapshot {
        containers: vec![moved.clone(), copy_of('2', &plain, &spec)],
        machines: vec![left_pool, boat.clone(), plain],
        ..Default::default()
    };
    assert_eq!(
        destination_in(
            &spec,
            &shares(&spec, &snapshot, &moved),
            &moved.namespace,
            &snapshot,
            false
        ),
        Ok(boat.machine.id)
    );
}

#[test]
fn a_drained_copy_refills_the_row_its_server_still_matches() {
    let drained = labelled('a', &[("region", "fsn"), ("pool", "red")], false);
    let red = labelled('b', &[("region", "fsn"), ("pool", "red")], true);
    let blue = labelled('c', &[("region", "fsn"), ("pool", "blue")], true);
    let spec = by_rows(json!([
        {"region": "fsn", "pool": "red", "count": 1},
        {"region": "fsn", "pool": "blue", "count": 1},
    ]));
    let moved = copy_of('1', &drained, &spec);
    let mut snapshot = DeploySnapshot {
        containers: vec![moved.clone()],
        machines: vec![drained, red.clone(), blue],
        ..Default::default()
    };
    let to = |snapshot: &DeploySnapshot| {
        destination_in(
            &spec,
            &shares(&spec, snapshot, &moved),
            &moved.namespace,
            snapshot,
            false,
        )
    };
    assert_eq!(to(&snapshot), Ok(red.machine.id));
    snapshot
        .machines
        .retain(|observed| observed.machine.id != red.machine.id);
    assert!(matches!(
        to(&snapshot),
        Err(StayReason::NoDestination { .. })
    ));
}

#[test]
fn a_drain_counts_the_other_copies_into_rows_as_a_deploy_does() {
    let both = labelled(
        '1',
        &[("region", "fsn"), ("rack", "r1"), ("disk", "nvme")],
        true,
    );
    let rack = labelled('2', &[("region", "fsn"), ("rack", "r1")], true);
    let nvme = labelled('3', &[("region", "fsn"), ("disk", "nvme")], true);
    let other_nvme = labelled('4', &[("region", "fsn"), ("disk", "nvme")], true);
    let drained = labelled('5', &[("region", "fsn")], false);
    let spec = by_rows(json!([
        {"region": "fsn", "labels": {"rack": "r1"}, "count": 1},
        {"region": "fsn", "labels": {"disk": "nvme"}, "count": 1},
    ]));
    let moved = copy_of('3', &drained, &spec);
    let snapshot = DeploySnapshot {
        containers: vec![
            copy_of('1', &both, &spec),
            copy_of('2', &rack, &spec),
            moved.clone(),
        ],
        machines: vec![both, rack, nvme, other_nvme, drained],
        ..Default::default()
    };
    assert!(shares(&spec, &snapshot, &moved).is_empty());
}

/// A drained copy goes to a Server its Service prefers, and to one it avoids only when
/// no other Server can take it.
#[test]
fn a_drained_copy_follows_its_preferences_without_ever_staying_put_for_them() {
    let image = format!("app@sha256:{}", "7".repeat(64));
    let mut spec = spec(&image);
    spec.preferences = Some(
        serde_json::from_value(json!({
            "prefer": {"servers": ["server-c"]},
            "avoid": {"labels": {"spot": "true"}},
        }))
        .unwrap(),
    );
    let spot = |hex| {
        let mut server = server(hex, None);
        server
            .machine
            .labels
            .insert("spot".parse().unwrap(), "true".parse().unwrap());
        server
    };
    let to = |servers: Vec<MachineObservation>| {
        destination(
            &spec,
            &spec.to_requested(),
            &Namespace::parse("app").unwrap(),
            &DeploySnapshot {
                machines: servers,
                ..Default::default()
            },
            false,
        )
    };
    let id = |hex: char| MachineId::parse(hex.to_string().repeat(32)).unwrap();
    assert_eq!(to(vec![spot('a'), server('b', None)]), Ok(id('b')));
    assert_eq!(to(vec![server('b', None), spot('a')]), Ok(id('b')));
    assert_eq!(to(vec![spot('a')]), Ok(id('a')));
    assert_eq!(
        to(vec![server('b', None), server('c', None), spot('a')]),
        Ok(id('c'))
    );
}
