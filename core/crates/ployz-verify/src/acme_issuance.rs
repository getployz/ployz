//! Certificate orders for one exact hostname by two holders of its role, through the issuer's
//! own decisions in `ployz_decide::issuance`: each pass calls `begin` on the attempt record
//! the issuer keeps on disk, and an order it finds due calls `Attempts::start` and writes the
//! record before the order contacts the authority
//! (`Issuer::attempt` in core/crates/ployzd-core/src/certificates/issuer.rs), the order rechecks
//! `still_owed` before the authority validates and before it adopts (`order` and `validate` in
//! issuer/order.rs), withdraws exactly its own challenge, and `Attempts::settle` records the
//! outcome. A probe that refuses the hostname before the order starts is settled as a failure
//! with no start, so the record is the only backoff.
//!
//! Against that run the clock in 30 s ticks, orders that fail or a probe that refuses them, a
//! daemon killed mid-order, a
//! partition, offers of a peer's certificate that arrive late or never, and the hostname
//! leaving and coming back. Nothing here claims the hostname: both holders can order at once,
//! and the properties bound what that costs instead of forbidding it.
//!
//! Each property is stated from facts the model keeps itself, not from the record: when a
//! holder started wanting the hostname, every start and failure it made, and which challenges
//! it published. A `Mutation` changes one production input or step, and each test finds its
//! shortest failing trace.

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ployz_core::{
    CertificateHost, CertificatePolicy, IngressHost, IssuanceFailure, MachineId, Refusal,
    issuance_backoff,
};
use ployz_decide::issuance::{
    ATTEMPT_BUDGET, Attempts, Begin, Current, Facts, Outcome, Validity, begin, issuance_step,
    ranked, renewal_window, still_owed,
};
use stateright::{Model, Property};

use crate::harness::Narrated;

const HOST: &str = "app.example.com";
const TICK: Duration = Duration::from_secs(30);
/// Lifetime of a certificate the authority issues here, in ticks.
const LIFE: u32 = 12;

const STAGGER: &str = "a lower rank starts a first order only after its rank delay";
const RENEWAL_STAGGER: &str = "a renewal starts in the renewal window, rank 0 first";
const BUDGET: &str = "no Machine starts more orders than its budget, kills included";
const BACKOFF: &str = "no Machine starts an order inside the backoff of its recorded failures";
const RECHECK: &str = "the authority validates and a Machine adopts only while the order is owed";
const EXACT: &str = "an order's challenge is served until that order withdraws it";
const PROGRESS: &str = "a live holder serves a certificate before time runs out";
const OVERLAP: &str = "both holders present a challenge at once";
const YIELDED: &str = "a peer's certificate ends an order before validation or adoption";

/// One change to a production input or step, to show what the shipped code holds.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Mutation {
    /// Ranks only the holders this Machine can reach.
    ReachableHolders,
    /// Keeps `first_wanted` through a pass that found the hostname not wanted, as before this
    /// change.
    StaleTurn,
    /// Keeps `first_wanted` through an order abandoned because the hostname left, as before
    /// this change.
    AbandonKeepsTurn,
    /// Notes `first_wanted` afresh on every pass.
    RestampWanted,
    /// Writes the start only once the order settles.
    NoWriteAhead,
    /// Keeps the record in memory, so a kill loses it.
    MemoryRecord,
    /// Rechecks only that the hostname is still wanted.
    RoleOnlyGuard,
    /// Withdraws every challenge for the hostname rather than this order's own.
    WithdrawByHost,
    /// Leaves a probe's refusal off the record, as when the coordinator kept its own backoff.
    RefusalUnrecorded,
}

#[derive(Clone, Copy, Debug)]
struct AcmeIssuance {
    mutation: Option<Mutation>,
    /// The last tick.
    horizon: u8,
    kills: u8,
    /// Orders that fail and probes that refuse, together.
    fails: u8,
    /// Partitions, and the hostname leaving and coming back.
    turns: u8,
    /// Rank 0 never runs.
    first_down: bool,
    /// Both holders start serving one certificate whose renewal window opens at tick 1.
    renewal: bool,
    /// Checks `PROGRESS`, with each live Machine passing before the clock moves on.
    progress: bool,
}

