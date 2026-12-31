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
//! Two reads don't wait for the heads to agree ([`Kind`]), and both are copied here by hand.
//! `latest` picks the newest head that counts, for the name and a registry login. `held_rule`
//! picks the newest too, but only while every head counts. It ranks by the generation inside
//! the signed rule, and the model by the change's own.
//!
//! The bucket slices have no withdrawal. Their `Set(1)` is an approval from a Device that
//! may lose trust, learned by each Server when it arrives. Trust decides only whether an
//! approval counts when read, never whether it is admitted. In the install slice a Server
//! installs the lone approval it reads (`raise_held_buckets`), and that exact record keeps
//! counting in its reads once its Device leaves (`bucket_approval(installed)`), though not
//! in its writes. Any other record counts only while its Device is trusted, a later one
//! from the same Device included, so a Server that never installed a record cannot take it
//! after its Device left.
//!
//! Every writer is a Member from the start, so `admit` never asks whether an author is a
//! known Member. Vouching for a change only from an exactly known Member is checked outside
//! this model.
//!
//! Not modelled: the settings budget and the Directory's room (so a witness always fits),
//! witness parts, a removed Server that keeps writing, removal by anything but a Deny, and
//! the installed generation floor (a lone head always descends from the installed record).

use std::collections::BTreeSet;

use ployz_decide::settings::{self, Admission, Change};
use stateright::{Model, Property};

use crate::harness::Narrated;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Server {
    A,
    B,
    C,
    D,
}

use Server::{A, B, C, D};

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
    author: Server,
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
    /// An installed approval counts only while its Device is trusted, as before 72c2f73a45.
    InstallForgotten,
    /// The installation keeps every approval from its Device counting, not just its record.
    InstallByDevice,
    /// A record any Server installed counts here, as if the installation were the Cluster's.
    InstallShared,
    /// A Server that picks among heads prefers the one it wrote itself.
    OwnHeadWins,
    /// A rule's read skips a head that does not count, as `latest` does.
    RuleSkipsUncounted,
}

/// How a Server reads a subject whose heads differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Kind {
    /// `one_counted`: Doors, a bucket, a certificate and an ingress role. Every head must
    /// count and hold the same value.
    #[default]
    Agreed,
    /// `latest`: the name and a registry login. The newest head that counts.
    Latest,
    /// `held_rule`: the newest head, an end first among equals, while every head counts.
    Rule,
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
    /// A and B publish approvals and install what they read, and Device 1 may lose trust.
    Installed,
}

impl Scenario {
    const fn servers(self) -> &'static [Server] {
        match self {
            Self::Original | Self::Bucket => &[A, B, C],
            Self::TwoRemovals => &[A, B, C, D],
            Self::Installed => &[A, B],
        }
    }

    const fn writers(self) -> &'static [Server] {
        match self {
            Self::Original | Self::Bucket | Self::Installed => &[A, B],
            Self::TwoRemovals => &[B, D],
        }
    }

    const fn picks(self) -> &'static [Pick] {
        match self {
            Self::Original | Self::Bucket | Self::Installed => {
                &[Pick::Set(1), Pick::Set(2), Pick::Clear]
            }
            Self::TwoRemovals => &[Pick::Set(1), Pick::Clear],
        }
    }

    /// Who may withdraw whom, each at most once.
    const fn withdrawals(self) -> &'static [(Server, Server)] {
        match self {
            Self::Original => &[(A, B)],
            Self::TwoRemovals => &[(A, B), (C, A)],
            Self::Bucket | Self::Installed => &[],
        }
    }

    /// `Set(1)` is an approval from a Device that may lose trust.
    const fn approvals(self) -> bool {
        matches!(self, Self::Bucket | Self::Installed)
    }
}

