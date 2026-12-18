use std::collections::BTreeMap;

use futures_util::FutureExt;
use ployz_core::{
    LocalMachinePhase, MachineId, RpcError, RpcErrorCode, SealedSealingKey, Sealing,
    SealingPublicKey, WireGuardPublicKey,
};
use serde_json::json;

use super::{
    BackfillClient, BackfillSealingKeyReport, BackfillSealingKeyRequest, Can, Distribution, Listed,
    MachineBackfill, MachineOutcome, Plan, Seen, Sight, SkipReason, distribution, execute, plan,
};

fn id(n: u8) -> MachineId {
    MachineId::parse(format!("{n:0>32}")).unwrap()
}

fn key(n: u8) -> SealingPublicKey {
    SealingPublicKey::from_bytes([n; 32])
}

fn wg(n: u8) -> WireGuardPublicKey {
    WireGuardPublicKey([n; 32])
}

const ALL: Can = Can {
    share: true,
    install: true,
};

fn seen(n: u8, sealing: Sealing) -> Sight {
    Sight::Seen(Seen {
        phase: LocalMachinePhase::Participating,
        wireguard_key: wg(n),
        sealing,
        can: ALL,
    })
}

fn holds(n: u8, k: u8) -> Sight {
    seen(n, Sealing::Held { public_key: key(k) })
}

fn needs(n: u8) -> Sight {
    seen(n, Sealing::NeedsAccess)
}

fn awaits(n: u8, k: u8) -> Sight {
    seen(n, Sealing::AwaitsRecovery { public_key: key(k) })
}

fn with(sight: Sight, edit: impl FnOnce(&mut Seen)) -> Sight {
    let Sight::Seen(mut seen) = sight else {
        panic!("not seen");
    };
    edit(&mut seen);
    Sight::Seen(seen)
}

fn unknown() -> Sight {
    Sight::Unknown {
        reason: "its peers do not see it up".into(),
    }
}

fn sights(entries: Vec<(u8, Sight)>) -> BTreeMap<MachineId, Sight> {
    entries
        .into_iter()
        .map(|(n, sight)| (id(n), sight))
        .collect()
}

fn request(expected: Option<u8>) -> BackfillSealingKeyRequest {
    BackfillSealingKeyRequest {
        expected: expected.map(key),
    }
}

fn failure(message: &str) -> RpcError {
    RpcError::unavailable(String::from(message))
}

#[test]
fn expected_key_holders_are_the_sources() {
    let sights = sights(vec![(1, holds(1, 7)), (2, holds(2, 9)), (3, needs(3))]);
    assert_eq!(
        plan(&request(Some(7)), &sights),
        Plan::Distribute {
            public_key: key(7),
            sources: vec![id(1)],
        }
    );
}

#[test]
fn expected_key_nobody_holds_stops() {
    let sights = sights(vec![(1, holds(1, 9)), (2, needs(2))]);
    assert_eq!(
        plan(&request(Some(7)), &sights),
        Plan::Stop(BackfillSealingKeyReport::NoHolder { expected: key(7) })
    );
}

#[test]
fn agreeing_holders_settle_the_key_and_only_sharers_are_sources() {
    let sights = sights(vec![
        (1, holds(1, 7)),
        (2, with(holds(2, 7), |seen| seen.can.share = false)),
        (3, needs(3)),
    ]);
    assert_eq!(
        plan(&request(None), &sights),
        Plan::Distribute {
            public_key: key(7),
            sources: vec![id(1)],
        }
    );
}

#[test]
fn disagreeing_holders_stop_with_their_keys_in_machine_order() {
    let sights = sights(vec![(1, holds(1, 9)), (2, holds(2, 7)), (3, holds(3, 9))]);
    assert_eq!(
        plan(&request(None), &sights),
        Plan::Stop(BackfillSealingKeyReport::Conflicting {
            keys: vec![key(9), key(7)],
        })
    );
}

#[test]
fn no_holder_seen_stops_without_naming_anyone_to_make_a_key() {
    for machines in [
        vec![(1, needs(1)), (2, needs(2))],
        vec![(1, unknown()), (2, needs(2))],
        vec![],
    ] {
        assert_eq!(
            plan(&request(None), &sights(machines)),
            Plan::Stop(BackfillSealingKeyReport::NoneHeld)
        );
    }
}

#[test]
fn a_machine_awaiting_recovery_with_no_holder_seen_reports_it() {
    let sights = sights(vec![(1, needs(1)), (2, awaits(2, 7)), (3, needs(3))]);
    assert_eq!(
        plan(&request(None), &sights),
        Plan::Stop(BackfillSealingKeyReport::AwaitsRecovery { machine: id(2) })
    );
}

#[test]
fn a_machine_awaiting_another_key_than_expected_still_has_no_holder() {
    let sights = sights(vec![(1, awaits(1, 7)), (2, needs(2))]);
    assert_eq!(
        plan(&request(Some(9)), &sights),
        Plan::Stop(BackfillSealingKeyReport::NoHolder { expected: key(9) })
    );
}

