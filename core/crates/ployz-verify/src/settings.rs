//! One Cluster setting kept as signed changes (`ployz_decide::settings`, which
//! waypost/setting.rs calls to admit, count and read them) on up to four Servers. Any change
//! ever signed may reach any live Server at any moment, alone or in a batch in either order,
//! any number of times or never, so delivery loses, reorders, delays and repeats.
//!
//! A Server may withdraw another, which then writes and receives nothing more. The
//! withdrawal commits, beside the Deny, the withdrawer's witness of every positive head it
//! counts whose author is the one leaving or has left (`witnesses` and `withdraw`), and each
//! other Server learns the Deny when it arrives, alone or beside changes. A Server keeps only
//! what it admitted, so a restart drops what waited, and a later offer is the retry. The
//! batch walk mirrors `accept_settings` in local_machine/directory.rs (vouch, fixpoint,
//! prune), a write `write_setting` in store.rs over `setting_next`, and a read `counted`
//! over `Counts::counts`.
//!
//! The bucket slice has no withdrawal. Its `Set(1)` is an approval from a Device that may
//! lose trust, learned by each Server when it arrives. Trust decides only whether an
//! approval counts when read, never whether it is admitted.
//!
//! Not modelled: the settings budget and the Directory's room (so a witness always fits),
//! witness parts, a removed Server that keeps writing, and removal by anything but a Deny.

use std::collections::BTreeSet;

use ployz_decide::settings::{self, Admission, Change};
use stateright::{Model, Property};

use crate::harness::Narrated;

const A: usize = 0;
const B: usize = 1;
const C: usize = 2;
const D: usize = 3;
const NAMES: [&str; 4] = ["A", "B", "C", "D"];

