//! Whether a Machine orders a certificate for one exact hostname now, from facts every holder
//! of the hostname's role agrees on and this Machine's own attempt record.
//!
//! Every holder may order, higher ranks first and later ranks as a bounded rescue. Nothing
//! claims a hostname, so two Machines with different views can both order. Each turn of
//! `ployzd`'s issuer reads the record from disk, calls [`begin`] and writes the record. Once an
//! order is due and nothing stops it before the authority, the issuer records it with
//! [`Attempts::start`] and writes the record again before its first request. The verify model
//! for ACME issuance calls the same functions.

use std::{
    collections::BTreeSet,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ployz_core::{
    CertificateFailureKind, CertificateHost, CertificatePolicy, IngressHost, IssuanceFailure,
    MachineId, issuance_backoff,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const RANK_DOMAIN: &[u8] = b"ployz-acme-rank-v1";

/// The rank delay's least step. It covers the 30 s a challenge may take to be served, so a
/// later rank does not start beside an earlier one that is still presenting.
const RANK_STEP: Duration = Duration::from_secs(30);

/// Most orders one Machine starts for one hostname in [`ATTEMPT_WINDOW`].
pub const ATTEMPT_BUDGET: usize = 3;
pub const ATTEMPT_WINDOW: Duration = Duration::from_secs(60 * 60);

/// One rank step under `policy`: at least [`RANK_STEP`] and the probe timeout.
#[must_use]
pub fn issuance_step(policy: &CertificatePolicy) -> Duration {
    RANK_STEP.max(policy.probe_timeout())
}

/// Instant `fraction` of the certificate's own lifetime has elapsed.
#[must_use]
pub fn renewal_window(
    not_before: SystemTime,
    not_after: SystemTime,
    fraction: f64,
) -> Option<SystemTime> {
    let lifetime = not_after.duration_since(not_before).ok()?;
    if lifetime.is_zero() {
        return None;
    }
    Some(later(not_before, lifetime.mul_f64(fraction)))
}

/// The name's role holders, first to order first. An exact hostname ranks as its
/// `CertificateHost`, so a manual wildcard ranks the same way. A holder ranks the same on every
/// Machine that knows the same holders, whatever it can reach, and the rank differs per
/// hostname so one Machine is not first for all of them. Peers fetch an offer in this order too.
#[must_use]
pub fn ranked(name: &CertificateHost, holders: &BTreeSet<MachineId>) -> Vec<MachineId> {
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

/// Validity of the certificate a Machine could serve for the hostname.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Validity {
    pub not_before: SystemTime,
    pub not_after: SystemTime,
}

impl Validity {
    #[must_use]
    pub fn usable(self, now: SystemTime) -> bool {
        self.not_before <= now && now < self.not_after
    }
}

/// What the caller holds for the hostname, read fresh.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Current {
    /// Not wanted here: the hostname is not desired, or this Machine no longer serves it.
    NotWanted,
    /// Wanted, with the validity of the best material this Machine can serve, if any.
    Wanted(Option<Validity>),
}

/// This Machine's own record of the orders it started for one hostname. Only the local issuer
/// writes it, and it holds no secret. These field names are the bytes on disk.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempts {
    /// When this Machine started wanting the hostname with nothing usable, in Unix seconds.
    first_wanted: Option<u64>,
    /// The latest order starts, at most [`ATTEMPT_BUDGET`].
    starts: Vec<u64>,
    /// Failures since the last success, refusals before an order included.
    failures: u32,
    last_failure: Option<u64>,
    /// The last of those failures, as [`CertificateFailureKind`] spells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<String>,
}

/// How an order that [`begin`] started ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Adopted,
    /// No longer owed part way: it counts toward the budget only, and a later need starts the
    /// rank delay again.
    Abandoned,
    /// The order failed, or the probe refused it before it started, which costs no start.
    Failed(IssuanceFailure),
}

impl Attempts {
    #[must_use]
    pub fn first_wanted(&self) -> Option<SystemTime> {
        self.first_wanted.map(time)
    }

    #[must_use]
    pub fn starts(&self) -> Vec<SystemTime> {
        self.starts.iter().copied().map(time).collect()
    }

    #[must_use]
    pub fn failures(&self) -> u32 {
        self.failures
    }

    #[must_use]
    pub fn last_failure(&self) -> Option<SystemTime> {
        self.last_failure.map(time)
    }

    /// What the last failure since the last success was.
    #[must_use]
    pub fn failure(&self) -> Option<IssuanceFailure> {
        self.failure
            .as_deref()
            .and_then(|kind| CertificateFailureKind::from(kind).issuance_failure())
    }

