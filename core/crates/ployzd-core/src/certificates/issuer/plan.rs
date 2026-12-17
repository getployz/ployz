//! Whether this Machine orders a certificate for one exact hostname now, from facts every
//! holder of the hostname's role agrees on and this Machine's own attempt record.

use std::{
    collections::BTreeSet,
    time::{Duration, SystemTime},
};

use ployz_core::{CertificateHost, CertificatePolicy, IngressHost, MachineId, issuance_backoff};
use ployz_decide::issuance::issuance_step;
use sha2::{Digest as _, Sha256};

use super::attempts::Attempts;
use crate::certificates::renewal_window;

const RANK_DOMAIN: &[u8] = b"ployz-acme-rank-v1";

/// Most orders one Machine starts for one hostname in [`ATTEMPT_WINDOW`].
pub(crate) const ATTEMPT_BUDGET: usize = 3;
pub(crate) const ATTEMPT_WINDOW: Duration = Duration::from_secs(60 * 60);

/// The name's role holders, first to order first. An exact hostname ranks as its
/// `CertificateHost`, so a manual wildcard ranks the same way. A holder ranks the same on every
/// Machine that knows the same holders, whatever it can reach, and the rank differs per
/// hostname so one Machine is not first for all of them. Peers fetch an offer in this
/// order too. Nothing here is a claim: two Machines with different views can both order.
#[must_use]
pub(crate) fn ranked(name: &CertificateHost, holders: &BTreeSet<MachineId>) -> Vec<MachineId> {
    let mut keyed: Vec<_> = holders
        .iter()
        .map(|holder| {
            let mut hash = Sha256::new();
            hash.update(RANK_DOMAIN);
            hash.update(name.as_str().as_bytes());
            hash.update([0]);
            hash.update(holder.as_str().as_bytes());
            (<[u8; 32]>::from(hash.finalize()), *holder)
        })
        .collect();
    keyed.sort();
    keyed.into_iter().map(|(_, holder)| holder).collect()
}

/// Validity of the certificate a Machine could serve for the hostname now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Validity {
    pub(crate) not_before: SystemTime,
    pub(crate) not_after: SystemTime,
}

pub(crate) struct Facts<'a> {
    pub(crate) host: &'a IngressHost,
    pub(crate) holders: &'a BTreeSet<MachineId>,
    pub(crate) me: &'a MachineId,
    pub(crate) held: Option<Validity>,
    pub(crate) attempts: &'a Attempts,
    pub(crate) now: SystemTime,
    pub(crate) policy: &'a CertificatePolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Decision {
    /// This Machine does not hold the hostname's role, so it never orders it.
    NotHolder,
    /// Usable material is held and this Machine's renewal turn starts at `renew_due`.
    Issued {
        renew_due: SystemTime,
    },
    Wait {
        until: SystemTime,
        why: Wait,
    },
    Order,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Wait {
    /// A higher-ranked holder has the turn.
    Rank,
    /// The last order failed, and its backoff has not passed.
    Backoff,
    /// [`ATTEMPT_BUDGET`] orders started in the last [`ATTEMPT_WINDOW`].
    Budget,
    /// The clock reads earlier than an order this Machine already started.
    ClockBehind,
}

#[must_use]
pub(crate) fn decide(facts: &Facts<'_>) -> Decision {
    let ranked = ranked(&CertificateHost::from(facts.host.clone()), facts.holders);
    let Some(rank) = ranked.iter().position(|holder| holder == facts.me) else {
        return Decision::NotHolder;
    };
    let usable = facts
        .held
        .filter(|held| held.not_before <= facts.now && facts.now < held.not_after);
    let turn = match usable {
        Some(held) => renewal_turn(held, rank, ranked.len(), facts.policy),
        None => order_turn(facts, rank),
    };
    if facts.now < turn {
        return match usable {
            Some(_) => Decision::Issued { renew_due: turn },
            None => Decision::Wait {
                until: turn,
                why: Wait::Rank,
            },
        };
    }
    match local_hold(facts.attempts, facts.now, facts.policy) {
        Some((until, why)) => Decision::Wait { until, why },
        None => Decision::Order,
    }
}

/// Rank 0 renews when the policy's share of the lifetime has passed. Each later rank takes a
/// share of what remains, so the last rescue still starts before expiry.
fn renewal_turn(
    held: Validity,
    rank: usize,
    holders: usize,
    policy: &CertificatePolicy,
) -> SystemTime {
    let Some(window) = renewal_window(
        held.not_before,
        held.not_after,
        policy.renew_at_lifetime_fraction(),
    ) else {
        return held.not_before;
    };
    let remaining = held.not_after.duration_since(window).unwrap_or_default();
    let share = remaining
        .checked_div(u32::try_from(holders.saturating_add(1)).unwrap_or(u32::MAX))
        .unwrap_or_default();
    later(window, share.saturating_mul(rank_u32(rank)))
}

/// With nothing usable, each rank waits a step per rank from when this Machine first wanted
/// the hostname, or from expiry, whichever is later.
fn order_turn(facts: &Facts<'_>, rank: usize) -> SystemTime {
    let from = [
        facts.attempts.first_wanted(),
        facts.held.map(|held| held.not_after),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(facts.now);
    later(
        from,
        issuance_step(facts.policy).saturating_mul(rank_u32(rank)),
    )
}

fn local_hold(
    attempts: &Attempts,
    now: SystemTime,
    policy: &CertificatePolicy,
) -> Option<(SystemTime, Wait)> {
    let starts = attempts.starts();
    if let Some(last) = starts.iter().max()
        && now < *last
    {
        return Some((*last, Wait::ClockBehind));
    }
    if let Some(failed) = attempts.last_failure() {
        let until = later(
            failed,
            issuance_backoff(
                attempts.failures(),
                policy.backoff_base(),
                policy.backoff_cap(),
            ),
        );
        if now < until {
            return Some((until, Wait::Backoff));
        }
    }
    let mut recent: Vec<_> = starts
        .iter()
        .copied()
        .filter(|start| now < later(*start, ATTEMPT_WINDOW))
        .collect();
    recent.sort_unstable_by(|a, b| b.cmp(a));
    recent
        .get(ATTEMPT_BUDGET - 1)
        .map(|oldest| (later(*oldest, ATTEMPT_WINDOW), Wait::Budget))
}

fn rank_u32(rank: usize) -> u32 {
    u32::try_from(rank).unwrap_or(u32::MAX)
}

fn later(time: SystemTime, by: Duration) -> SystemTime {
    time.checked_add(by).unwrap_or(time)
}