impl AcmeIssuance {
    const fn fresh() -> Self {
        Self {
            mutation: None,
            horizon: 3,
            kills: 0,
            fails: 1,
            turns: 1,
            first_down: false,
            renewal: false,
            progress: false,
        }
    }

    const fn renewal() -> Self {
        Self {
            horizon: 5,
            kills: 0,
            fails: 0,
            renewal: true,
            ..Self::fresh()
        }
    }

    /// Rank 0 is down, and nothing else goes wrong.
    const fn rescue() -> Self {
        Self {
            horizon: 3,
            kills: 0,
            fails: 0,
            turns: 0,
            first_down: true,
            progress: true,
            ..Self::fresh()
        }
    }

    /// One Machine killed mid-order again and again, or failing.
    const fn crashes(kills: u8, fails: u8) -> Self {
        Self {
            horizon: 3,
            kills,
            fails,
            turns: 0,
            first_down: true,
            ..Self::fresh()
        }
    }

    const fn with(self, mutation: Mutation) -> Self {
        Self {
            mutation: Some(mutation),
            ..self
        }
    }

    fn is(self, mutation: Mutation) -> bool {
        self.mutation == Some(mutation)
    }
}

fn first(order: &[MachineId], rank: usize) -> MachineId {
    *order.get(rank).expect("two holders")
}

/// Facts every Machine computes alike.
struct World {
    host: IngressHost,
    /// By rank: index 0 is rank 0.
    ids: [MachineId; 2],
    holders: BTreeSet<MachineId>,
    policy: CertificatePolicy,
}

impl World {
    fn id(&self, who: usize) -> &MachineId {
        self.ids.get(who).expect("a holder")
    }
}

fn world() -> &'static World {
    static WORLD: std::sync::LazyLock<World> = std::sync::LazyLock::new(|| {
        let host = IngressHost::parse(HOST).expect("a hostname");
        let holders: BTreeSet<_> = ["a", "b"]
            .into_iter()
            .map(|seed| MachineId::parse(seed.repeat(32)).expect("a Machine id"))
            .collect();
        let order = ranked(&CertificateHost::from(host.clone()), &holders);
        World {
            ids: [first(&order, 0), first(&order, 1)],
            host,
            holders,
            policy: CertificatePolicy::built_in(None),
        }
    });
    &WORLD
}

fn at(tick: u8) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_000_000) + TICK * u32::from(tick)
}

fn issued_at(tick: u8) -> Validity {
    Validity {
        not_before: at(tick),
        not_after: at(tick) + TICK * LIFE,
    }
}