/// What a writer may set. In the bucket slice the number is the approving Device.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Pick {
    Set(u8),
    Clear,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Value {
    Pick(Pick),
    /// The withdrawal at this index of `State::withdrawals` took these changes as current.
    Witness {
        withdrawal: usize,
        settings: BTreeSet<usize>,
    },
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Fact {
    author: usize,
    generation: u64,
    after: BTreeSet<usize>,
    value: Value,
}

impl Fact {
    fn named(&self) -> Option<&BTreeSet<usize>> {
        match &self.value {
            Value::Witness { settings, .. } => Some(settings),
            Value::Pick(_) => None,
        }
    }

    fn witness(&self) -> bool {
        self.named().is_some()
    }

    fn pick(&self) -> Option<Pick> {
        match self.value {
            Value::Pick(pick) => Some(pick),
            Value::Witness { .. } => None,
        }
    }
}

impl Change for Fact {
    type Id = usize;
    type Value = Value;

    fn after(&self) -> &BTreeSet<usize> {
        &self.after
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn value(&self) -> &Value {
        &self.value
    }

    fn same_subject(&self, other: &Self) -> bool {
        self.witness() == other.witness()
    }

    fn clears(&self) -> bool {
        self.value == Value::Pick(Pick::Clear)
    }
}

/// A rule changed to show the properties catch it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Control {
    #[default]
    Shipped,
    /// A change is taken before the changes it replaces arrive.
    NoWait,
    /// A clear delivered again reads again, over what replaced it.
    StaleClear,
    /// Different heads settle on the highest generation, then author, as the name does.
    LatestWins,
    /// A departed author counts as active, so its widening enters on its own.
    DepartedWidens,
    /// A departed author may supply nothing, not even a clear, vouched or not.
    DepartedSilenced,
    /// A withdrawal commits no witness.
    NoWitness,
    /// A witness names only the target's changes, never one an earlier withdrawal witnessed.
    NoReattest,
    /// A departed author's own change vouches for itself and what it names.
    TentativeRoots,
    /// A departed author's change stays when the change that vouched for it waits.
    NoPrune,
    /// A witness keeps counting after its signer is removed.
    RemovedWitnessCounts,
    /// A change taken before its author's withdrawal stops counting there.
    NoEarly,
    /// A read skips heads that do not count and reads what they replaced.
    FallBack,
    /// A write over one equal head that does not count changes nothing, as `next` does.
    PlainNext,
    /// An approval counts whatever its Device's trust.
    TrustIgnored,
    /// An approval whose Device lost trust is refused, as before 864bbf1211.
    TrustAtAdmission,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Scenario {
    /// A and B write, C reads, and A may withdraw B.
    #[default]
    Original,
    /// B writes, A may withdraw B and C may withdraw A, in either order, and D reads and
    /// may restate.
    TwoRemovals,
    /// A and B publish approvals, C reads, and Device 1 may lose trust.
    Bucket,
}

impl Scenario {
    const fn servers(self) -> usize {
        match self {
            Self::Original | Self::Bucket => 3,
            Self::TwoRemovals => 4,
        }
    }

    const fn writers(self) -> &'static [usize] {
        match self {
            Self::Original | Self::Bucket => &[A, B],
            Self::TwoRemovals => &[B, D],
        }
    }

    const fn picks(self) -> &'static [Pick] {
        match self {
            Self::Original | Self::Bucket => &[Pick::Set(1), Pick::Set(2), Pick::Clear],
            Self::TwoRemovals => &[Pick::Set(1), Pick::Clear],
        }
    }

    /// Who may withdraw whom, each at most once.
    const fn withdrawals(self) -> &'static [(usize, usize)] {
        match self {
            Self::Original => &[(A, B)],
            Self::TwoRemovals => &[(A, B), (C, A)],
            Self::Bucket => &[],
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Settings {
    scenario: Scenario,
    /// How many settings may be signed. Witnesses are not counted.
    changes: usize,
    control: Control,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scenario: Scenario::Original,
            changes: 3,
            control: Control::Shipped,
        }
    }
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct Withdrawal {
    by: usize,
    target: usize,
    /// The withdrawer held every earlier withdrawal when it signed this one.
    informed: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    /// Every change and witness signed so far. Its index is its ID.
    signed: Vec<Fact>,
    /// Every Deny signed so far, in order.
    withdrawals: Vec<Withdrawal>,
    held: [BTreeSet<usize>; 4],
    /// The withdrawals the Server holds, by index.
    denies: [u8; 4],
    /// Changes the Server held before it held their author's Deny.
    early: [BTreeSet<usize>; 4],
    /// Device 1 lost trust.
    revoked: bool,
    /// The Server learned that Device 1 lost trust.
    distrusts: [bool; 4],
    /// Changes that waited at the Server for a change they replace.
    waited: [BTreeSet<usize>; 4],
    /// A clear `StaleClear` reads again.
    stale: [bool; 4],
    unvouched: bool,
    refused_supplied: bool,
    withdrawal_moved: bool,
    deny_moved: bool,
    silent_write: bool,
    widening_refused: bool,
    departed_clear: bool,
    delayed_clear: bool,
    retried: bool,
    batch_witness: bool,
    pruned: bool,
    with_descendant: bool,
    stale_witness: bool,
    restated: bool,
    untrusted_taken: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Write(usize, Pick),
    Withdraw {
        by: usize,
        target: usize,
    },
    /// Device 1 loses trust.
    Revoke,
    /// The changes and Denies in the masks, Device 1's loss of trust when `distrust`, and
    /// the changes walked from the newest when `reverse`.
    Offer {
        to: usize,
        changes: u8,
        denies: u8,
        distrust: bool,
        reverse: bool,
    },
}

type Read = Result<Option<Pick>, settings::Conflict>;

fn bits(mask: u8) -> impl Iterator<Item = usize> {
    (0..8).filter(move |bit| mask & (1 << bit) != 0)
}

impl State {
    fn live(&self, server: usize) -> bool {
        self.withdrawals.iter().all(|w| w.target != server)
    }

    fn removed(&self, server: usize, author: usize) -> bool {
        bits(self.denies[server]).any(|k| self.withdrawals[k].target == author)
    }

    fn settings_signed(&self) -> usize {
        self.signed.iter().filter(|f| !f.witness()).count()
    }

    fn heads(&self, server: usize) -> Vec<(&usize, &Fact)> {
        settings::heads(
            self.held[server].iter().map(|id| (id, &self.signed[*id])),
            |f| !f.witness(),
        )
    }

    /// Every change `id` replaces, directly or through others.
    fn ancestors(&self, id: usize) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        let mut next: Vec<usize> = self.signed[id].after.iter().copied().collect();
        while let Some(prior) = next.pop() {
            if found.insert(prior) {
                next.extend(self.signed[prior].after.iter().copied());
            }
        }
        found
    }

    /// The held settings no held change replaces, by every change ever signed.
    fn frontier(&self, server: usize) -> BTreeSet<usize> {
        let held: BTreeSet<usize> = self.held[server]
            .iter()
            .copied()
            .filter(|id| !self.signed[*id].witness())
            .collect();
        let replaced: BTreeSet<usize> = held.iter().flat_map(|id| self.ancestors(*id)).collect();
        held.difference(&replaced).copied().collect()
    }

    /// The witnesses the Server holds whose signer it counts as active.
    fn witnesses(&self, server: usize) -> impl Iterator<Item = &Fact> {
        self.held[server]
            .iter()
            .map(|id| &self.signed[*id])
            .filter(move |f| f.witness() && !self.removed(server, f.author))
    }

    fn witnessed(&self, server: usize, id: usize) -> bool {
        self.witnesses(server)
            .any(|w| w.named().is_some_and(|named| named.contains(&id)))
    }

    /// Spec: a held departed author's positive change taken after its Deny is named, at
    /// most through other held changes, by a held change that is not one or by an active
    /// Member's witness.
    fn vouched_by_spec(&self, server: usize, id: usize) -> bool {
        self.held[server].iter().any(|root| {
            let fact = &self.signed[*root];
            match fact.named() {
                Some(named) => {
                    !self.removed(server, fact.author)
                        && named
                            .iter()
                            .any(|n| *n == id || self.ancestors(*n).contains(&id))
                }
                None => {
                    !self.tentative_by_spec(server, *root) && self.ancestors(*root).contains(&id)
                }
            }
        })
    }

    fn tentative_by_spec(&self, server: usize, id: usize) -> bool {
        let fact = &self.signed[id];
        !fact.witness()
            && !fact.clears()
            && self.removed(server, fact.author)
            && !self.early[server].contains(&id)
    }
}