#[test]
fn distribution_sorts_every_machine_against_the_key() {
    let sights = sights(vec![
        (1, holds(1, 7)),
        (2, holds(2, 9)),
        (3, unknown()),
        (
            4,
            with(needs(4), |seen| seen.phase = LocalMachinePhase::Joining),
        ),
        (5, with(needs(5), |seen| seen.can.install = false)),
        (6, needs(6)),
    ]);
    let row = |n, outcome| MachineBackfill {
        machine: id(n),
        outcome,
    };
    assert_eq!(
        distribution(key(7), &sights),
        Distribution {
            recipients: vec![(id(6), wg(6))],
            settled: vec![
                row(1, MachineOutcome::Held),
                row(2, MachineOutcome::Conflict { public_key: key(9) }),
                row(
                    3,
                    MachineOutcome::Unknown {
                        reason: "its peers do not see it up".into(),
                    }
                ),
                row(
                    4,
                    MachineOutcome::Skipped {
                        reason: SkipReason::NotParticipating,
                    }
                ),
                row(
                    5,
                    MachineOutcome::Skipped {
                        reason: SkipReason::CannotInstall,
                    }
                ),
            ],
        }
    );
}

#[derive(Debug, PartialEq)]
enum Call {
    Share {
        holder: MachineId,
        recipient: MachineId,
        public_key: WireGuardPublicKey,
    },
    Install {
        recipient: MachineId,
        from: MachineId,
        sealed: SealedSealingKey,
        public_key: SealingPublicKey,
    },
}

#[test]
fn a_holder_outranks_a_machine_awaiting_recovery() {
    let sights = sights(vec![(1, holds(1, 7)), (2, awaits(2, 7))]);
    let Plan::Distribute { public_key, .. } = plan(&request(None), &sights) else {
        panic!("a seen holder settles the key");
    };
    assert_eq!(public_key, key(7));
    assert_eq!(
        distribution(public_key, &sights).recipients,
        vec![(id(2), wg(2))]
    );
}

#[derive(Default)]
struct Fake {
    sights: BTreeMap<MachineId, Sight>,
    share_fails: Vec<MachineId>,
    install_fails_from: Vec<MachineId>,
    calls: Vec<Call>,
}

fn sealed_by(holder: MachineId) -> SealedSealingKey {
    SealedSealingKey::from_bytes(holder.to_string().into_bytes())
}

impl BackfillClient for Fake {
    async fn list(&mut self) -> Result<Vec<Listed>, RpcError> {
        Ok(self
            .sights
            .keys()
            .map(|&id| Listed {
                id,
                invites_rpc: true,
            })
            .collect())
    }

    async fn observe(&mut self, listed: &[Listed]) -> BTreeMap<MachineId, Sight> {
        assert_eq!(listed.len(), self.sights.len());
        self.sights.clone()
    }

    async fn share(
        &mut self,
        holder: MachineId,
        recipient: MachineId,
        public_key: WireGuardPublicKey,
    ) -> Result<SealedSealingKey, RpcError> {
        self.calls.push(Call::Share {
            holder,
            recipient,
            public_key,
        });
        if self.share_fails.contains(&holder) {
            return Err(failure("share refused"));
        }
        Ok(sealed_by(holder))
    }

    async fn install(
        &mut self,
        recipient: MachineId,
        from: MachineId,
        sealed: SealedSealingKey,
        public_key: SealingPublicKey,
    ) -> Result<(), RpcError> {
        self.calls.push(Call::Install {
            recipient,
            from,
            sealed,
            public_key,
        });
        if self.install_fails_from.contains(&from) {
            return Err(failure("install refused"));
        }
        Ok(())
    }
}

fn run(fake: &mut Fake, request: BackfillSealingKeyRequest) -> BackfillSealingKeyReport {
    execute(fake, &request)
        .now_or_never()
        .expect("the fake never waits")
        .expect("the fake always lists")
}

fn distributed(report: BackfillSealingKeyReport) -> (SealingPublicKey, Vec<MachineBackfill>) {
    let BackfillSealingKeyReport::Distributed {
        public_key,
        machines,
    } = report
    else {
        panic!("not distributed: {report:?}");
    };
    (public_key, machines)
}

