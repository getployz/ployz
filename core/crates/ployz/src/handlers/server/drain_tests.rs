//! Golden fixtures for the lines the CLI prints for a Drain report.

use ployz_core::{
    Machine, MachineId, MachineName, QualifiedService, RpcErrorCode, WireGuardPublicKey,
};

use super::{incomplete, remaining};
use crate::drain::{
    DrainOutcome, DrainReport, DrainStop, MachineRef, Move, MoveFailure, OldCopyEnd, Remaining,
    ServiceDrain, ServicesRole, StayReason, Unconfirmed,
};

fn server(hex: char, name: &str) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse(hex.to_string().repeat(32)).unwrap(),
        name: MachineName::parse(name).unwrap(),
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
    }
}

fn service(name: &str) -> QualifiedService {
    QualifiedService::parse(format!("app/{name}")).unwrap()
}

fn step(to: &Machine, old: OldCopyEnd) -> Move {
    Move {
        from: MachineRef::from(&server('b', "web-2")),
        to: MachineRef::from(to),
        old,
    }
}

fn entry(name: &str, outcome: DrainOutcome) -> ServiceDrain {
    ServiceDrain::of(service(name), outcome)
}

fn proxies(servers: &[&Machine]) -> Unconfirmed {
    Unconfirmed::Proxies {
        servers: servers
            .iter()
            .map(|server| MachineRef::from(*server))
            .collect(),
    }
}

fn report(services: Vec<ServiceDrain>, remaining: Remaining) -> DrainReport {
    DrainReport {
        server: server('b', "web-2"),
        services_role: ServicesRole::AlreadyOff,
        services,
        stopped: None,
        remaining,
    }
}

fn observed(names: &[&str]) -> Remaining {
    Remaining::Observed {
        services: names.iter().map(|name| service(name)).collect(),
        unchosen: Vec::new(),
    }
}

#[test]
fn the_drain_is_complete_once_every_copy_moved_and_every_old_copy_is_gone() {
    let web1 = server('a', "web-1");
    let moved = |old| {
        entry(
            "web",
            DrainOutcome::Moved {
                moves: vec![step(&web1, old)],
            },
        )
    };
    let done = report(vec![moved(OldCopyEnd::Stopped)], observed(&[]));
    assert!(done.complete());
    assert_eq!(
        remaining(&done),
        Ok("Nothing runs on web-2 now.".to_owned())
    );

    let still_there = report(vec![moved(OldCopyEnd::Stopped)], observed(&["db", "web"]));
    assert_eq!(
        remaining(&still_there),
        Ok("Still on web-2: app/db, app/web".to_owned())
    );
    assert!(
        !still_there.complete(),
        "a Service still observed on the Machine keeps the drain open"
    );

    let left_running = report(
        vec![moved(OldCopyEnd::Running {
            unconfirmed: proxies(&[&server('c', "web-3")]),
        })],
        observed(&[]),
    );
    assert!(!left_running.complete());
    assert_eq!(
        incomplete(&left_running).report().code,
        RpcErrorCode::Unavailable,
        "an old copy left behind is the next drain's: Unavailable"
    );
    assert_eq!(
        incomplete(&left_running).to_string(),
        "an old copy of app/web is left on web-2. The next drain cleans it up."
    );

    let both_serving = report(
        vec![moved(OldCopyEnd::In {
            unconfirmed: Unconfirmed::Cancelled,
        })],
        observed(&[]),
    );
    assert!(!both_serving.complete());
    assert_eq!(
        incomplete(&both_serving).report().code,
        RpcErrorCode::Unavailable
    );

    let last_in = report(
        vec![entry(
            "web",
            DrainOutcome::Stays {
                reason: StayReason::LastIn,
            },
        )],
        observed(&["web"]),
    );
    assert!(!last_in.complete());
    let error = incomplete(&last_in);
    assert_eq!(
        (error.report().code, error.to_string()),
        (RpcErrorCode::Conflict, "app/web stays on web-2.".to_owned()),
        "an old copy refused Out is the user's to resolve: Conflict"
    );

    let held = report(vec![entry("web", DrainOutcome::Held)], observed(&["web"]));
    assert!(!held.complete());
    assert_eq!(incomplete(&held).report().code, RpcErrorCode::Conflict);

    let let_go = report(
        vec![entry(
            "web",
            DrainOutcome::OldCopies {
                ends: vec![OldCopyEnd::Stopped],
            },
        )],
        observed(&[]),
    );
    assert!(let_go.complete(), "an Out copy sent Gone is done");

    let failed = report(
        vec![entry(
            "web",
            DrainOutcome::Failed {
                moves: Vec::new(),
                failure: MoveFailure::Cancelled {
                    from: MachineRef::from(&server('b', "web-2")),
                    to: MachineRef::from(&web1),
                    replacement_removed: true,
                },
            },
        )],
        observed(&["web"]),
    );
    assert!(!failed.complete());
    assert_eq!(
        incomplete(&failed).report().code,
        RpcErrorCode::Internal,
        "a failure already printed its line; the exit is partial"
    );
}

#[test]
fn a_stopped_drain_leaves_what_remains_unchecked() {
    let drained = server('b', "web-2");
    let report = DrainReport {
        server: drained,
        services_role: ServicesRole::TurnedOff,
        services: vec![ServiceDrain::of(service("web"), DrainOutcome::NotAttempted)],
        stopped: Some(DrainStop::Cancelled),
        remaining: Remaining::Unobserved {
            error: "no terminal response".into(),
        },
    };
    assert_eq!(
        remaining(&report),
        Err("Cannot observe Services on Server web-2: no terminal response".to_owned())
    );
    assert!(!report.complete());
}

#[test]
fn an_old_copy_refused_out_as_the_last_in_is_a_conflict() {
    let value = report(
        vec![entry(
            "web",
            DrainOutcome::Failed {
                moves: Vec::new(),
                failure: MoveFailure::Refused {
                    from: None,
                    reason: StayReason::LastIn,
                },
            },
        )],
        observed(&["web"]),
    );
    assert_eq!(incomplete(&value).report().code, RpcErrorCode::Conflict);
}