impl Settings {
    fn active(self, state: &State, server: usize, author: usize) -> bool {
        !state.removed(server, author) || self.control == Control::DepartedWidens
    }

    /// `LocalMachineRecord::tentative`.
    fn tentative(self, state: &State, server: usize, fact: &Fact) -> bool {
        !self.active(state, server, fact.author) && !fact.clears() && !fact.witness()
    }

    /// `Counts::counts`.
    fn counts(self, state: &State, server: usize, id: usize, fact: &Fact) -> bool {
        let witnessed = state.held[server].iter().any(|w| {
            let w = &state.signed[*w];
            (self.control == Control::RemovedWitnessCounts || !state.removed(server, w.author))
                && w.named().is_some_and(|named| named.contains(&id))
        });
        let standing = fact.clears()
            || !state.removed(server, fact.author)
            || (self.control != Control::NoEarly && state.early[server].contains(&id))
            || witnessed;
        let trusted = self.control == Control::TrustIgnored
            || !(self.scenario == Scenario::Bucket
                && fact.pick() == Some(Pick::Set(1))
                && state.distrusts[server]);
        standing && trusted
    }

    fn read(self, state: &State, server: usize) -> Read {
        let heads = state.heads(server);
        let pick = |value: Option<&Value>| {
            value.map(|value| match value {
                Value::Pick(pick) => *pick,
                Value::Witness { .. } => unreachable!("a read takes no witness"),
            })
        };
        match self.control {
            Control::StaleClear if state.stale[server] => Ok(Some(Pick::Clear)),
            Control::LatestWins => Ok(heads
                .iter()
                .max_by_key(|(id, f)| (f.generation, f.author, **id))
                .and_then(|(_, f)| f.pick())),
            Control::FallBack => {
                let counted = settings::heads(
                    state.held[server]
                        .iter()
                        .map(|id| (id, &state.signed[*id]))
                        .filter(|(id, f)| self.counts(state, server, **id, f)),
                    |f| !f.witness(),
                );
                settings::settled(&counted).map(pick)
            }
            _ => settings::counted(&heads, |id, f| self.counts(state, server, *id, f)).map(pick),
        }
    }

    /// `admit_setting` against `history`, the held changes and those this batch took.
    fn admit(
        self,
        state: &State,
        server: usize,
        history: &BTreeSet<usize>,
        id: usize,
        vouched: bool,
    ) -> Admission {
        let fact = &state.signed[id];
        // A clear is a root, so it vouches for itself here and `departed` never decides it.
        let silenced =
            self.control == Control::DepartedSilenced && state.removed(server, fact.author);
        let active =
            self.active(state, server, fact.author) || (vouched && !fact.witness() && !silenced);
        let departed =
            || state.removed(server, fact.author) && self.control != Control::DepartedSilenced;
        let priors = fact.after.iter().map(|prior| {
            (self.control == Control::NoWait || history.contains(prior))
                .then(|| &state.signed[*prior])
        });
        let admission = settings::admit(fact, active, departed, priors);
        if admission != Admission::Accept {
            return admission;
        }
        let valid = match &fact.value {
            Value::Witness { withdrawal, .. } => {
                state.denies[server] & (1 << withdrawal) != 0
                    && state.withdrawals[*withdrawal].by == fact.author
            }
            Value::Pick(pick) => {
                !(self.control == Control::TrustAtAdmission
                    && self.scenario == Scenario::Bucket
                    && *pick == Pick::Set(1)
                    && state.distrusts[server])
            }
        };
        if valid {
            Admission::Accept
        } else {
            Admission::Refuse
        }
    }

    /// `LocalMachineRecord::vouched`: the changes the roots name, through `known`.
    fn vouched(
        self,
        state: &State,
        server: usize,
        known: &BTreeSet<usize>,
        candidates: &[usize],
    ) -> BTreeSet<usize> {
        let roots = candidates
            .iter()
            .filter(|id| {
                let fact = &state.signed[**id];
                !fact.witness()
                    && (self.control == Control::TentativeRoots
                        || !self.tentative(state, server, fact))
            })
            .chain(
                known
                    .iter()
                    .map(|id| &state.signed[*id])
                    .filter(|f| self.active(state, server, f.author))
                    .filter_map(Fact::named)
                    .flatten(),
            );
        settings::vouched(roots, |id| known.contains(id).then(|| &state.signed[*id]))
    }

