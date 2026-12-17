use ployz_core::{DEFAULT_RENEW_AT_LIFETIME_FRACTION, resolve_certificate_policy};

use super::*;

const HOST: &str = "app.example.com";

fn machine(seed: &str) -> MachineId {
    MachineId::parse(seed.repeat(32)).unwrap()
}

fn host() -> IngressHost {
    IngressHost::parse(HOST).unwrap()
}

fn cert(name: &str) -> CertificateHost {
    CertificateHost::from(IngressHost::parse(name).unwrap())
}

fn holders() -> BTreeSet<MachineId> {
    ["a", "b", "c", "d"].into_iter().map(machine).collect()
}

fn nth(rank: usize) -> MachineId {
    ranked(&cert(HOST), &holders()).get(rank).copied().unwrap()
}

fn policy() -> CertificatePolicy {
    resolve_certificate_policy(
        Some(r#"{"probe_timeout":1}"#),
        &CertificatePolicy::built_in(None),
    )
    .unwrap()
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// One issuer turn that starts every order it finds due.
fn pass(me: &MachineId, current: Current, attempts: &mut Attempts, now: SystemTime) -> Begin {
    let begun = begin(current, attempts, &host(), &holders(), me, now, &policy());
    if begun == Begin::Order {
        attempts.start(now);
    }
    begun
}

fn decided(
    me: &MachineId,
    held: Option<Validity>,
    attempts: &Attempts,
    now: SystemTime,
) -> Decision {
    decide(&Facts {
        host: &host(),
        holders: &holders(),
        me,
        held,
        attempts,
        now,
        policy: &policy(),
    })
}

fn rank_wait(until: SystemTime) -> Begin {
    Begin::Decided(Decision::Wait {
        until,
        why: Wait::Rank,
    })
}

#[test]
fn every_machine_ranks_the_holders_alike_and_hostnames_spread() {
    let all = holders();
    let order = ranked(&cert(HOST), &all);
    assert_eq!(order.len(), all.len());
    for gone in &all {
        let mut fewer = all.clone();
        fewer.remove(gone);
        let rest: Vec<_> = order.iter().filter(|id| *id != gone).copied().collect();
        assert_eq!(
            ranked(&cert(HOST), &fewer),
            rest,
            "losing {gone} reorders no one else"
        );
    }
    let firsts: BTreeSet<_> = (0..32)
        .map(|n| {
            ranked(&cert(&format!("h{n}.example.com")), &all)
                .first()
                .copied()
                .unwrap()
        })
        .collect();
    assert!(firsts.len() > 1, "one Machine is first for every hostname");
}

#[test]
fn a_machine_outside_the_role_never_orders() {
    let mut attempts = Attempts::default();
    assert_eq!(
        pass(
            &machine("e"),
            Current::Wanted(None),
            &mut attempts,
            at(1_000_000)
        ),
        Begin::Decided(Decision::NotHolder)
    );
    assert_eq!(attempts, Attempts::default());
}

#[test]
fn a_first_order_waits_a_step_per_rank_from_when_it_was_first_wanted() {
    let since = at(1_000_000);
    let step = issuance_step(&policy());
    for rank in 0..holders().len() {
        let me = nth(rank);
        let mut attempts = Attempts::default();
        let turn = since + step * u32::try_from(rank).unwrap();
        let first = pass(&me, Current::Wanted(None), &mut attempts, since);
        if rank > 0 {
            assert_eq!(first, rank_wait(turn), "rank {rank}");
            assert_eq!(
                pass(
                    &me,
                    Current::Wanted(None),
                    &mut attempts,
                    turn - Duration::from_secs(1)
                ),
                rank_wait(turn),
                "rank {rank} keeps its first note"
            );
            assert_eq!(
                pass(&me, Current::Wanted(None), &mut attempts, turn),
                Begin::Order,
                "rank {rank}"
            );
        } else {
            assert_eq!(first, Begin::Order);
        }
        assert_eq!(attempts.starts(), [turn], "rank {rank} records its start");
    }
}

/// A rank's delay runs from when it last started wanting the hostname. A note kept across a
/// time it was not wanted, not a holder, or through an order that ended because the hostname
/// left, let every rank order at once when it came back.
#[test]
fn a_hostname_wanted_again_waits_the_rank_delay_again() {
    #[derive(Debug)]
    enum Gone {
        NotWanted,
        NotHolder,
        Abandoned,
    }
    let second = nth(1);
    let step = issuance_step(&policy());
    for gone in [Gone::NotWanted, Gone::NotHolder, Gone::Abandoned] {
        let mut attempts = Attempts::default();
        assert_eq!(
            pass(&second, Current::Wanted(None), &mut attempts, at(1_000)),
            rank_wait(at(1_000) + step)
        );
        match gone {
            Gone::NotWanted => {
                let _ = pass(&second, Current::NotWanted, &mut attempts, at(2_000));
            }
            Gone::NotHolder => {
                let mut without = holders();
                without.remove(&second);
                let now = at(2_000);
                let _ = begin(
                    Current::Wanted(None),
                    &mut attempts,
                    &host(),
                    &without,
                    &second,
                    now,
                    &policy(),
                );
            }
            Gone::Abandoned => {
                assert_eq!(
                    pass(&second, Current::Wanted(None), &mut attempts, at(2_000)),
                    Begin::Order
                );
                attempts.settle(Outcome::Abandoned, at(2_000));
            }
        }
        assert_eq!(
            pass(&second, Current::Wanted(None), &mut attempts, at(3_000)),
            rank_wait(at(3_000) + step),
            "after {gone:?}"
        );
    }
}

#[test]
fn every_rank_gets_a_renewal_turn_before_expiry_while_the_old_certificate_serves() {
    let held = Validity {
        not_before: at(0),
        not_after: at(90 * 86_400),
    };
    let mut last = at(0);
    for rank in 0..holders().len() {
        let me = nth(rank);
        let Decision::Issued { renew_due } = decided(&me, Some(held), &Attempts::default(), at(1))
        else {
            panic!("rank {rank} renews at once");
        };
        assert!(
            last < renew_due && renew_due < held.not_after,
            "rank {rank}"
        );
        assert_eq!(
            pass(
                &me,
                Current::Wanted(Some(held)),
                &mut Attempts::default(),
                renew_due
            ),
            Begin::Order,
            "rank {rank} renews while its usable certificate still serves"
        );
        last = renew_due;
    }
    assert_eq!(
        decided(&nth(0), Some(held), &Attempts::default(), held.not_after),
        Decision::Order,
        "expired material is nothing usable"
    );
}

#[test]
fn local_backoff_budget_and_clock_hold_an_order_that_is_due() {
    let first = nth(0);
    let now = at(1_000_000);
    let base = policy().backoff_base();
    let want = Current::Wanted(None);

    let mut failed = Attempts::default();
    assert_eq!(pass(&first, want, &mut failed, now), Begin::Order);
    failed.settle(Outcome::Failed(IssuanceFailure::Authority), now);
    assert_eq!(
        pass(&first, want, &mut failed, now + Duration::from_secs(1)),
        Begin::Decided(Decision::Wait {
            until: now + base,
            why: Wait::Backoff
        })
    );
    assert_eq!(pass(&first, want, &mut failed, now + base), Begin::Order);

    let mut abandoned = Attempts::default();
    for minute in 0..u64::try_from(ATTEMPT_BUDGET).unwrap() {
        let start = now + Duration::from_secs(minute * 60);
        assert_eq!(pass(&first, want, &mut abandoned, start), Begin::Order);
        abandoned.settle(Outcome::Abandoned, start);
    }
    assert_eq!(abandoned.failures(), 0, "an abandoned order is no failure");
    assert_eq!(
        pass(&first, want, &mut abandoned, now + Duration::from_secs(600)),
        Begin::Decided(Decision::Wait {
            until: now + ATTEMPT_WINDOW,
            why: Wait::Budget
        })
    );
    assert_eq!(
        pass(&first, want, &mut abandoned, now + ATTEMPT_WINDOW),
        Begin::Order
    );

    let mut ahead = Attempts::default();
    assert_eq!(pass(&first, want, &mut ahead, now), Begin::Order);
    let behind = pass(&first, want, &mut ahead, now - Duration::from_secs(3600));
    assert!(
        matches!(behind, Begin::Decided(Decision::Wait { until, .. }) if until == now),
        "a clock that went back waits for the start it already made: {behind:?}"
    );
}

#[test]
fn an_order_stops_being_owed_when_the_hostname_goes_or_material_arrives_before_its_turn() {
    let second = nth(1);
    let now = at(1_000_000);
    let facts = Facts {
        host: &host(),
        holders: &holders(),
        me: &second,
        held: None,
        attempts: &Attempts::default(),
        now,
        policy: &policy(),
    };
    let fresh = Validity {
        not_before: now,
        not_after: now + Duration::from_secs(90 * 86_400),
    };
    let due = Validity {
        not_before: now - Duration::from_secs(80 * 86_400),
        not_after: now + Duration::from_secs(10 * 86_400),
    };
    assert!(
        still_owed(Current::Wanted(None), &facts),
        "the rank delay was met when the order started"
    );
    assert!(!still_owed(Current::NotWanted, &facts));
    assert!(!still_owed(Current::Wanted(Some(fresh)), &facts));
    assert!(still_owed(Current::Wanted(Some(due)), &facts));
}

#[test]
fn renewal_window_is_the_policy_share_of_the_certificate_lifetime() {
    let day = Duration::from_secs(86_400);
    let start = UNIX_EPOCH;
    assert_eq!(
        renewal_window(start, start + day * 90, DEFAULT_RENEW_AT_LIFETIME_FRACTION),
        Some(start + day * 60)
    );
    assert_eq!(
        renewal_window(start, start + Duration::from_secs(100), 0.5),
        Some(start + Duration::from_secs(50))
    );
    assert_eq!(renewal_window(start + day, start, 0.5), None);
}
