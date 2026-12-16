//! A forgets C. B can still admit C until B learns the denial. A may then leave,
//! and only B can relay to an observer. The two hops model delivery, not a transport
//! implementation. Each can lose its notification once, then delivery is restored.
//! B can instead crash after its record commit and before emission. Retry reads
//! the full snapshot. Only IDs travel. Each receiver knows C's key only if it
//! pinned C before its first denial.
//!
//! The delayed grant is a previously verified join for exactly C. The comparison
//! with its Member models checking the signed allocation. The issuer stays
//! active throughout this relay model. Publication below varies its eligibility.

use std::{
    hash::{Hash, Hasher},
    sync::LazyLock,
};

use ployz_core::{
    MachineId, RemovedMember, WaypostPublicKey, WireGuardPublicKey, authority::Member,
};
use ployz_decide::member_removal::{merge, permits_grant, removes_member};
use stateright::{Checker, Model, Property};

use crate::harness::{self, Narrated, Variant};

pub(super) static ENTRY: LazyLock<Member> = LazyLock::new(|| Member {
    id: MachineId::parse("e".repeat(32)).unwrap(),
    public_key: WireGuardPublicKey([5; 32]),
    waypost_key: WaypostPublicKey([6; 32]),
    subnet: "10.210.2.0/24".parse().unwrap(),
});

static FRESH_ID: LazyLock<MachineId> = LazyLock::new(|| MachineId::parse("d".repeat(32)).unwrap());
pub(super) static C: LazyLock<Member> = LazyLock::new(|| Member {
    id: MachineId::parse("c".repeat(32)).unwrap(),
    public_key: WireGuardPublicKey([1; 32]),
    waypost_key: WaypostPublicKey([2; 32]),
    subnet: "10.210.1.0/24".parse().unwrap(),
});

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Delivery {
    #[default]
    Unseen,
    Pending,
    Sent,
    Lost,
    Retried,
    Delivered,
    Down,
    Gone,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Site {
    pins: Vec<Member>,
    removed: Vec<RemovedMember>,
    delivery: Delivery,
    knew_key: bool,
}

impl Hash for Site {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.delivery.hash(state);
        self.knew_key.hash(state);
        self.pins.hash(state);
        for member in &self.removed {
            (member.id, member.public_key).hash(state);
        }
    }
}

impl Site {
    fn accept(&mut self, evidence: &[RemovedMember]) {
        merge(&mut self.removed, &mut self.pins, evidence);
        if !self.denied() {
            self.delivery = Delivery::Pending;
        }
    }