#[derive(Clone, Copy, Debug)]
struct Settings {
    scenario: Scenario,
    /// How many settings may be signed. Witnesses are not counted.
    changes: usize,
    control: Control,
    kind: Kind,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scenario: Scenario::Original,
            changes: 3,
            control: Control::Shipped,
            kind: Kind::Agreed,
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Withdrawal {
    by: Server,
    target: Server,
    /// The withdrawer held every earlier withdrawal when it signed this one.
    informed: bool,
}

/// What one Server holds.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct Replica {
    held: BTreeSet<usize>,
    /// The withdrawals it holds, by index.
    denies: u8,
    /// Changes it held before it held their author's Deny.
    early: BTreeSet<usize>,
    /// It learned that Device 1 lost trust.
    distrusts: bool,
    /// Changes that waited here for a change they replace.
    waited: BTreeSet<usize>,
    /// A clear `StaleClear` reads again.
    stale: bool,
    /// The approval it installed, which `bucket_approval` keeps counting.
    installed: Option<usize>,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    /// Every change and witness signed so far. Its index is its ID.
    signed: Vec<Fact>,
    /// Every Deny signed so far, in order.
    withdrawals: Vec<Withdrawal>,
    replicas: [Replica; 4],
    /// Device 1 lost trust.
    revoked: bool,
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
    untrusted_installed: bool,
    healed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Write(Server, Pick),
    Withdraw {
        by: Server,
        target: Server,
    },
    /// Device 1 loses trust.
    Revoke,
    /// The changes and Denies in the masks, Device 1's loss of trust when `distrust`, and
    /// the changes walked from the newest when `reverse`.
    Offer {
        to: Server,
        changes: u8,
        denies: u8,
        distrust: bool,
        reverse: bool,
    },
    /// The Server installs the approval it reads.
    Install(Server),
}

type Read = Result<Option<Pick>, settings::Conflict>;

fn bits(mask: u8) -> impl Iterator<Item = usize> {
    (0..8).filter(move |bit| mask & (1 << bit) != 0)
}

/// The mask of the first `count` facts or Denies.
fn all(count: usize) -> u8 {
    u8::try_from((1u16 << count) - 1).expect("at most 8 facts")
}

impl State {
    fn at(&self, server: Server) -> &Replica {
        let [a, b, c, d] = &self.replicas;
        match server {
            A => a,
            B => b,
            C => c,
            D => d,
        }
    }

    fn at_mut(&mut self, server: Server) -> &mut Replica {
        let [a, b, c, d] = &mut self.replicas;
        match server {
            A => a,
            B => b,
            C => c,
            D => d,
        }
    }

    fn fact(&self, id: usize) -> &Fact {
        self.signed.get(id).expect("an ID indexes what was signed")
    }

    fn withdrawal(&self, k: usize) -> &Withdrawal {
        self.withdrawals
            .get(k)
            .expect("a Deny indexes what was signed")
    }

    fn held(&self, server: Server) -> impl Iterator<Item = (usize, &Fact)> {
        self.at(server).held.iter().map(|id| (*id, self.fact(*id)))
    }

    fn live(&self, server: Server) -> bool {
        self.withdrawals.iter().all(|w| w.target != server)
    }

    fn removed(&self, server: Server, author: Server) -> bool {
        bits(self.at(server).denies).any(|k| self.withdrawal(k).target == author)
    }

    fn settings_signed(&self) -> usize {
        self.signed.iter().filter(|f| !f.witness()).count()
    }

    fn heads(&self, server: Server) -> Vec<(&usize, &Fact)> {
        settings::heads(
            self.at(server).held.iter().map(|id| (id, self.fact(*id))),
            |f| !f.witness(),
        )
    }

    /// Every change `id` replaces, directly or through others.
    fn ancestors(&self, id: usize) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        let mut next: Vec<usize> = self.fact(id).after.iter().copied().collect();
        while let Some(prior) = next.pop() {
            if found.insert(prior) {
                next.extend(self.fact(prior).after.iter().copied());
            }
        }
        found
    }

    /// The held settings no held change replaces, by every change ever signed.
    fn frontier(&self, server: Server) -> BTreeSet<usize> {
        let held: BTreeSet<usize> = self
            .held(server)
            .filter(|(_, f)| !f.witness())
            .map(|(id, _)| id)
            .collect();
        let replaced: BTreeSet<usize> = held.iter().flat_map(|id| self.ancestors(*id)).collect();
        held.difference(&replaced).copied().collect()
    }

    fn frontier_picks(&self, server: Server) -> BTreeSet<Option<Pick>> {
        self.frontier(server)
            .iter()
            .map(|id| self.fact(*id).pick())
            .collect()
    }

    /// The witnesses the Server holds whose signer it counts as active.
    fn witnesses(&self, server: Server) -> impl Iterator<Item = &Fact> {
        self.held(server)
            .map(|(_, f)| f)
            .filter(move |f| f.witness() && !self.removed(server, f.author))
    }

    fn witnessed(&self, server: Server, id: usize) -> bool {
        self.witnesses(server)
            .any(|w| w.named().is_some_and(|named| named.contains(&id)))
    }

    /// Spec: a held departed author's positive change taken after its Deny is named, at
    /// most through other held changes, by a held change that is not one or by an active
    /// Member's witness.
    fn vouched_by_spec(&self, server: Server, id: usize) -> bool {
        self.held(server).any(|(root, fact)| match fact.named() {
            Some(named) => {
                !self.removed(server, fact.author)
                    && named
                        .iter()
                        .any(|n| *n == id || self.ancestors(*n).contains(&id))
            }
            None => !self.tentative_by_spec(server, root) && self.ancestors(root).contains(&id),
        })
    }

    fn tentative_by_spec(&self, server: Server, id: usize) -> bool {
        let fact = self.fact(id);
        !fact.witness()
            && !fact.clears()
            && self.removed(server, fact.author)
            && !self.at(server).early.contains(&id)
    }

    /// The Server takes the Deny at index `k`, and what it held from the target is early.
    fn learn_deny(&mut self, server: Server, k: usize) {
        let target = self.withdrawal(k).target;
        let early: Vec<usize> = self
            .held(server)
            .filter(|(_, f)| f.author == target)
            .map(|(id, _)| id)
            .collect();
        let replica = self.at_mut(server);
        replica.early.extend(early);
        replica.denies |= 1 << k;
    }
}