#[test]
fn carries_the_held_key_sealed_to_each_recipient() {
    let mut fake = Fake {
        sights: sights(vec![
            (1, needs(1)),
            (2, holds(2, 7)),
            (3, with(needs(3), |seen| seen.can.install = false)),
            (4, awaits(4, 7)),
        ]),
        ..Fake::default()
    };
    let (public_key, machines) = distributed(run(&mut fake, request(None)));
    assert_eq!(public_key, key(7));
    let row = |n, outcome| MachineBackfill {
        machine: id(n),
        outcome,
    };
    assert_eq!(
        machines,
        vec![
            row(1, MachineOutcome::Installed { from: id(2) }),
            row(2, MachineOutcome::Held),
            row(
                3,
                MachineOutcome::Skipped {
                    reason: SkipReason::CannotInstall,
                }
            ),
            row(4, MachineOutcome::Installed { from: id(2) }),
        ]
    );
    let carried = |n| {
        [
            Call::Share {
                holder: id(2),
                recipient: id(n),
                public_key: wg(n),
            },
            Call::Install {
                recipient: id(n),
                from: id(2),
                sealed: sealed_by(id(2)),
                public_key: key(7),
            },
        ]
    };
    assert_eq!(
        fake.calls,
        carried(1).into_iter().chain(carried(4)).collect::<Vec<_>>()
    );
}

#[test]
fn no_holder_seen_makes_no_call() {
    for machines in [
        vec![(1, needs(1)), (2, needs(2))],
        vec![(1, needs(1)), (2, awaits(2, 7))],
    ] {
        let mut fake = Fake {
            sights: sights(machines),
            ..Fake::default()
        };
        let report = run(&mut fake, request(None));
        assert!(
            matches!(
                report,
                BackfillSealingKeyReport::NoneHeld
                    | BackfillSealingKeyReport::AwaitsRecovery { .. }
            ),
            "{report:?}"
        );
        assert!(fake.calls.is_empty());
    }
}

#[test]
fn a_failing_source_hands_over_to_the_next() {
    let mut fake = Fake {
        sights: sights(vec![(1, holds(1, 7)), (2, holds(2, 7)), (3, needs(3))]),
        share_fails: vec![id(1)],
        ..Fake::default()
    };
    let (_, machines) = distributed(run(&mut fake, request(None)));
    assert_eq!(
        machines.last().map(|row| &row.outcome),
        Some(&MachineOutcome::Installed { from: id(2) })
    );
    assert!(matches!(
        fake.calls.as_slice(),
        [Call::Share { holder: a, .. }, Call::Share { holder: b, .. }, Call::Install { from: c, .. }]
            if *a == id(1) && *b == id(2) && *c == id(2)
    ));
}

#[test]
fn every_source_failing_reports_the_last_refusal() {
    let mut fake = Fake {
        sights: sights(vec![(1, holds(1, 7)), (2, holds(2, 7)), (3, needs(3))]),
        share_fails: vec![id(1)],
        install_fails_from: vec![id(2)],
        ..Fake::default()
    };
    let (_, machines) = distributed(run(&mut fake, request(None)));
    assert_eq!(
        machines.last().map(|row| &row.outcome),
        Some(&MachineOutcome::Failed {
            error: failure("install refused")
        })
    );
}

#[test]
fn no_sharing_holder_fails_each_recipient_without_an_rpc() {
    let mut fake = Fake {
        sights: sights(vec![
            (1, with(holds(1, 7), |seen| seen.can.share = false)),
            (2, needs(2)),
        ]),
        ..Fake::default()
    };
    let (_, machines) = distributed(run(&mut fake, request(None)));
    let Some(MachineOutcome::Failed { error }) = machines.last().map(|row| &row.outcome) else {
        panic!("not failed: {machines:?}");
    };
    assert_eq!(error.code, RpcErrorCode::Unsupported);
    assert!(fake.calls.is_empty());
}

#[test]
fn empty_request_means_nothing_expected() {
    let request: BackfillSealingKeyRequest = serde_json::from_value(json!({})).unwrap();
    assert_eq!(request, BackfillSealingKeyRequest::default());
}

#[test]
fn a_request_still_asking_for_a_new_key_is_refused() {
    for stale in [
        json!({ "generator": id(1).to_string() }),
        json!({ "expected": null, "generator": null }),
        json!({ "replaces": key(7).to_string() }),
    ] {
        assert!(
            serde_json::from_value::<BackfillSealingKeyRequest>(stale.clone()).is_err(),
            "{stale}"
        );
    }
}

#[test]
fn report_and_machine_rows_are_flat_on_result() {
    let report = BackfillSealingKeyReport::Distributed {
        public_key: key(7),
        machines: vec![
            MachineBackfill {
                machine: id(1),
                outcome: MachineOutcome::Installed { from: id(2) },
            },
            MachineBackfill {
                machine: id(3),
                outcome: MachineOutcome::Skipped {
                    reason: SkipReason::CannotInstall,
                },
            },
        ],
    };
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({
            "result": "distributed",
            "public_key": key(7).to_string(),
            "machines": [
                { "machine": id(1).to_string(), "result": "installed", "from": id(2).to_string() },
                { "machine": id(3).to_string(), "result": "skipped", "reason": "cannot_install" },
            ],
        })
    );
    assert_eq!(
        serde_json::to_value(BackfillSealingKeyReport::NoneHeld).unwrap(),
        json!({ "result": "none_held" })
    );
}