    fn denied(&self) -> bool {
        self.delivery != Delivery::Unseen
    }
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    a: Site,
    b: Site,
    observer: Site,
    restarted: bool,
    refused_replay: bool,
    forgets: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Server {
    A,
    B,
    Observer,
}

impl State {
    fn site(&mut self, at: Server) -> &mut Site {
        match at {
            Server::A => &mut self.a,
            Server::B => &mut self.b,
            Server::Observer => &mut self.observer,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Forget,
    Emit(Server),
    Lose(Server),
    Retry(Server),
    Deliver(Server),
    DepartA,
    CrashB,
    RestartB,
    Grant(Server),
    SubstituteEndpoint(Server),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    ReplayAfterRestart,
    SubstituteEndpoint,
    KeepStalePin,
    RepairRequiresA,
    ForgetPinnedKey,
    ImportUnverifiedKey,
}

#[derive(Clone, Copy, Debug, Default)]
struct Assignment(Variant<Fault>);

const REFUSAL: &str = "a local denial excludes C even through a stale pin";
const BINDING: &str = "only the endpoint bound to C can be pinned";
const REPAIR: &str = "a surviving holder can finish delivery";
const RELAY: &str = "B relays after losing A and restarting";

impl Model for Assignment {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let mut state = State::default();
        state.a.pins.push(C.clone());
        state.a.knew_key = true;
        vec![state]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        use Action::*;
        use Server::*;
        if state.forgets < 2 && state.a.delivery != Delivery::Gone {
            actions.push(Forget);
        }
        if state.b.denied() && state.a.delivery != Delivery::Gone {
            actions.push(DepartA);
        }
        if state.b.delivery == Delivery::Pending {
            actions.push(CrashB);
        }
        if state.b.delivery == Delivery::Down {
            actions.push(RestartB);
        }
        for (at, site) in [(A, &state.a), (B, &state.b), (Observer, &state.observer)] {
            match site.delivery {
                Delivery::Pending => actions.push(Emit(at)),
                Delivery::Sent => actions.extend([Lose(at), Deliver(at)]),
                Delivery::Lost => {
                    if self.0.proposal() != Some(Fault::RepairRequiresA)
                        || state.a.delivery != Delivery::Gone
                    {
                        actions.push(Retry(at));
                    }
                }
                Delivery::Retried => actions.push(Deliver(at)),
                Delivery::Gone | Delivery::Down => continue,
                Delivery::Delivered | Delivery::Unseen => {}
            }
            actions.extend([Grant(at), SubstituteEndpoint(at)]);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        use Action::*;
        use Server::*;
        let mut s = last.clone();
        let fault = self.0.proposal();
        match action {
            Forget => {
                s.forgets += 1;
                if fault == Some(Fault::ForgetPinnedKey) {
                    s.a.pins.clear();
                }
                s.a.accept(&[RemovedMember {
                    id: C.id,
                    public_key: None,
                }]);
            }
            DepartA => s.a.delivery = Delivery::Gone,
            CrashB => s.b.delivery = Delivery::Down,
            RestartB => {
                s.restarted = true;
                s.b.delivery = Delivery::Lost;
            }
            Emit(at) => s.site(at).delivery = Delivery::Sent,
            Lose(at) => s.site(at).delivery = Delivery::Lost,
            Retry(at) => s.site(at).delivery = Delivery::Retried,
            Deliver(at) => {
                let (from, to) = match at {
                    A => (&mut s.a, &mut s.b),
                    B => (&mut s.b, &mut s.observer),
                    Observer => unreachable!(),
                };
                from.delivery = Delivery::Delivered;
                let snapshot: Vec<_> = from
                    .removed
                    .iter()
                    .map(|member| RemovedMember {
                        id: member.id,
                        public_key: if fault == Some(Fault::ImportUnverifiedKey) {
                            member.public_key
                        } else {
                            None
                        },
                    })
                    .collect();
                to.accept(&snapshot);
                if at == B {
                    to.delivery = Delivery::Delivered;
                }
                if fault == Some(Fault::KeepStalePin) && at == A {
                    to.pins.clone_from(&last.b.pins);
                }
            }
            Grant(at) | SubstituteEndpoint(at) => {
                let mut offered = C.clone();
                if matches!(action, SubstituteEndpoint(_)) {
                    offered.waypost_key = WaypostPublicKey([3; 32]);
                }
                let bypass = fault == Some(Fault::ReplayAfterRestart) && at == B && last.restarted;
                let local = s.site(at);
                if !bypass
                    && !permits_grant(
                        &ENTRY,
                        &offered,
                        std::slice::from_ref(&ENTRY),
                        &local.removed,
                    )
                {
                    if action == Grant(B) && last.restarted && !last.refused_replay {
                        s.refused_replay = true;
                        return Some(s);
                    }
                    return None;
                }
                if (fault != Some(Fault::SubstituteEndpoint) && offered != *C)
                    || local.pins.contains(&offered)
                {
                    return None;
                }
                local.knew_key = true;
                local.pins.push(offered);
            }
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(REFUSAL, |_, s: &State| {
                [&s.a, &s.b, &s.observer].iter().all(|site| {
                    !site.denied()
                        || (site.pins.is_empty()
                            && removes_member(&site.removed, C.id, None)
                            && removes_member(&site.removed, *FRESH_ID, Some(C.public_key))
                                == site.knew_key)
                })
            }),
            Property::always("a fresh ID and key stay eligible", |_, s: &State| {
                [&s.a, &s.b, &s.observer].iter().all(|site| {
                    !removes_member(&site.removed, *FRESH_ID, Some(WireGuardPublicKey([4; 32])))
                })
            }),
            Property::always(BINDING, |_, s: &State| {
                [&s.a, &s.b, &s.observer]
                    .iter()
                    .all(|site| site.pins.len() <= 1 && site.pins.iter().all(|pin| pin == &*C))
            }),
            Property::always(REPAIR, |model: &Self, s: &State| {
                if !s.a.denied() || s.observer.denied() {
                    return true;
                }
                let mut actions = Vec::new();
                model.actions(s, &mut actions);
                actions.iter().any(|action| {
                    matches!(
                        action,
                        Action::Emit(_) | Action::Retry(_) | Action::Deliver(_) | Action::RestartB
                    )
                })
            }),
            Property::eventually("the observer learns the denial", |_, s: &State| {
                s.observer.denied()
            }),
            Property::sometimes(RELAY, |_, s: &State| {
                s.refused_replay && s.a.delivery == Delivery::Gone && s.observer.denied()
            }),
        ]
    }
}

impl Narrated for Assignment {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(_, action)| action.map(|a| format!("{a:?}")))
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

#[test]
fn denial_survives_reordering_and_relay() {
    let model = Assignment::default();
    let checker = harness::check(model);
    println!(
        "assignment: {} states, maximum depth {}",
        checker.unique_state_count(),
        checker.max_depth()
    );
    checker.assert_properties();
    harness::breaks(model, RELAY);
    use Action::*;
    use Server::*;
    let path = harness::follow(
        model,
        &[
            Forget,
            Emit(A),
            Lose(A),
            Forget,
            Grant(B),
            Retry(A),
            Deliver(A),
            DepartA,
            CrashB,
            RestartB,
            Grant(B),
            Grant(Observer),
            Retry(B),
            Deliver(B),
        ],
    );
    let end = harness::last(&path);
    assert!(end.refused_replay && end.observer.denied() && end.observer.pins.is_empty());
}

#[test]
fn broken_guards_have_counterexamples() {
    for (fault, property) in [
        (Fault::ReplayAfterRestart, REFUSAL),
        (Fault::SubstituteEndpoint, BINDING),
        (Fault::KeepStalePin, REFUSAL),
        (Fault::RepairRequiresA, REPAIR),
        (Fault::ForgetPinnedKey, REFUSAL),
        (Fault::ImportUnverifiedKey, REFUSAL),
    ] {
        harness::breaks(Assignment(Variant::Proposed(fault)), property);
    }
}

mod contested;
mod startup;

mod publication {
    //! ENTRY is the founder. LocalMachine::replay_join has settled and published
    //! C's one answer there (join_consumption covers settlement). The reply
    //! carrying restrictions and the Waypost witness travel independently.
    //! C alone can crash once before its first store. A local grant commit
    //! and projection are one step. Restart rebuilds the projection from the
    //! journal (LocalMachineStore::open). C is enrolled,
    //! unopposed and never withdrawn. The queue may carry a stale issuer binding.
    //! LocalMachine::confirm_join installs authenticated restrictions atomically.
    //! Progress assumes a reachable eligible founder, successful replay, a live
    //! validator, reliable delivery and a reachable nonempty version floor.
    //! Safety needs none of those progress assumptions.
    use super::{
        C, Checker, ENTRY, Member, Model, Narrated, Property, RemovedMember, Variant,
        WaypostPublicKey, harness, merge, permits_grant,
    };

    #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
    enum Witness {
        Settled,
        WrongEndpoint,
    }

    #[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
    enum Reply {
        #[default]
        InFlight,
        Lost,
        RestrictionsApplied,
    }

    #[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
    enum Store {
        #[default]
        Waiting,
        WaitingForChange,
        Replicating {
            founder: bool,
        },
        CaughtUp,
    }

    #[derive(Clone, Debug, Hash, PartialEq, Eq)]
    struct State {
        journal: Vec<Member>,
        directory: Vec<Member>,
        pending: Option<Witness>,
        reply: Reply,
        store: Store,
        participating: bool,
        unavailable: bool,
        issuer_removed: bool,
        restarted: bool,
        // Independent history of the first publication.
        learned: bool,
        unauthorized: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Action {
        Submit(Witness),
        Publish,
        RemoveIssuer,
        ToggleValidator,
        LoseReply,
        RetryConfirmation,
        ApplyRestrictions,
        Restart,
        StartStore,
        ReachFloor,
        Participate,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Fault {
        TrustIssuerId,
        IgnoreWithdrawal,
        FailOpen,
        AppendDuplicate,
        LoseJournal,
        SkipRestrictions,
        SkipAssignment,
        WaitForNextChange,
        CacheContactsAtEnrollment,
        SkipFloor,
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct Publication(Variant<Fault>);

    const VALID: &str = "first publication needs a live validator and the current issuer";
    const DURABLE: &str = "one learned assignment survives issuer removal and restart";
    const READY: &str = "private replication requires restrictions and the assigned self";
    const CONTACT: &str = "the first store has the still eligible founder";
    const FLOOR: &str = "participation waits for the store version floor";
    const PROGRESS: &str = "a healed join can finish without another crash or duplicate delivery";

    impl Publication {
        fn can_finish(&self, s: &State) -> bool {
            use Action::*;
            if s.issuer_removed || s.participating {
                return true;
            }
            // Drain a queued witness before delivering the settled one. No
            // fresh validation or notification is needed for a learned grant.
            let mut current = s.clone();
            if s.unavailable {
                current = self.next_state(s, ToggleValidator).unwrap();
            }
            for action in [
                RetryConfirmation,
                ApplyRestrictions,
                Publish,
                Submit(Witness::Settled),
                Publish,
                StartStore,
                ReachFloor,
                Participate,
            ] {
                if current.learned && matches!(action, Publish | Submit(_)) {
                    continue;
                }
                let mut offered = Vec::new();
                self.actions(&current, &mut offered);
                if offered.contains(&action) {
                    let Some(next) = self.next_state(&current, action) else {
                        return false;
                    };
                    current = next;
                }
            }
            current.participating
        }
    }

    impl Model for Publication {
        type State = State;
        type Action = Action;

        fn init_states(&self) -> Vec<State> {
            vec![State {
                journal: vec![ENTRY.clone()],
                directory: vec![ENTRY.clone()],
                pending: None,
                reply: Reply::InFlight,
                store: Store::Waiting,
                participating: false,
                unavailable: false,
                issuer_removed: false,
                restarted: false,
                learned: false,
                unauthorized: false,
            }]
        }

        fn actions(&self, s: &State, actions: &mut Vec<Action>) {
            use Action::*;
            if s.pending.is_some() {
                actions.push(Publish);
            } else {
                actions.extend([Submit(Witness::Settled), Submit(Witness::WrongEndpoint)]);
            }
            if !s.issuer_removed {
                actions.push(RemoveIssuer);
            }
            if !s.restarted && s.store == Store::Waiting {
                actions.push(Restart);
            }
            match s.reply {
                Reply::InFlight => actions.extend([LoseReply, ApplyRestrictions]),
                Reply::Lost if !s.issuer_removed => actions.push(RetryConfirmation),
                Reply::Lost | Reply::RestrictionsApplied => {}
            }
            // Daemon::wait and start_corrosion read the current record on
            // wake or open. Collapse the planned restart into StartStore.
            let fault = self.0.proposal();
            match s.store {
                Store::Waiting
                    if (s.reply == Reply::RestrictionsApplied
                        || fault == Some(Fault::SkipRestrictions))
                        && (s.directory.contains(&C) || fault == Some(Fault::SkipAssignment)) =>
                {
                    actions.push(StartStore);
                }
                Store::Replicating { founder: true } if !s.issuer_removed => {
                    actions.push(ReachFloor)
                }
                Store::CaughtUp if !s.participating => actions.push(Participate),
                Store::Waiting
                | Store::WaitingForChange
                | Store::Replicating { .. }
                | Store::CaughtUp => {}
            }
            if fault == Some(Fault::SkipFloor)
                && matches!(s.store, Store::Replicating { .. })
                && !s.participating
            {
                actions.push(Participate);
            }
            actions.push(ToggleValidator);
        }

        fn next_state(&self, last: &State, action: Action) -> Option<State> {
            use Action::*;
            use Fault::*;
            let fault = self.0.proposal();
            let mut s = last.clone();
            match action {
                Submit(witness) => s.pending = Some(witness),
                ToggleValidator => s.unavailable = !s.unavailable,
                RemoveIssuer => {
                    s.issuer_removed = true;
                    s.directory.retain(|m| m.id != ENTRY.id);
                }
                Restart => {
                    s.restarted = true;
                    s.pending = None;
                    if fault == Some(LoseJournal) {
                        s.journal.retain(|m| m.id == ENTRY.id);
                    }
                    s.directory.clone_from(&s.journal);
                    if fault == Some(WaitForNextChange) {
                        s.store = Store::WaitingForChange;
                    }
                    if s.issuer_removed {
                        merge(
                            &mut Vec::new(),
                            &mut s.directory,
                            &[RemovedMember {
                                id: ENTRY.id,
                                public_key: None,
                            }],
                        );
                    }
                }
                LoseReply => s.reply = Reply::Lost,
                RetryConfirmation => s.reply = Reply::InFlight,
                ApplyRestrictions => s.reply = Reply::RestrictionsApplied,
                StartStore => {
                    // LocalMachineRecord::gossip_contacts sees no active
                    // assignments before the directory contains C itself.
                    s.store = Store::Replicating {
                        founder: fault != Some(CacheContactsAtEnrollment)
                            && s.directory.contains(&C)
                            && s.directory.contains(&ENTRY),
                    };
                }
                ReachFloor => s.store = Store::CaughtUp,
                Participate => s.participating = true,
                Publish => {
                    let witness = s.pending?;
                    if s.unavailable && fault != Some(FailOpen) {
                        return None;
                    }
                    s.pending = None;
                    let mut issuer = ENTRY.clone();
                    if witness == Witness::WrongEndpoint && fault != Some(TrustIssuerId) {
                        issuer.waypost_key = WaypostPublicKey([9; 32]);
                    }
                    // A queued validation may hold the old directory while
                    // the local record already carries the withdrawal.
                    let removed = (s.issuer_removed && fault != Some(IgnoreWithdrawal)).then_some(
                        RemovedMember {
                            id: ENTRY.id,
                            public_key: None,
                        },
                    );
                    if permits_grant(&issuer, &C, &s.journal, removed.as_slice())
                        && (!s.journal.contains(&C)
                            || (fault == Some(AppendDuplicate) && s.journal.len() == 2))
                    {
                        s.journal.push(C.clone());
                        s.directory.push(C.clone());
                        s.unauthorized |=
                            s.unavailable || s.issuer_removed || witness != Witness::Settled;
                        s.learned = true;
                    }
                }
            }
            if last.store == Store::WaitingForChange
                && (s.directory != last.directory || action == ApplyRestrictions)
            {
                s.store = Store::Waiting;
            }
            Some(s)
        }

        fn properties(&self) -> Vec<Property<Self>> {
            vec![
                Property::always(READY, |_, s: &State| {
                    !matches!(s.store, Store::Replicating { .. } | Store::CaughtUp)
                        || (s.reply == Reply::RestrictionsApplied
                            && s.learned
                            && s.directory.contains(&C))
                }),
                Property::always(CONTACT, |_, s: &State| {
                    s.issuer_removed || s.store != Store::Replicating { founder: false }
                }),
                Property::always(FLOOR, |_, s: &State| {
                    !s.participating || s.store == Store::CaughtUp
                }),
                Property::always(PROGRESS, Self::can_finish),
                Property::always(VALID, |_, s: &State| !s.unauthorized),
                Property::always(DURABLE, |_, s: &State| {
                    let copies = |members: &[Member]| members.iter().filter(|m| **m == *C).count();
                    copies(&s.journal) == usize::from(s.learned)
                        && copies(&s.directory) == usize::from(s.learned)
                        && s.directory.contains(&ENTRY) != s.issuer_removed
                }),
            ]
        }
    }

    impl Narrated for Publication {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            path.iter()
                .filter_map(|(_, action)| action.map(|a| format!("{a:?}")))
                .collect::<Vec<_>>()
                .join(" -> ")
        }
    }

    #[test]
    fn settled_retry_repairs_publication_without_reissuing() {
        use Action::*;
        let model = Publication::default();
        let checker = harness::check(model);
        println!(
            "publication: {} states, maximum depth {}",
            checker.unique_state_count(),
            checker.max_depth()
        );
        checker.assert_properties();
        let submit = Submit(Witness::Settled);
        let path = harness::follow(
            model,
            &[
                submit,
                ToggleValidator,
                ToggleValidator,
                Publish,
                LoseReply,
                RetryConfirmation,
                ApplyRestrictions,
                Restart,
                StartStore,
                submit,
                Publish,
                ReachFloor,
                Participate,
                RemoveIssuer,
            ],
        );
        let end = harness::last(&path);
        assert!(end.participating);
        assert_eq!(end.directory, std::slice::from_ref(&*C));
        for (fault, property) in [
            (Fault::TrustIssuerId, VALID),
            (Fault::IgnoreWithdrawal, VALID),
            (Fault::FailOpen, VALID),
            (Fault::AppendDuplicate, DURABLE),
            (Fault::LoseJournal, DURABLE),
            (Fault::SkipRestrictions, READY),
            (Fault::SkipAssignment, READY),
            (Fault::WaitForNextChange, PROGRESS),
            (Fault::CacheContactsAtEnrollment, CONTACT),
            (Fault::SkipFloor, FLOOR),
        ] {
            harness::breaks(Publication(Variant::Proposed(fault)), property);
        }
    }
}

#[test]
fn eligibility_checks_both_bindings_before_conflict_projection() {
    let active = [ENTRY.clone()];
    assert!(!permits_grant(&ENTRY, &C, &[], &[]));
    assert!(!permits_grant(
        &ENTRY,
        &Member {
            id: ENTRY.id,
            ..C.clone()
        },
        &active,
        &[]
    ));
    for issuer in [
        Member {
            id: *FRESH_ID,
            ..ENTRY.clone()
        },
        Member {
            public_key: C.public_key,
            ..ENTRY.clone()
        },
        Member {
            waypost_key: C.waypost_key,
            ..ENTRY.clone()
        },
        Member {
            subnet: C.subnet,
            ..ENTRY.clone()
        },
    ] {
        assert!(!permits_grant(&issuer, &C, &active, &[]));
    }
    for member in [&*C, &*ENTRY] {
        for denial in [
            RemovedMember {
                id: member.id,
                public_key: None,
            },
            RemovedMember {
                id: *FRESH_ID,
                public_key: Some(member.public_key),
            },
        ] {
            assert!(!permits_grant(&ENTRY, &C, &active, &[denial]));
        }
    }
    // A competing allocation can already be visible in the local directory.
    let other = Member {
        id: *FRESH_ID,
        ..C.clone()
    };
    assert!(permits_grant(&ENTRY, &C, &[other, ENTRY.clone()], &[]));
}