impl Settings {
    fn active(self, state: &State, server: Server, author: Server) -> bool {
        !state.removed(server, author) || self.control == Control::DepartedWidens
    }

    /// `LocalMachineRecord::tentative`.
    fn tentative(self, state: &State, server: Server, fact: &Fact) -> bool {
        !self.active(state, server, fact.author) && !fact.clears() && !fact.witness()
    }

    /// An approval from Device 1 at a Server that learned it lost trust.
    fn untrusted(self, state: &State, server: Server, fact: &Fact) -> bool {
        self.scenario.approvals() && fact.pick() == Some(Pick::Set(1)) && state.at(server).distrusts
    }

    /// `Counts::installed`: the record the Server installed.
    fn installed(self, state: &State, server: Server, id: usize) -> bool {
        let here = state.at(server).installed;
        match self.control {
            Control::InstallForgotten => false,
            Control::InstallByDevice => {
                here.is_some_and(|installed| state.fact(installed).value == state.fact(id).value)
            }
            Control::InstallShared => state.replicas.iter().any(|r| r.installed == Some(id)),
            Control::Shipped
            | Control::NoWait
            | Control::StaleClear
            | Control::LatestWins
            | Control::DepartedWidens
            | Control::DepartedSilenced
            | Control::NoWitness
            | Control::NoReattest
            | Control::TentativeRoots
            | Control::NoPrune
            | Control::RemovedWitnessCounts
            | Control::NoEarly
            | Control::FallBack
            | Control::PlainNext
            | Control::TrustIgnored
            | Control::TrustAtAdmission
            | Control::OwnHeadWins
            | Control::RuleSkipsUncounted => here == Some(id),
        }
    }

    /// `Counts::counts`. A read passes `installed`, as `bucket_approval` does, while a
    /// write and a withdrawal's witness count with no installation.
    fn counts(
        self,
        state: &State,
        server: Server,
        id: usize,
        fact: &Fact,
        installed: bool,
    ) -> bool {
        let witnessed = state.held(server).any(|(_, w)| {
            (self.control == Control::RemovedWitnessCounts || !state.removed(server, w.author))
                && w.named().is_some_and(|named| named.contains(&id))
        });
        let standing = fact.clears()
            || !state.removed(server, fact.author)
            || (self.control != Control::NoEarly && state.at(server).early.contains(&id))
            || witnessed;
        let trusted = self.control == Control::TrustIgnored
            || !self.untrusted(state, server, fact)
            || (installed && self.installed(state, server, id));
        standing && trusted
    }

    fn picks_newest(self) -> bool {
        self.kind != Kind::Agreed || self.control == Control::LatestWins
    }