    pub fn settle(&mut self, outcome: Outcome, now: SystemTime) {
        match outcome {
            Outcome::Adopted => {
                self.failures = 0;
                self.last_failure = None;
                self.failure = None;
                self.first_wanted = None;
            }
            Outcome::Abandoned => self.unwanted(),
            Outcome::Failed(failure) => {
                self.failures = self.failures.saturating_add(1);
                self.last_failure = Some(seconds(now));
                self.failure = Some(CertificateFailureKind::from(failure).as_str().to_owned());
            }
        }
    }

    /// Nothing is owed: the hostname is not wanted here, or usable material serves it. A later
    /// need starts the rank delay again.
    pub fn unwanted(&mut self) {
        self.first_wanted = None;
    }

    /// Nothing usable is held from `now`, keeping an earlier note, so a restart never shortens
    /// a rescue.
    fn wanted(&mut self, now: SystemTime) {
        self.first_wanted.get_or_insert(seconds(now));
    }

    /// An order [`begin`] found due starts now. The caller writes the record before it contacts
    /// the authority, so a kill cannot hand the start back to the budget.
    pub fn start(&mut self, now: SystemTime) {
        self.starts.push(seconds(now));
        self.starts.sort_unstable();
        let excess = self.starts.len().saturating_sub(ATTEMPT_BUDGET);
        self.starts.drain(..excess);
    }
}

#[derive(Clone, Copy)]
pub struct Facts<'a> {
    pub host: &'a IngressHost,
    pub holders: &'a BTreeSet<MachineId>,
    pub me: &'a MachineId,
    pub held: Option<Validity>,
    pub attempts: &'a Attempts,
    pub now: SystemTime,
    pub policy: &'a CertificatePolicy,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Decision {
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Wait {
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
pub fn decide(facts: &Facts<'_>) -> Decision {
    turn(facts).unwrap_or_else(
        || match local_hold(facts.attempts, facts.now, facts.policy) {
            Some((until, why)) => Decision::Wait { until, why },
            None => Decision::Order,
        },
    )
}

/// What one pass of the issuer does before it contacts the authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Begin {
    NotWanted,
    Decided(Decision),
    /// An order is due. Nothing counts toward the budget until the caller calls
    /// [`Attempts::start`], so an order skipped before the authority costs none.
    Order,
}

/// Notes what `current` says in `attempts` and decides. The caller writes `attempts` whenever
/// it changed, so the rank delay runs from the first pass that wanted the hostname.
#[must_use]
pub fn begin(
    current: Current,
    attempts: &mut Attempts,
    host: &IngressHost,
    holders: &BTreeSet<MachineId>,
    me: &MachineId,
    now: SystemTime,
    policy: &CertificatePolicy,
) -> Begin {
    let Current::Wanted(held) = current else {
        attempts.unwanted();
        return Begin::NotWanted;
    };
    if !holders.contains(me) {
        attempts.unwanted();
        return Begin::Decided(Decision::NotHolder);
    }
    if held.is_some_and(|held| held.usable(now)) {
        attempts.unwanted();
    } else {
        attempts.wanted(now);
    }
    let decision = decide(&Facts {
        host,
        holders,
        me,
        held,
        attempts,
        now,
        policy,
    });
    if decision == Decision::Order {
        Begin::Order
    } else {
        Begin::Decided(decision)
    }
}

/// Whether an order this Machine started is still owed, from a fresh `current` read at
/// `facts.now`, which replaces `facts.held`. It is not once the hostname stops being wanted
/// here, or once material this Machine can serve arrived before its renewal turn. The rank
/// delay was met when the order started, so it does not count again.
#[must_use]
pub fn still_owed(current: Current, facts: &Facts<'_>) -> bool {
    match current {
        Current::NotWanted => false,
        Current::Wanted(held) => !matches!(
            turn(&Facts { held, ..*facts }),
            Some(Decision::Issued { .. } | Decision::NotHolder)
        ),
    }
}

/// The decision before this Machine's own holds, or `None` once its turn has come.
fn turn(facts: &Facts<'_>) -> Option<Decision> {
    let ranked = ranked(&CertificateHost::from(facts.host.clone()), facts.holders);
    let Some(rank) = ranked.iter().position(|holder| holder == facts.me) else {
        return Some(Decision::NotHolder);
    };
    let usable = facts.held.filter(|held| held.usable(facts.now));
    let turn = match usable {
        Some(held) => renewal_turn(held, rank, ranked.len(), facts.policy),
        None => order_turn(facts, rank),
    };
    (facts.now < turn).then_some(match usable {
        Some(_) => Decision::Issued { renew_due: turn },
        None => Decision::Wait {
            until: turn,
            why: Wait::Rank,
        },
    })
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

/// With nothing usable, each rank waits a step per rank from when this Machine started
/// wanting the hostname, or from expiry, whichever is later.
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

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn time(seconds: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap_or(UNIX_EPOCH)
}

#[cfg(test)]
mod tests;