    fn offer(
        self,
        state: &mut State,
        to: usize,
        changes: u8,
        denies: u8,
        distrust: bool,
        reverse: bool,
    ) {
        let before = self.read(state, to);
        let learned = denies & !state.denies[to];
        for k in bits(learned) {
            let target = state.withdrawals[k].target;
            let early: Vec<usize> = state.held[to]
                .iter()
                .copied()
                .filter(|id| state.signed[*id].author == target)
                .collect();
            state.early[to].extend(early);
        }
        state.denies[to] |= denies;
        state.distrusts[to] |= distrust;
        let mut pending: Vec<usize> = bits(changes).collect();
        if reverse {
            pending.reverse();
        }
        for id in &pending {
            if state.held[to].contains(id) {
                state.stale[to] |=
                    self.control == Control::StaleClear && state.signed[*id].clears();
            }
        }
        pending.retain(|id| !state.held[to].contains(id));
        if pending.is_empty() {
            let witnessed_by_removed = bits(learned).any(|k| {
                let target = state.withdrawals[k].target;
                state.held[to]
                    .iter()
                    .any(|id| state.signed[*id].witness() && state.signed[*id].author == target)
            });
            state.deny_moved |=
                learned != 0 && !witnessed_by_removed && self.read(state, to) != before;
            return;
        }
        let known: BTreeSet<usize> = state.held[to].iter().chain(&pending).copied().collect();
        let vouched = self.vouched(state, to, &known, &pending);
        let mut history = state.held[to].clone();
        let mut taken = Vec::new();
        loop {
            let mut progressed = false;
            let mut waiting = Vec::new();
            for id in pending {
                let fact = &state.signed[id];
                match self.admit(state, to, &history, id, vouched.contains(&id)) {
                    Admission::Wait => {
                        state.waited[to].insert(id);
                        waiting.push(id);
                    }
                    Admission::Refuse if fact.witness() => {
                        state.stale_witness |= state.removed(to, fact.author);
                    }
                    Admission::Refuse if state.removed(to, fact.author) && !fact.clears() => {
                        state.widening_refused = true;
                    }
                    Admission::Refuse => state.refused_supplied = true,
                    Admission::Accept => {
                        history.insert(id);
                        taken.push(id);
                        progressed = true;
                    }
                }
            }
            pending = waiting;
            if !progressed || pending.is_empty() {
                break;
            }
        }
        let roots: Vec<usize> = taken.clone();
        let kept = self.vouched(state, to, &history, &roots);
        let accepted: Vec<usize> = taken
            .iter()
            .copied()
            .filter(|id| {
                self.control == Control::NoPrune
                    || !self.tentative(state, to, &state.signed[*id])
                    || kept.contains(id)
            })
            .collect();
        state.pruned |= accepted.len() < taken.len();
        for id in &accepted {
            let fact = state.signed[*id].clone();
            let gone = state.removed(to, fact.author);
            state.held[to].insert(*id);
            state.stale[to] = false;
            state.departed_clear |= gone && fact.clears();
            state.delayed_clear |=
                fact.clears() && state.signed.iter().any(|later| later.after.contains(id));
            state.retried |= state.waited[to].contains(id);
            state.untrusted_taken |= self.scenario == Scenario::Bucket
                && fact.pick() == Some(Pick::Set(1))
                && state.distrusts[to];
            if let Some(named) = fact.named() {
                state.batch_witness |= reverse
                    && learned & (1 << named_withdrawal(&fact)) != 0
                    && named.iter().any(|n| accepted.contains(n));
            }
        }
        for id in &accepted {
            if state.tentative_by_spec(to, *id) {
                let witnessed = state.witnessed(to, *id);
                state.unvouched |= !state.vouched_by_spec(to, *id);
                state.with_descendant |= !witnessed && state.vouched_by_spec(to, *id);
            }
        }
    }

    /// What `server` holds and reads once it is offered every fact, as a fresh joiner when
    /// `fresh`.
    fn delivered(self, state: &State, server: usize, fresh: bool) -> State {
        let mut next = state.clone();
        if fresh {
            next.held[server].clear();
            next.early[server].clear();
            next.denies[server] = 0;
            next.distrusts[server] = false;
        }
        let changes = u8::try_from((1u16 << state.signed.len()) - 1).expect("at most 8 facts");
        let denies = u8::try_from((1u16 << state.withdrawals.len()) - 1).expect("few Denies");
        for _ in 0..3 {
            self.offer(&mut next, server, changes, denies, state.revoked, false);
        }
        next
    }

    /// The joiner reads what the last withdrawer reads once both hold every fact.
    fn joiner_agrees(self, state: &State) -> bool {
        let Some(last) = state.withdrawals.last() else {
            return true;
        };
        if !state.live(last.by) || !state.withdrawals.iter().all(|w| w.informed) {
            return true;
        }
        let joiner = last.target;
        let survivor = self.delivered(state, last.by, false);
        let fresh = self.delivered(state, joiner, true);
        self.read(&survivor, last.by) == self.read(&fresh, joiner)
    }

    /// A Server offered every approval reads the heads of all of them when they all count.
    fn delivery_settles(self, state: &State) -> bool {
        (0..self.scenario.servers())
            .filter(|s| state.live(*s))
            .all(|server| {
                let full = self.delivered(state, server, false);
                let all: BTreeSet<usize> = (0..state.signed.len()).collect();
                let replaced: BTreeSet<usize> =
                    all.iter().flat_map(|id| state.ancestors(*id)).collect();
                let tips: Vec<usize> = all.difference(&replaced).copied().collect();
                let values: BTreeSet<Option<Pick>> =
                    tips.iter().map(|id| state.signed[*id].pick()).collect();
                let counted = tips
                    .iter()
                    .all(|id| self.counts(&full, server, *id, &state.signed[*id]));
                match values.into_iter().collect::<Vec<_>>().as_slice() {
                    [] => self.read(&full, server) == Ok(None),
                    [only] if counted => self.read(&full, server) == Ok(*only),
                    _ => true,
                }
            })
    }
}