    fn counted_heads(self, state: &State, server: Server) -> BTreeSet<usize> {
        state
            .heads(server)
            .into_iter()
            .filter(|(id, f)| {
                self.control == Control::LatestWins || self.counts(state, server, **id, f, true)
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// The head `latest` or `held_rule` picks.
    fn newest(self, state: &State, server: Server) -> Result<Option<usize>, settings::Conflict> {
        let counted = self.counted_heads(state, server);
        if self.kind == Kind::Rule
            && self.control != Control::RuleSkipsUncounted
            && counted.len() < state.heads(server).len()
        {
            return Err(settings::Conflict);
        }
        Ok(counted.into_iter().max_by_key(|id| {
            let fact = state.fact(*id);
            (
                self.control == Control::OwnHeadWins && fact.author == server,
                fact.generation,
                (self.kind == Kind::Rule).then(|| fact.pick()),
                fact.author,
                *id,
            )
        }))
    }

    /// The heads the Server's read rests on.
    fn rests_on(self, state: &State, server: Server) -> Vec<usize> {
        if self.picks_newest() {
            self.newest(state, server)
                .ok()
                .flatten()
                .into_iter()
                .collect()
        } else {
            state.heads(server).into_iter().map(|(id, _)| *id).collect()
        }
    }

    fn read(self, state: &State, server: Server) -> Read {
        if self.control == Control::StaleClear && state.at(server).stale {
            return Ok(Some(Pick::Clear));
        }
        if self.picks_newest() {
            return self
                .newest(state, server)
                .map(|id| id.and_then(|id| state.fact(id).pick()));
        }
        let heads = state.heads(server);
        let read = if self.control == Control::FallBack {
            let counted = settings::heads(
                state
                    .at(server)
                    .held
                    .iter()
                    .map(|id| (id, state.fact(*id)))
                    .filter(|(id, f)| self.counts(state, server, **id, f, true)),
                |f| !f.witness(),
            );
            settings::settled(&counted)
        } else {
            settings::counted(&heads, |id, f| self.counts(state, server, *id, f, true))
        };
        // Heads are never witnesses, so every value read is a pick.
        read.map(|value| {
            value.and_then(|value| match value {
                Value::Pick(pick) => Some(*pick),
                Value::Witness { .. } => None,
            })
        })
    }

    /// `admit_setting` against `history`, the held changes and those this batch took.
    fn admit(
        self,
        state: &State,
        server: Server,
        history: &BTreeSet<usize>,
        id: usize,
        vouched: bool,
    ) -> Admission {
        let fact = state.fact(id);
        // A clear is a root, so it vouches for itself here and `departed` never decides it.
        let silenced =
            self.control == Control::DepartedSilenced && state.removed(server, fact.author);
        let active =
            self.active(state, server, fact.author) || (vouched && !fact.witness() && !silenced);
        let departed =
            || state.removed(server, fact.author) && self.control != Control::DepartedSilenced;
        let priors = fact.after.iter().map(|prior| {
            (self.control == Control::NoWait || history.contains(prior)).then(|| state.fact(*prior))
        });
        let admission = settings::admit(fact, active, departed, priors);
        if admission != Admission::Accept {
            return admission;
        }
        let valid = match &fact.value {
            Value::Witness { withdrawal, .. } => {
                state.at(server).denies & (1 << withdrawal) != 0
                    && state.withdrawal(*withdrawal).by == fact.author
            }
            Value::Pick(_) => {
                !(self.control == Control::TrustAtAdmission && self.untrusted(state, server, fact))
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
        server: Server,
        known: &BTreeSet<usize>,
        candidates: &[usize],
    ) -> BTreeSet<usize> {
        let roots = candidates
            .iter()
            .filter(|id| {
                let fact = state.fact(**id);
                !fact.witness()
                    && (self.control == Control::TentativeRoots
                        || !self.tentative(state, server, fact))
            })
            .chain(
                known
                    .iter()
                    .map(|id| state.fact(*id))
                    .filter(|f| self.active(state, server, f.author))
                    .filter_map(Fact::named)
                    .flatten(),
            );
        settings::vouched(roots, |id| known.contains(id).then(|| state.fact(*id)))
    }

    fn offer(
        self,
        state: &mut State,
        to: Server,
        changes: u8,
        denies: u8,
        distrust: bool,
        reverse: bool,
    ) {
        let before = self.read(state, to);
        let learned = denies & !state.at(to).denies;
        for k in bits(learned) {
            state.learn_deny(to, k);
        }
        state.at_mut(to).distrusts |= distrust;
        let mut pending: Vec<usize> = bits(changes).collect();
        if reverse {
            pending.reverse();
        }
        let repeated_clear = pending
            .iter()
            .any(|id| state.at(to).held.contains(id) && state.fact(*id).clears());
        state.at_mut(to).stale |= self.control == Control::StaleClear && repeated_clear;
        pending.retain(|id| !state.at(to).held.contains(id));
        if pending.is_empty() {
            let witnessed_by_removed = bits(learned).any(|k| {
                let target = state.withdrawal(k).target;
                state
                    .held(to)
                    .any(|(_, f)| f.witness() && f.author == target)
            });
            state.deny_moved |=
                learned != 0 && !witnessed_by_removed && self.read(state, to) != before;
            return;
        }
        let known: BTreeSet<usize> = state.at(to).held.iter().chain(&pending).copied().collect();
        let vouched = self.vouched(state, to, &known, &pending);
        let mut history = state.at(to).held.clone();
        let mut taken = Vec::new();
        loop {
            let mut progressed = false;
            let mut waiting = Vec::new();
            for id in pending {
                let fact = state.fact(id);
                match self.admit(state, to, &history, id, vouched.contains(&id)) {
                    Admission::Wait => waiting.push(id),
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
            state.at_mut(to).waited.extend(&waiting);
            pending = waiting;
            if !progressed || pending.is_empty() {
                break;
            }
        }
        let kept = self.vouched(state, to, &history, &taken);
        let accepted: Vec<usize> = taken
            .iter()
            .copied()
            .filter(|id| {
                self.control == Control::NoPrune
                    || !self.tentative(state, to, state.fact(*id))
                    || kept.contains(id)
            })
            .collect();
        state.pruned |= accepted.len() < taken.len();
        for id in &accepted {
            let fact = state.fact(*id).clone();
            let gone = state.removed(to, fact.author);
            state.departed_clear |= gone && fact.clears();
            state.delayed_clear |=
                fact.clears() && state.signed.iter().any(|later| later.after.contains(id));
            state.untrusted_taken |= self.untrusted(state, to, &fact);
            if let Value::Witness {
                withdrawal,
                settings,
            } = &fact.value
            {
                state.batch_witness |= reverse
                    && learned & (1 << withdrawal) != 0
                    && settings.iter().any(|n| accepted.contains(n));
            }
            let replica = state.at_mut(to);
            replica.held.insert(*id);
            replica.stale = false;
            state.retried |= state.at(to).waited.contains(id);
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
    fn delivered(self, state: &State, server: Server, fresh: bool) -> State {
        let mut next = state.clone();
        if fresh {
            *next.at_mut(server) = Replica::default();
        }
        let changes = all(state.signed.len());
        let denies = all(state.withdrawals.len());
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
        live(self, state).all(|server| {
            let full = self.delivered(state, server, false);
            let all: BTreeSet<usize> = (0..state.signed.len()).collect();
            let replaced: BTreeSet<usize> =
                all.iter().flat_map(|id| state.ancestors(*id)).collect();
            let tips: Vec<usize> = all.difference(&replaced).copied().collect();
            let values: BTreeSet<Option<Pick>> =
                tips.iter().map(|id| state.fact(*id).pick()).collect();
            let counted = tips
                .iter()
                .all(|id| self.counts(&full, server, *id, state.fact(*id), true));
            let mut values = values.into_iter();
            match (values.next(), values.next()) {
                (None, _) => self.read(&full, server) == Ok(None),
                (Some(only), None) if counted => self.read(&full, server) == Ok(only),
                _ => true,
            }
        })
    }

    /// `raise_held_buckets`: the Server takes the lone approval it reads as its own.
    fn install(self, state: &State, server: Server) -> Option<State> {
        let heads = state.heads(server);
        let [(id, fact)] = *heads.as_slice() else {
            return None;
        };
        let id = *id;
        let installed = state.at(server).installed;
        if installed == Some(id) || !matches!(self.read(state, server), Ok(Some(Pick::Set(_)))) {
            return None;
        }
        let mut next = state.clone();
        next.untrusted_installed |= self.untrusted(state, server, fact);
        next.healed |= installed.is_some_and(|old| self.untrusted(state, server, state.fact(old)))
            && !self.untrusted(state, server, fact);
        next.at_mut(server).installed = Some(id);
        Some(next)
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
                    if !scenario.approvals() || pick != Pick::Set(1) || !state.revoked {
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
        if scenario.approvals() && !state.revoked {
            actions.push(Action::Revoke);
        }
        if scenario == Scenario::Installed {
            actions.extend(scenario.servers().iter().map(|s| Action::Install(*s)));
        }
        let changes = all(state.signed.len());
        let issued = all(state.withdrawals.len());
        for to in live(*self, state) {
            let replica = state.at(to);
            let unknown = issued & !replica.denies;
            let distrusts: &[bool] = if state.revoked && !replica.distrusts {
                &[false, true]
            } else {
                &[false]
            };
            for denies in (0..=unknown).filter(|d| d & !unknown == 0) {
                for &distrust in distrusts {
                    let first = u8::from(denies == 0 && !distrust);
                    for changes in first..=changes {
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
                        self.counts(state, server, *id, f, false)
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
                if self.admit(&next, server, &state.at(server).held, id, false) != Admission::Accept
                {
                    return None;
                }
                let replica = next.at_mut(server);
                replica.held.insert(id);
                replica.stale = false;
            }
            Action::Withdraw { by, target } => {
                let before = self.read(state, by);
                let k = state.withdrawals.len();
                let current: BTreeSet<usize> = state
                    .heads(by)
                    .into_iter()
                    .filter(|(id, f)| {
                        !f.clears()
                            && (f.author == target
                                || (self.control != Control::NoReattest
                                    && state.removed(by, f.author)))
                            && self.counts(state, by, **id, f, false)
                    })
                    .map(|(id, _)| *id)
                    .collect();
                next.withdrawals.push(Withdrawal {
                    by,
                    target,
                    informed: state.at(by).denies == all(k),
                });
                next.learn_deny(by, k);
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
                    next.at_mut(by).held.insert(id);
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
            Action::Install(server) => return self.install(state, server),
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(
                "a Server holds every change a held change replaces",
                |_, state: &State| {
                    state.replicas.iter().all(|replica| {
                        replica
                            .held
                            .iter()
                            .all(|id| state.fact(*id).after.is_subset(&replica.held))
                    })
                },
            ),
            Property::always(
                "a Server reads only changes nothing it holds replaces",
                |model: &Self, state: &State| {
                    live(*model, state).all(|server| {
                        let frontier = state.frontier(server);
                        match model.read(state, server) {
                            Ok(None) => {
                                frontier.is_empty()
                                    || (model.kind == Kind::Latest
                                        && model.counted_heads(state, server).is_empty())
                            }
                            Ok(Some(pick)) if model.kind != Kind::Agreed => {
                                state.frontier_picks(server).contains(&Some(pick))
                            }
                            Ok(Some(pick)) => {
                                !frontier.is_empty()
                                    && frontier
                                        .iter()
                                        .all(|id| state.fact(*id).pick() == Some(pick))
                            }
                            Err(settings::Conflict) => true,
                        }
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
                    live(*model, state).all(|server| {
                        !matches!(model.read(state, server), Ok(Some(_)))
                            || model.rests_on(state, server).iter().all(|id| {
                                !state.tentative_by_spec(server, *id)
                                    || state.witnessed(server, *id)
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
                state.replicas.iter().any(|r| !r.waited.is_empty())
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
                    live(*model, state).any(|server| {
                        model.read(state, server) == Ok(Some(Pick::Clear))
                            && state
                                .held(server)
                                .any(|(_, f)| f.pick().is_some_and(|p| p != Pick::Clear))
                    })
                },
            ),
        ];
        match self.kind {
            Kind::Agreed => properties.extend([
                Property::always(
                    "different concurrent heads block until a write names them all",
                    |model: &Self, state: &State| {
                        live(*model, state).all(|server| {
                            state.frontier_picks(server).len() < 2
                                || model.read(state, server).is_err()
                        })
                    },
                ),
                Property::sometimes("different heads block", |model: &Self, state: &State| {
                    live(*model, state).any(|server| {
                        state.frontier_picks(server).len() > 1 && model.read(state, server).is_err()
                    })
                }),
            ]),
            Kind::Latest | Kind::Rule => properties.extend([
                Property::always(
                    "Servers that hold and count the same heads read the same one",
                    |model: &Self, state: &State| {
                        live(*model, state).all(|one| {
                            live(*model, state).all(|other| {
                                state.frontier(one) != state.frontier(other)
                                    || model.counted_heads(state, one)
                                        != model.counted_heads(state, other)
                                    || model.read(state, one) == model.read(state, other)
                            })
                        })
                    },
                ),
                Property::sometimes(
                    "two Servers read one of different heads",
                    |model: &Self, state: &State| {
                        live(*model, state)
                            .filter(|server| {
                                state.frontier_picks(*server).len() > 1
                                    && matches!(model.read(state, *server), Ok(Some(_)))
                            })
                            .count()
                            > 1
                    },
                ),
            ]),
        }
        if self.kind == Kind::Rule {
            properties.push(Property::always(
                "a head whose Device lost trust blocks a rule until a write names it",
                |model: &Self, state: &State| {
                    live(*model, state).all(|server| {
                        !state.at(server).distrusts
                            || !state.frontier_picks(server).contains(&Some(Pick::Set(1)))
                            || model.read(state, server).is_err()
                    })
                },
            ));
        }
        if self.changes > 2 {
            properties.push(Property::sometimes(
                "a write naming different heads settles them",
                |model: &Self, state: &State| {
                    live(*model, state).any(|server| {
                        model.read(state, server).is_ok()
                            && state.held(server).any(|(_, f)| {
                                let values: BTreeSet<_> =
                                    f.after.iter().map(|p| state.fact(*p).pick()).collect();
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
                    live(*model, state).any(|server| {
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
                    live(*model, state).any(|server| {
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
                    live(*model, state).any(|server| {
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
                "a head that no longer counts is not read",
                |model: &Self, state: &State| {
                    live(*model, state).any(|server| {
                        state.frontier_picks(server).len() == 1
                            && !matches!(model.read(state, server), Ok(Some(_)))
                    })
                },
            ),
            Property::sometimes(
                "a Server reads a change through a second withdrawer's witness",
                |model: &Self, state: &State| {
                    live(*model, state).any(|server| {
                        matches!(model.read(state, server), Ok(Some(Pick::Set(_))))
                            && state.heads(server).iter().all(|(id, f)| {
                                state.tentative_by_spec(server, **id)
                                    && state.witnesses(server).any(|w| match &w.value {
                                        Value::Witness {
                                            withdrawal,
                                            settings,
                                        } => {
                                            settings.contains(*id)
                                                && state.withdrawal(*withdrawal).target != f.author
                                        }
                                        Value::Pick(_) => false,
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
                "a Server reads an approval from a Device it no longer trusts only as the record it installed",
                |model: &Self, state: &State| {
                    live(*model, state).all(|server| {
                        let replica = state.at(server);
                        !replica.distrusts
                            || model.read(state, server) != Ok(Some(Pick::Set(1)))
                            || state
                                .heads(server)
                                .iter()
                                .all(|(id, _)| replica.installed == Some(**id))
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
                    model.scenario.writers().iter().any(|&server| {
                        state.at(server).distrusts
                            && model.read(state, server).is_err()
                            && state
                                .heads(server)
                                .iter()
                                .any(|(_, f)| f.author == server && f.pick() == Some(Pick::Set(1)))
                    })
                },
            ),
            Property::sometimes(
                "a trusted approval replaces one whose Device left",
                |model: &Self, state: &State| {
                    live(*model, state).any(|server| {
                        state.at(server).distrusts
                            && model.read(state, server) == Ok(Some(Pick::Set(2)))
                            && state
                                .held(server)
                                .any(|(_, f)| f.pick() == Some(Pick::Set(1)))
                    })
                },
            ),
            Property::sometimes(
                "an approval is taken after its Device left",
                |_, state: &State| state.untrusted_taken,
            ),
        ];
        let installs = [
            Property::always(
                "a Server reads the record it installed while that is its only head",
                |model: &Self, state: &State| {
                    live(*model, state).all(|server| {
                        match (state.heads(server).as_slice(), state.at(server).installed) {
                            ([(id, f)], Some(installed)) if **id == installed => {
                                model.read(state, server) == Ok(f.pick())
                            }
                            _ => true,
                        }
                    })
                },
            ),
            Property::always(
                "a Server installs an approval only while its Device is trusted",
                |_, state: &State| !state.untrusted_installed,
            ),
            Property::sometimes(
                "an installed approval still reads after its Device leaves",
                |model: &Self, state: &State| {
                    live(*model, state).any(|server| {
                        state.at(server).distrusts
                            && model.read(state, server) == Ok(Some(Pick::Set(1)))
                    })
                },
            ),
            Property::sometimes(
                "a later approval from a Device that left blocks a Server that installed an earlier one",
                |model: &Self, state: &State| {
                    live(*model, state).any(|server| {
                        let replica = state.at(server);
                        let heads = state.heads(server);
                        replica.distrusts
                            && model.read(state, server).is_err()
                            && replica
                                .installed
                                .is_some_and(|i| state.fact(i).pick() == Some(Pick::Set(1)))
                            && matches!(heads.as_slice(), [(id, f)]
                                if Some(**id) != replica.installed
                                    && f.pick() == Some(Pick::Set(1)))
                    })
                },
            ),
            Property::sometimes(
                "a Server installs a trusted approval over one whose Device left",
                |_, state: &State| state.healed,
            ),
        ];
        match self.scenario {
            Scenario::Original => properties.extend(withdrawals),
            Scenario::TwoRemovals => properties.extend(withdrawals.into_iter().chain(two_removals)),
            Scenario::Bucket => properties.extend(bucket),
            Scenario::Installed => properties.extend(bucket.into_iter().chain(installs)),
        }
        properties
    }
}

fn live(model: Settings, state: &State) -> impl Iterator<Item = Server> + use<'_> {
    model
        .scenario
        .servers()
        .iter()
        .copied()
        .filter(|s| state.live(*s))
}

impl Narrated for Settings {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.windows(2)
            .filter_map(|step| {
                let [(before, Some(action)), (after, _)] = step else {
                    return None;
                };
                let reads: Vec<String> = live(*self, after)
                    .map(|s| format!("{s:?} {:?}", self.read(after, s)))
                    .collect();
                let what = match *action {
                    Action::Write(server, pick) => match after.signed.last() {
                        Some(fact) if after.signed.len() > before.signed.len() => format!(
                            "{server:?} writes #{} {pick:?} gen {} after {:?}",
                            after.signed.len() - 1,
                            fact.generation,
                            fact.after
                        ),
                        _ => format!("{server:?} writes {pick:?}, which changes nothing"),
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
                        format!("{by:?} withdraws {target:?}{witness}")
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
                        let denied: Vec<Server> =
                            bits(denies).map(|k| after.withdrawal(k).target).collect();
                        let with = if denied.is_empty() {
                            String::new()
                        } else {
                            format!(" with the Deny of {denied:?}")
                        };
                        let trust = if distrust { " and Device 1's loss" } else { "" };
                        format!(
                            "{to:?} is offered {ids:?}{with}{trust}, holds {:?}",
                            after.at(to).held
                        )
                    }
                    Action::Install(server) => {
                        format!("{server:?} installs {:?}", after.at(server).installed)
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
            "settings {:?} {:?}: {} states, depth {}, {:?}",
            model.scenario,
            model.kind,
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

    #[test]
    fn an_installed_approval_alone_outlives_its_device() {
        assert_holds(scenario(Scenario::Installed, Control::Shipped));
    }

    #[test]
    fn the_latest_change_reads_the_same_across_a_removal() {
        assert_holds(Settings {
            kind: Kind::Latest,
            ..Settings::default()
        });
    }

    #[test]
    fn the_latest_change_reads_the_same_across_two_removals() {
        assert_holds(Settings {
            kind: Kind::Latest,
            ..scenario(Scenario::TwoRemovals, Control::Shipped)
        });
    }

    #[test]
    fn servers_that_took_different_rules_read_the_same_one() {
        assert_holds(Settings {
            kind: Kind::Rule,
            ..scenario(Scenario::Bucket, Control::Shipped)
        });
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
            kind: Kind::Agreed,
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
                state.replicas.iter().any(|replica| {
                    let held = &replica.held;
                    replica.stale
                        && held.iter().any(|id| {
                            state.fact(*id).clears()
                                && held
                                    .iter()
                                    .any(|later| state.fact(*later).after.contains(id))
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
            "a Server reads an approval from a Device it no longer trusts only as the record it installed",
        );
    }

    #[test]
    fn an_approval_refused_for_lost_trust_stalls_its_successor() {
        breaks(
            scenario(Scenario::Bucket, Control::TrustAtAdmission),
            "a Server offered every approval reads their heads when they all count",
        );
    }

    #[test]
    fn an_installed_approval_that_stops_counting_strands_its_server() {
        breaks(
            scenario(Scenario::Installed, Control::InstallForgotten),
            "a Server reads the record it installed while that is its only head",
        );
    }

    #[test]
    fn an_installation_that_stands_for_its_device_reads_a_later_approval() {
        breaks(
            scenario(Scenario::Installed, Control::InstallByDevice),
            "a Server reads an approval from a Device it no longer trusts only as the record it installed",
        );
    }

    #[test]
    fn an_installation_shared_across_servers_is_taken_without_trust() {
        breaks(
            scenario(Scenario::Installed, Control::InstallShared),
            "a Server installs an approval only while its Device is trusted",
        );
    }

    #[test]
    fn a_server_that_prefers_its_own_head_reads_another_value() {
        breaks(
            Settings {
                kind: Kind::Latest,
                ..control(Control::OwnHeadWins)
            },
            "Servers that hold and count the same heads read the same one",
        );
    }

    #[test]
    fn a_latest_read_that_ignores_who_left_revives_a_change() {
        breaks(
            Settings {
                kind: Kind::Latest,
                ..scenario(Scenario::TwoRemovals, Control::LatestWins)
            },
            "no Server reads a departed author's change it took after the Deny unless an active Member witnessed it",
        );
    }

    #[test]
    fn a_rule_read_past_a_head_whose_device_left_is_caught() {
        breaks(
            Settings {
                kind: Kind::Rule,
                ..scenario(Scenario::Bucket, Control::RuleSkipsUncounted)
            },
            "a head whose Device lost trust blocks a rule until a write names it",
        );
    }
}