fn window(held: Validity) -> SystemTime {
    renewal_window(
        held.not_before,
        held.not_after,
        world().policy.renew_at_lifetime_fraction(),
    )
    .expect("a lifetime")
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Phase {
    Idle,
    /// Started and written, not yet presenting.
    Starting,
    Presenting(u8),
    Validated,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Node {
    /// The record on disk.
    record: Attempts,
    /// A started record not yet written, under `NoWriteAhead`.
    unwritten: Option<Attempts>,
    held: Option<Validity>,
    phase: Phase,
    orders: u8,
    /// When this Machine started wanting the hostname with nothing usable, by the model's
    /// account: from the start, or when the hostname came back after this Machine saw it gone.
    /// A flap no read of this Machine saw is no new need.
    want_since: Option<u8>,
    saw_unwanted: bool,
    starts: u8,
    /// Failures since the last adoption, and the tick of the last.
    failures: u32,
    failed_at: Option<u8>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct State {
    now: u8,
    nodes: [Node; 2],
    desired: bool,
    partitioned: bool,
    /// Challenges the proxies serve, as (rank, order).
    served: BTreeSet<(u8, u8)>,
    kills: u8,
    fails: u8,
    turns: u8,
    broke: Option<&'static str>,
    /// Both Machines were presenting at once.
    overlapped: bool,
    /// An order ended because a peer's certificate arrived.
    yielded: bool,
}

impl State {
    fn node(&self, who: usize) -> &Node {
        self.nodes.get(who).expect("a holder")
    }

    fn node_mut(&mut self, who: usize) -> &mut Node {
        self.nodes.get_mut(who).expect("a holder")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Tick,
    Pass(usize),
    Publish(usize),
    Validate(usize),
    Adopt(usize),
    Fail(usize),
    Kill(usize),
    /// The probe refuses an order that is due, before it starts.
    Refuse(usize),
    Offer(usize),
    Partition,
    Heal,
    Unwant,
    Rewant,
}

impl AcmeIssuance {
    fn live(self, who: usize) -> bool {
        !(self.first_down && who == 0)
    }

    fn current(state: &State, who: usize) -> Current {
        if state.desired {
            Current::Wanted(state.node(who).held)
        } else {
            Current::NotWanted
        }
    }

    fn holders(self, state: &State, who: usize) -> BTreeSet<MachineId> {
        if self.is(Mutation::ReachableHolders) && state.partitioned {
            BTreeSet::from([*world().id(who)])
        } else {
            world().holders.clone()
        }
    }

    /// One pass of `Issuer::attempt` up to the probe: the record it would write and whether
    /// an order is due.
    fn pass(self, state: &State, who: usize) -> (Attempts, bool) {
        let node = &state.node(who);
        let current = Self::current(state, who);
        let (holders, now) = (self.holders(state, who), at(state.now));
        let me = world().id(who);
        let begin = |current, record: &mut Attempts| {
            begin(
                current,
                record,
                &world().host,
                &holders,
                me,
                now,
                &world().policy,
            )
        };
        let mut record = node.record.clone();
        if self.is(Mutation::RestampWanted) {
            let _ = begin(Current::NotWanted, &mut record);
        }
        match begin(current, &mut record) {
            Begin::Order => (record, true),
            Begin::NotWanted if self.is(Mutation::StaleTurn) => (node.record.clone(), false),
            Begin::NotWanted | Begin::Decided(_) => (record, false),
        }
    }

    fn owed(self, state: &State, who: usize) -> bool {
        let current = Self::current(state, who);
        if self.is(Mutation::RoleOnlyGuard) {
            return current != Current::NotWanted;
        }
        let holders = self.holders(state, who);
        still_owed(
            current,
            &Facts {
                host: &world().host,
                holders: &holders,
                me: world().id(who),
                held: None,
                attempts: &state.node(who).record,
                now: at(state.now),
                policy: &world().policy,
            },
        )
    }

    /// The property a start made now breaks, if any.
    fn start_breaks(state: &State, who: usize) -> Option<&'static str> {
        let node = &state.node(who);
        let now = at(state.now);
        if usize::from(node.starts) >= ATTEMPT_BUDGET {
            return Some(BUDGET);
        }
        if let Some(failed) = node.failed_at {
            let backoff = issuance_backoff(
                node.failures,
                world().policy.backoff_base(),
                world().policy.backoff_cap(),
            );
            if now < at(failed) + backoff {
                return Some(BACKOFF);
            }
        }
        match node.held.filter(|held| held.usable(now)) {
            Some(held) => {
                (now < window(held) || (who > 0 && now == window(held))).then_some(RENEWAL_STAGGER)
            }
            None => {
                let since = [
                    node.want_since.map(at),
                    node.held.map(|held| held.not_after),
                ]
                .into_iter()
                .flatten()
                .max()?;
                let delay = issuance_step(&world().policy) * u32::try_from(who).unwrap_or(1);
                (now < since + delay).then_some(STAGGER)
            }
        }
    }

    /// The order is owed by the model's account: wanted, and not served by material that is
    /// not yet in its renewal window.
    fn owed_by_account(state: &State, who: usize) -> bool {
        let now = at(state.now);
        state.desired
            && !state
                .node(who)
                .held
                .is_some_and(|held| held.usable(now) && now < window(held))
    }

    fn settle(self, state: &mut State, who: usize, outcome: Outcome) {
        let (tick, desired) = (state.now, state.desired);
        let now = at(tick);
        let node = state.node_mut(who);
        if let Some(record) = node.unwritten.take() {
            node.record = record;
        }
        if !(outcome == Outcome::Abandoned && self.is(Mutation::AbandonKeepsTurn)) {
            node.record.settle(outcome, now);
        }
        node.saw_unwanted |= outcome == Outcome::Abandoned && !desired;
        node.phase = Phase::Idle;
        match outcome {
            Outcome::Adopted => {
                node.failures = 0;
                node.failed_at = None;
                node.want_since = None;
            }
            Outcome::Failed(_) => {
                node.failures += 1;
                node.failed_at = Some(tick);
            }
            Outcome::Abandoned => {}
        }
    }

    fn withdraw(self, state: &mut State, who: usize) {
        if let Phase::Presenting(order) = state.node(who).phase {
            if self.is(Mutation::WithdrawByHost) {
                state.served.clear();
            } else {
                state.served.remove(&(rank(who), order));
            }
        }
    }

    /// Time ran out, the hostname is wanted, no live holder serves a certificate, and none
    /// will order.
    fn stuck(self, state: &State) -> bool {
        let now = at(state.now);
        state.now == self.horizon
            && state.desired
            && (0..2).filter(|who| self.live(*who)).all(|who| {
                let node = &state.node(who);
                !node.held.is_some_and(|held| held.usable(now))
                    && node.phase == Phase::Idle
                    && !self.pass(state, who).1
            })
    }
}

fn rank(who: usize) -> u8 {
    u8::try_from(who).unwrap_or(u8::MAX)
}

impl Model for AcmeIssuance {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let held = self.renewal.then(|| Validity {
            not_before: at(0) - TICK * 7,
            not_after: at(0) + TICK * 5,
        });
        let node = Node {
            record: Attempts::default(),
            unwritten: None,
            held,
            phase: Phase::Idle,
            orders: 0,
            want_since: (!self.renewal).then_some(0),
            saw_unwanted: false,
            starts: 0,
            failures: 0,
            failed_at: None,
        };
        vec![State {
            now: 0,
            nodes: [node.clone(), node],
            desired: true,
            partitioned: false,
            served: BTreeSet::new(),
            kills: 0,
            fails: 0,
            turns: 0,
            broke: None,
            overlapped: false,
            yielded: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.broke.is_some() {
            return;
        }
        // Under `progress` the caller passes by each decision's time, so a pass that would
        // change something comes before the clock moves on.
        let due = |who: usize| {
            state.node(who).phase == Phase::Idle
                && self.next_state(state, Action::Pass(who)).is_some()
        };
        if state.now < self.horizon
            && !(self.progress && (0..2).any(|who| self.live(who) && due(who)))
        {
            actions.push(Action::Tick);
        }
        for who in (0..2).filter(|who| self.live(*who)) {
            let node = &state.node(who);
            match node.phase {
                Phase::Idle => {
                    actions.push(Action::Pass(who));
                    if state.fails < self.fails {
                        actions.push(Action::Refuse(who));
                    }
                }
                Phase::Starting => actions.push(Action::Publish(who)),
                Phase::Presenting(_) => actions.push(Action::Validate(who)),
                Phase::Validated => actions.push(Action::Adopt(who)),
            }
            if node.phase != Phase::Idle && state.fails < self.fails {
                actions.push(Action::Fail(who));
            }
            // A kill mid-order, or a restart between orders.
            if state.kills < self.kills {
                actions.push(Action::Kill(who));
            }
            if !state.partitioned {
                actions.push(Action::Offer(who));
            }
        }
        if state.turns < self.turns {
            actions.push(if state.partitioned {
                Action::Heal
            } else {
                Action::Partition
            });
            actions.push(if state.desired {
                Action::Unwant
            } else {
                Action::Rewant
            });
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Tick => next.now += 1,
            Action::Pass(who) => {
                let (mut record, orders) = self.pass(state, who);
                next.node_mut(who).saw_unwanted |= !state.desired;
                if orders {
                    record.start(at(state.now));
                    next.broke = Self::start_breaks(state, who);
                    let node = next.node_mut(who);
                    node.starts += 1;
                    node.orders += 1;
                    node.phase = Phase::Starting;
                    if self.is(Mutation::NoWriteAhead) {
                        node.unwritten = Some(record);
                        return Some(next);
                    }
                }
                next.node_mut(who).record = record;
            }
            Action::Publish(who) => {
                let order = next.node(who).orders;
                next.served.insert((rank(who), order));
                next.node_mut(who).phase = Phase::Presenting(order);
                next.overlapped |= matches!(next.node(1 - who).phase, Phase::Presenting(_));
            }
            Action::Validate(who) => {
                let Phase::Presenting(order) = state.node(who).phase else {
                    return None;
                };
                if !self.owed(state, who) {
                    next.yielded |= state.desired;
                    self.withdraw(&mut next, who);
                    self.settle(&mut next, who, Outcome::Abandoned);
                    return Some(next);
                }
                if !Self::owed_by_account(state, who) {
                    next.broke = Some(RECHECK);
                }
                let valid = state.served.contains(&(rank(who), order));
                self.withdraw(&mut next, who);
                if valid {
                    next.node_mut(who).phase = Phase::Validated;
                } else {
                    next.broke = next.broke.or(Some(EXACT));
                    self.settle(&mut next, who, Outcome::Failed(IssuanceFailure::Authority));
                }
            }
            Action::Adopt(who) => {
                if !self.owed(state, who) {
                    next.yielded |= state.desired;
                    self.settle(&mut next, who, Outcome::Abandoned);
                    return Some(next);
                }
                if !Self::owed_by_account(state, who) {
                    next.broke = Some(RECHECK);
                }
                next.node_mut(who).held = Some(issued_at(state.now));
                self.settle(&mut next, who, Outcome::Adopted);
            }
            Action::Fail(who) => {
                next.fails += 1;
                self.withdraw(&mut next, who);
                self.settle(&mut next, who, Outcome::Failed(IssuanceFailure::Authority));
            }
            Action::Refuse(who) => {
                let (record, true) = self.pass(state, who) else {
                    return None;
                };
                next.fails += 1;
                next.node_mut(who).saw_unwanted |= !state.desired;
                next.node_mut(who).record = record;
                let refused = Outcome::Failed(IssuanceFailure::Refused(Refusal::Unreachable));
                if self.is(Mutation::RefusalUnrecorded) {
                    let node = next.node_mut(who);
                    node.failures += 1;
                    node.failed_at = Some(state.now);
                } else {
                    self.settle(&mut next, who, refused);
                }
            }
            Action::Kill(who) => {
                next.kills += 1;
                let node = next.node_mut(who);
                node.phase = Phase::Idle;
                node.unwritten = None;
                if self.is(Mutation::MemoryRecord) {
                    node.record = Attempts::default();
                }
            }
            Action::Offer(from) => {
                let offered = state.node(from).held?;
                let to = next.node_mut(1 - from);
                if !offered.usable(at(state.now))
                    || to
                        .held
                        .is_some_and(|held| held.not_after >= offered.not_after)
                {
                    return None;
                }
                to.held = Some(offered);
                to.want_since = None;
            }
            Action::Partition => next.partitioned = true,
            Action::Heal => {
                next.partitioned = false;
                next.turns += 1;
            }
            Action::Unwant => next.desired = false,
            Action::Rewant => {
                next.desired = true;
                next.turns += 1;
                for node in &mut next.nodes {
                    if node.saw_unwanted {
                        node.want_since = Some(state.now);
                        node.saw_unwanted = false;
                    }
                }
            }
        }
        (next != *state).then_some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(STAGGER, |_, state: &State| state.broke != Some(STAGGER)),
            Property::always(RENEWAL_STAGGER, |_, state: &State| {
                state.broke != Some(RENEWAL_STAGGER)
            }),
            Property::always(BUDGET, |_, state: &State| state.broke != Some(BUDGET)),
            Property::always(BACKOFF, |_, state: &State| state.broke != Some(BACKOFF)),
            Property::always(RECHECK, |_, state: &State| state.broke != Some(RECHECK)),
            Property::always(EXACT, |_, state: &State| state.broke != Some(EXACT)),
        ];
        if self.progress {
            properties.push(Property::always(PROGRESS, |model: &Self, state: &State| {
                !model.stuck(state)
            }));
        }
        if !self.first_down {
            properties.push(Property::sometimes(OVERLAP, |_, state: &State| {
                state.overlapped
            }));
            properties.push(Property::sometimes(YIELDED, |_, state: &State| {
                state.yielded
            }));
        }
        properties
    }
}

impl Narrated for AcmeIssuance {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        let mut story = String::new();
        for (state, action) in path {
            let Some(action) = action else {
                let _ = write!(story, "ends: {}", state.broke.unwrap_or("nothing broken"));
                continue;
            };
            let who = |who: &usize| format!("rank {who}");
            let line = match action {
                Action::Tick => format!("tick {} -> {}", state.now, state.now + 1),
                Action::Pass(w) => format!(
                    "{} passes at tick {}: begin reads {:?} over record {:?}",
                    who(w),
                    state.now,
                    Self::current(state, *w),
                    state.node(*w).record
                ),
                Action::Publish(w) => format!("{} publishes its challenge", who(w)),
                Action::Validate(w) => format!(
                    "{} rechecks still_owed and asks the authority to validate; served {:?}",
                    who(w),
                    state.served
                ),
                Action::Adopt(w) => format!("{} rechecks and adopts", who(w)),
                Action::Fail(w) => format!("{}'s order fails and settles Failed", who(w)),
                Action::Refuse(w) => format!(
                    "{}'s probe refuses the due order at tick {}, before it starts",
                    who(w),
                    state.now
                ),
                Action::Kill(w) => format!(
                    "{}'s daemon is killed in {:?}",
                    who(w),
                    state.node(*w).phase
                ),
                Action::Offer(w) => format!("{} offers its certificate to its peer", who(w)),
                Action::Partition => "the holders are partitioned".to_owned(),
                Action::Heal => "the partition heals".to_owned(),
                Action::Unwant => "the hostname stops being wanted".to_owned(),
                Action::Rewant => "the hostname is wanted again".to_owned(),
            };
            let _ = writeln!(story, "{line}");
        }
        story
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker as _;

    use super::*;
    use crate::harness::{breaks, check};

    #[test]
    fn the_shipped_issuer_keeps_every_property() {
        for model in [
            AcmeIssuance::fresh(),
            AcmeIssuance::renewal(),
            AcmeIssuance::rescue(),
            AcmeIssuance::crashes(3, 0),
            AcmeIssuance::crashes(1, 2),
        ] {
            let checker = check(model);
            checker.assert_properties();
            println!("{model:?}: {} states", checker.unique_state_count());
        }
    }

    #[test]
    fn ranking_only_reachable_holders_orders_and_renews_beside_rank_0() {
        let partitioned = AcmeIssuance::fresh().with(Mutation::ReachableHolders);
        breaks(partitioned, STAGGER);
        breaks(
            AcmeIssuance::renewal().with(Mutation::ReachableHolders),
            RENEWAL_STAGGER,
        );
    }

    /// The bug this change fixes: a note kept while the hostname was not wanted let rank 1
    /// order at once beside rank 0 when it came back.
    #[test]
    fn a_turn_kept_while_unwanted_orders_beside_rank_0() {
        breaks(AcmeIssuance::fresh().with(Mutation::StaleTurn), STAGGER);
    }

    /// The second bug the model found: an order abandoned because the hostname left kept the
    /// note, so rank 1 ordered at once when it came back.
    #[test]
    fn a_turn_kept_through_an_abandoned_order_orders_beside_rank_0() {
        breaks(
            AcmeIssuance::fresh().with(Mutation::AbandonKeepsTurn),
            STAGGER,
        );
    }

    #[test]
    fn a_turn_noted_every_pass_never_rescues() {
        breaks(
            AcmeIssuance::rescue().with(Mutation::RestampWanted),
            PROGRESS,
        );
    }

    #[test]
    fn a_start_written_after_the_order_lets_kills_exceed_the_budget() {
        breaks(
            AcmeIssuance::crashes(3, 0).with(Mutation::NoWriteAhead),
            BUDGET,
        );
    }

    #[test]
    fn a_record_kept_in_memory_loses_the_backoff_to_a_kill() {
        breaks(
            AcmeIssuance::crashes(1, 2).with(Mutation::MemoryRecord),
            BACKOFF,
        );
    }

    /// The bug this change fixes: a refusal the record never held let the next pass order
    /// inside its backoff, after a restart or once a rank wait reset the coordinator's count.
    #[test]
    fn a_refusal_left_off_the_record_orders_inside_its_backoff() {
        breaks(
            AcmeIssuance::fresh().with(Mutation::RefusalUnrecorded),
            BACKOFF,
        );
    }

    #[test]
    fn a_recheck_of_the_role_alone_validates_over_a_peer_certificate() {
        breaks(AcmeIssuance::fresh().with(Mutation::RoleOnlyGuard), RECHECK);
    }

    #[test]
    fn withdrawing_by_hostname_fails_the_other_holder_s_order() {
        breaks(AcmeIssuance::fresh().with(Mutation::WithdrawByHost), EXACT);
    }
}