fn named_withdrawal(fact: &Fact) -> usize {
    match fact.value {
        Value::Witness { withdrawal, .. } => withdrawal,
        Value::Pick(_) => unreachable!("only a witness names a withdrawal"),
    }
}

impl Model for Settings {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let scenario = self.scenario;
        if state.settings_signed() < self.changes {
            for &server in scenario.writers() {
                if !state.live(server) {
                    continue;
                }
                for &pick in scenario.picks() {
                    // A Device that lost trust approves nothing new.
                    if scenario != Scenario::Bucket || pick != Pick::Set(1) || !state.revoked {
                        actions.push(Action::Write(server, pick));
                    }
                }
            }
        }
        for &(by, target) in scenario.withdrawals() {
            if state.live(by)
                && state.live(target)
                && state.withdrawals.iter().all(|w| w.target != target)
            {
                actions.push(Action::Withdraw { by, target });
            }
        }
        if scenario == Scenario::Bucket && !state.revoked {
            actions.push(Action::Revoke);
        }
        let all = u8::try_from((1u16 << state.signed.len()) - 1).expect("at most 8 facts");
        let issued = u8::try_from((1u16 << state.withdrawals.len()) - 1).expect("few Denies");
        for to in 0..scenario.servers() {
            if !state.live(to) {
                continue;
            }
            let unknown = issued & !state.denies[to];
            let distrusts: &[bool] = if state.revoked && !state.distrusts[to] {
                &[false, true]
            } else {
                &[false]
            };
            for denies in (0..=unknown).filter(|d| d & !unknown == 0) {
                for &distrust in distrusts {
                    let first = u8::from(denies == 0 && !distrust);
                    for changes in first..=all {
                        let orders: &[bool] = if changes.count_ones() > 1 {
                            &[false, true]
                        } else {
                            &[false]
                        };
                        for &reverse in orders {
                            actions.push(Action::Offer {
                                to,
                                changes,
                                denies,
                                distrust,
                                reverse,
                            });
                        }
                    }
                }
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Write(server, pick) => {
                let value = Value::Pick(pick);
                let heads = state.heads(server);
                let planned = if self.control == Control::PlainNext {
                    settings::next(&heads, &value)
                } else {
                    settings::next_counted(&heads, &value, |id, f| {
                        self.counts(state, server, *id, f)
                    })
                };
                let Some((generation, after)) = planned else {
                    if self.read(state, server) == Ok(Some(pick)) {
                        return None;
                    }
                    next.silent_write = true;
                    return Some(next);
                };
                next.restated |= matches!(heads.as_slice(), [(_, only)] if only.value == value);
                let id = next.signed.len();
                next.signed.push(Fact {
                    author: server,
                    generation,
                    after,
                    value,
                });
                // write_setting signs only what its own Server admits.
                if self.admit(&next, server, &state.held[server], id, false) != Admission::Accept {
                    return None;
                }
                next.held[server].insert(id);
                next.stale[server] = false;
            }
            Action::Withdraw { by, target } => {
                let before = self.read(state, by);
                let k = state.withdrawals.len();
                let issued = u8::try_from((1u16 << k) - 1).expect("few Denies");
                let current: BTreeSet<usize> = state
                    .heads(by)
                    .into_iter()
                    .filter(|(id, f)| {
                        !f.clears()
                            && (f.author == target
                                || (self.control != Control::NoReattest
                                    && state.removed(by, f.author)))
                            && self.counts(state, by, **id, f)
                    })
                    .map(|(id, _)| *id)
                    .collect();
                next.withdrawals.push(Withdrawal {
                    by,
                    target,
                    informed: state.denies[by] & issued == issued,
                });
                let early: Vec<usize> = state.held[by]
                    .iter()
                    .copied()
                    .filter(|id| state.signed[*id].author == target)
                    .collect();
                next.early[by].extend(early);
                next.denies[by] |= 1 << k;
                if !current.is_empty() && self.control != Control::NoWitness {
                    let id = next.signed.len();
                    next.signed.push(Fact {
                        author: by,
                        generation: 1,
                        after: BTreeSet::new(),
                        value: Value::Witness {
                            withdrawal: k,
                            settings: current,
                        },
                    });
                    next.held[by].insert(id);
                }
                next.withdrawal_moved |= self.read(&next, by) != before;
            }
            Action::Revoke => next.revoked = true,
            Action::Offer {
                to,
                changes,
                denies,
                distrust,
                reverse,
            } => self.offer(&mut next, to, changes, denies, distrust, reverse),
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(
                "a Server holds every change a held change replaces",
                |_, state: &State| {
                    state.held.iter().all(|held| {
                        held.iter()
                            .all(|id| state.signed[*id].after.is_subset(held))
                    })
                },
            ),
            Property::always(
                "a Server reads only changes nothing it holds replaces",
                |model: &Self, state: &State| {
                    live(model, state).all(|server| {
                        let frontier = state.frontier(server);
                        match model.read(state, server) {
                            Ok(None) => frontier.is_empty(),
                            Ok(Some(pick)) => {
                                !frontier.is_empty()
                                    && frontier
                                        .iter()
                                        .all(|id| state.signed[*id].pick() == Some(pick))
                            }
                            Err(settings::Conflict) => true,
                        }
                    })
                },
            ),
            Property::always(
                "different concurrent heads block until a write names them all",
                |model: &Self, state: &State| {
                    live(model, state).all(|server| {
                        let values: BTreeSet<_> = state
                            .frontier(server)
                            .iter()
                            .map(|id| state.signed[*id].pick())
                            .collect();
                        values.len() < 2 || model.read(state, server).is_err()
                    })
                },
            ),
            Property::always(
                "a Server takes a widening change from an author it saw leave only as history of a change that counts",
                |_, state: &State| !state.unvouched,
            ),
            Property::always(
                "a Server refuses no change its author may still supply",
                |_, state: &State| !state.refused_supplied,
            ),
            Property::always(
                "no Server reads a departed author's change it took after the Deny unless an active Member witnessed it",
                |model: &Self, state: &State| {
                    live(model, state).all(|server| {
                        !matches!(model.read(state, server), Ok(Some(_)))
                            || state.heads(server).iter().all(|(id, _)| {
                                !state.tentative_by_spec(server, **id)
                                    || state.witnessed(server, **id)
                            })
                    })
                },
            ),
            Property::always(
                "a Server's own withdrawal leaves its read unchanged",
                |_, state: &State| !state.withdrawal_moved,
            ),
            Property::always(
                "a Deny alone changes no read unless its target witnessed what the read rests on",
                |_, state: &State| !state.deny_moved,
            ),
            Property::always(
                "a write leaves its Server reading what it wrote",
                |_, state: &State| !state.silent_write,
            ),
            Property::always(
                "a joiner reads what the last withdrawer reads once both hold every fact",
                |model: &Self, state: &State| model.joiner_agrees(state),
            ),
            Property::sometimes("a change waits for one it replaces", |_, state: &State| {
                state.waited.iter().any(|waited| !waited.is_empty())
            }),
            Property::sometimes(
                "a change that waited is taken on a later offer",
                |_, state: &State| state.retried,
            ),
            Property::sometimes(
                "a clear arrives after a change replacing it was signed",
                |_, state: &State| state.delayed_clear,
            ),
            Property::sometimes(
                "a held clear defeats an older offer",
                |model: &Self, state: &State| {
                    live(model, state).any(|server| {
                        model.read(state, server) == Ok(Some(Pick::Clear))
                            && state.held[server].iter().any(|id| {
                                state.signed[*id].pick().is_some_and(|p| p != Pick::Clear)
                            })
                    })
                },
            ),
            Property::sometimes("different heads block", |model: &Self, state: &State| {
                live(model, state).any(|server| {
                    let values: BTreeSet<_> = state
                        .frontier(server)
                        .iter()
                        .map(|id| state.signed[*id].pick())
                        .collect();
                    values.len() > 1 && model.read(state, server).is_err()
                })
            }),
        ];
        if self.changes > 2 {
            properties.push(Property::sometimes(
                "a write naming different heads settles them",
                |model: &Self, state: &State| {
                    live(model, state).any(|server| {
                        model.read(state, server).is_ok()
                            && state.held[server].iter().any(|id| {
                                let after = &state.signed[*id].after;
                                let values: BTreeSet<_> =
                                    after.iter().map(|p| state.signed[*p].pick()).collect();
                                values.len() > 1
                            })
                    })
                },
            ));
        }
        let withdrawals = [
            Property::sometimes(
                "a departed author's held setting still reads",
                |model: &Self, state: &State| {
                    live(model, state).any(|server| {
                        matches!(model.read(state, server), Ok(Some(Pick::Set(_))))
                            && state
                                .heads(server)
                                .iter()
                                .all(|(_, f)| state.removed(server, f.author))
                    })
                },
            ),
            Property::sometimes(
                "a departed author's unseen clear is taken on its withdrawal",
                |_, state: &State| state.departed_clear,
            ),
            Property::sometimes(
                "a departed author's unseen widening is refused",
                |_, state: &State| state.widening_refused,
            ),
            Property::sometimes(
                "a Server reads a departed author's change it took after the Deny through a witness",
                |model: &Self, state: &State| {
                    live(model, state).any(|server| {
                        matches!(model.read(state, server), Ok(Some(Pick::Set(_))))
                            && state
                                .heads(server)
                                .iter()
                                .all(|(id, _)| state.tentative_by_spec(server, **id))
                    })
                },
            ),
            Property::sometimes(
                "a witness, its Deny and a change it names are taken in one batch walked newest first",
                |_, state: &State| state.batch_witness,
            ),
            Property::sometimes(
                "a departed author's change leaves the batch when its descendant waits",
                |_, state: &State| state.pruned,
            ),
            Property::sometimes(
                "a departed author's unwitnessed change enters with a descendant that counts",
                |_, state: &State| state.with_descendant,
            ),
            Property::sometimes(
                "a departed author's clear replaces a witnessed change",
                |model: &Self, state: &State| {
                    live(model, state).any(|server| {
                        model.read(state, server) == Ok(Some(Pick::Clear))
                            && state.heads(server).iter().all(|(id, f)| {
                                state.removed(server, f.author)
                                    && state
                                        .ancestors(**id)
                                        .iter()
                                        .any(|prior| state.witnessed(server, *prior))
                            })
                    })
                },
            ),
        ];
        let two_removals = [
            Property::sometimes(
                "a head that no longer counts blocks its Server's read",
                |model: &Self, state: &State| {
                    live(model, state).any(|server| {
                        let values: BTreeSet<_> = state
                            .frontier(server)
                            .iter()
                            .map(|id| state.signed[*id].pick())
                            .collect();
                        values.len() == 1 && model.read(state, server).is_err()
                    })
                },
            ),
            Property::sometimes(
                "a Server reads a change through a second withdrawer's witness",
                |model: &Self, state: &State| {
                    live(model, state).any(|server| {
                        matches!(model.read(state, server), Ok(Some(Pick::Set(_))))
                            && state.heads(server).iter().all(|(id, f)| {
                                state.tentative_by_spec(server, **id)
                                    && state.witnesses(server).any(|w| {
                                        w.named().is_some_and(|n| n.contains(*id))
                                            && state.withdrawals[named_withdrawal(w)].target
                                                != f.author
                                    })
                            })
                    })
                },
            ),
            Property::sometimes(
                "a removed signer's witness is refused",
                |_, state: &State| state.stale_witness,
            ),
            Property::sometimes(
                "a write restates a value over a head that no longer counts",
                |_, state: &State| state.restated,
            ),
        ];
        let bucket = [
            Property::always(
                "no Server reads an approval from a Device it no longer trusts",
                |model: &Self, state: &State| {
                    live(model, state).all(|server| {
                        !state.distrusts[server]
                            || model.read(state, server) != Ok(Some(Pick::Set(1)))
                    })
                },
            ),
            Property::always(
                "a Server offered every approval reads their heads when they all count",
                |model: &Self, state: &State| model.delivery_settles(state),
            ),
            Property::sometimes(
                "a writer reads a conflict once its approving Device leaves",
                |model: &Self, state: &State| {
                    [A, B].into_iter().any(|server| {
                        state.distrusts[server]
                            && model.read(state, server).is_err()
                            && state.heads(server).iter().any(|(id, f)| {
                                f.author == server
                                    && state.signed[**id].pick() == Some(Pick::Set(1))
                            })
                    })
                },
            ),
            Property::sometimes(
                "a trusted approval replaces one whose Device left",
                |model: &Self, state: &State| {
                    live(model, state).any(|server| {
                        state.distrusts[server]
                            && model.read(state, server) == Ok(Some(Pick::Set(2)))
                            && state.held[server]
                                .iter()
                                .any(|id| state.signed[*id].pick() == Some(Pick::Set(1)))
                    })
                },
            ),
            Property::sometimes(
                "an approval is taken after its Device left",
                |_, state: &State| state.untrusted_taken,
            ),
        ];
        match self.scenario {
            Scenario::Original => properties.extend(withdrawals),
            Scenario::TwoRemovals => properties.extend(withdrawals.into_iter().chain(two_removals)),
            Scenario::Bucket => properties.extend(bucket),
        }
        properties
    }
}

fn live<'a>(model: &Settings, state: &'a State) -> impl Iterator<Item = usize> + use<'a> {
    (0..model.scenario.servers()).filter(|s| state.live(*s))
}

impl Narrated for Settings {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.windows(2)
            .filter_map(|step| {
                let [(_, Some(action)), (after, _)] = step else {
                    return None;
                };
                let reads: Vec<String> = live(self, after)
                    .map(|s| format!("{} {:?}", NAMES[s], self.read(after, s)))
                    .collect();
                let what = match *action {
                    Action::Write(server, pick) => match after.signed.last() {
                        Some(fact) if fact.author == server && fact.value == Value::Pick(pick) => {
                            format!(
                                "{} writes #{} {pick:?} gen {} after {:?}",
                                NAMES[server],
                                after.signed.len() - 1,
                                fact.generation,
                                fact.after
                            )
                        }
                        _ => format!("{} writes {pick:?}, which changes nothing", NAMES[server]),
                    },
                    Action::Withdraw { by, target } => {
                        let witness = after
                            .signed
                            .last()
                            .filter(|f| f.author == by && f.witness())
                            .map(|f| {
                                format!(
                                    " with witness #{} of {:?}",
                                    after.signed.len() - 1,
                                    f.named()
                                )
                            })
                            .unwrap_or_default();
                        format!("{} withdraws {}{witness}", NAMES[by], NAMES[target])
                    }
                    Action::Revoke => "Device 1 loses trust".to_owned(),
                    Action::Offer {
                        to,
                        changes,
                        denies,
                        distrust,
                        reverse,
                    } => {
                        let mut ids: Vec<usize> = bits(changes).collect();
                        if reverse {
                            ids.reverse();
                        }
                        let denied: Vec<&str> = bits(denies)
                            .map(|k| NAMES[after.withdrawals[k].target])
                            .collect();
                        let with = if denied.is_empty() {
                            String::new()
                        } else {
                            format!(" with the Deny of {denied:?}")
                        };
                        let trust = if distrust { " and Device 1's loss" } else { "" };
                        format!(
                            "{} is offered {ids:?}{with}{trust}, holds {:?}",
                            NAMES[to], after.held[to]
                        )
                    }
                };
                Some(format!("{what}; reads {}", reads.join(", ")))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{breaks, breaks_where, check, last};

    fn assert_holds(model: Settings) {
        let started = std::time::Instant::now();
        let checker = check(model);
        println!(
            "settings {:?}: {} states, depth {}, {:?}",
            model.scenario,
            checker.unique_state_count(),
            checker.max_depth(),
            started.elapsed()
        );
        let unreached: Vec<&str> = model
            .properties()
            .into_iter()
            .filter(|p| matches!(p.expectation, stateright::Expectation::Sometimes))
            .filter(|p| checker.discovery(p.name).is_none())
            .map(|p| p.name)
            .collect();
        assert!(unreached.is_empty(), "unreached: {unreached:#?}");
        checker.assert_properties();
    }

    #[test]
    fn retained_changes_hold_across_loss_reordering_and_departure() {
        assert_holds(Settings::default());
    }

    #[test]
    fn witnessed_changes_hold_across_two_removals() {
        assert_holds(scenario(Scenario::TwoRemovals, Control::Shipped));
    }

    #[test]
    fn approvals_count_only_while_their_device_is_trusted() {
        assert_holds(scenario(Scenario::Bucket, Control::Shipped));
    }

    fn control(control: Control) -> Settings {
        scenario(Scenario::Original, control)
    }

    fn scenario(scenario: Scenario, control: Control) -> Settings {
        Settings {
            scenario,
            changes: if scenario == Scenario::TwoRemovals {
                2
            } else {
                3
            },
            control,
        }
    }

    #[test]
    fn a_change_taken_before_what_it_replaces_leaves_a_gap() {
        breaks(
            control(Control::NoWait),
            "a Server holds every change a held change replaces",
        );
    }

    #[test]
    fn a_repeated_old_clear_erases_its_successor_when_reads_follow_delivery() {
        breaks_where(
            control(Control::StaleClear),
            "a Server reads only changes nothing it holds replaces",
            |path| {
                let state = last(path);
                (0..3).any(|server| {
                    let held = &state.held[server];
                    state.stale[server]
                        && held.iter().any(|id| {
                            state.signed[*id].clears()
                                && held
                                    .iter()
                                    .any(|later| state.signed[*later].after.contains(id))
                        })
                })
            },
        );
    }

    #[test]
    fn latest_wins_lets_concurrent_heads_through() {
        breaks(
            control(Control::LatestWins),
            "different concurrent heads block until a write names them all",
        );
    }

    #[test]
    fn a_departed_author_that_may_widen_is_caught() {
        breaks(
            control(Control::DepartedWidens),
            "a Server takes a widening change from an author it saw leave only as history of a change that counts",
        );
    }

    #[test]
    fn a_departed_author_silenced_keeps_its_old_offer() {
        breaks(
            control(Control::DepartedSilenced),
            "a Server refuses no change its author may still supply",
        );
    }

    #[test]
    fn a_withdrawal_without_its_witness_strands_a_joiner() {
        breaks(
            control(Control::NoWitness),
            "a joiner reads what the last withdrawer reads once both hold every fact",
        );
    }

    #[test]
    fn a_second_withdrawal_that_drops_the_first_witness_moves_its_own_read() {
        breaks(
            scenario(Scenario::TwoRemovals, Control::NoReattest),
            "a Server's own withdrawal leaves its read unchanged",
        );
    }

    #[test]
    fn a_departed_author_vouching_for_itself_is_caught() {
        breaks(
            control(Control::TentativeRoots),
            "a Server takes a widening change from an author it saw leave only as history of a change that counts",
        );
    }

    #[test]
    fn a_prior_kept_without_its_waiting_descendant_is_caught() {
        breaks(
            control(Control::NoPrune),
            "a Server takes a widening change from an author it saw leave only as history of a change that counts",
        );
    }

    #[test]
    fn a_removed_signer_whose_witness_still_counts_revives_a_change() {
        breaks(
            scenario(Scenario::TwoRemovals, Control::RemovedWitnessCounts),
            "no Server reads a departed author's change it took after the Deny unless an active Member witnessed it",
        );
    }

    #[test]
    fn a_change_taken_before_its_deny_that_stops_counting_moves_a_read() {
        breaks(
            control(Control::NoEarly),
            "a Deny alone changes no read unless its target witnessed what the read rests on",
        );
    }

    #[test]
    fn a_read_that_skips_an_uncounted_head_resurrects_its_ancestor() {
        breaks(
            scenario(Scenario::TwoRemovals, Control::FallBack),
            "a Server reads only changes nothing it holds replaces",
        );
    }

    #[test]
    fn a_write_that_will_not_restate_an_uncounted_head_leaves_it_blocked() {
        breaks(
            scenario(Scenario::TwoRemovals, Control::PlainNext),
            "a write leaves its Server reading what it wrote",
        );
    }

    #[test]
    fn an_approval_read_without_its_device_trust_is_caught() {
        breaks(
            scenario(Scenario::Bucket, Control::TrustIgnored),
            "no Server reads an approval from a Device it no longer trusts",
        );
    }

    #[test]
    fn an_approval_refused_for_lost_trust_stalls_its_successor() {
        breaks(
            scenario(Scenario::Bucket, Control::TrustAtAdmission),
            "a Server offered every approval reads their heads when they all count",
        );
    }
}
