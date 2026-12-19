//! One receiver, C's live connections to it and one surviving publisher B. A has
//! stopped after B committed C's denial. The assignment model checks that
//! prefix, B's republication and the effect of knowing different keys.
//!
//! LocalMachine::forget (departure.rs), LocalMachine::register (register.rs) and
//! LocalMachine::receive_facts with LocalMachineRecord::review (directory.rs) share
//! finish_members (turns.rs). PeerUpdates::notice (waypost.rs) only prompts
//! Embedded::refresh to run visit::pull (waypost/visit.rs). Each read stages a
//! denial that Withdrawal::verified and Withdrawal::confirmed_by check
//! (waypost/directory.rs), and Apply calls the `import` that receive_facts calls
//! with LocalMachineRecord::contact as the fresh publisher check. Its staged
//! revision check is model-checked in assignment::publication.
//! A profile can enrich an assignment but cannot supply one (accepts_machine in
//! machine/mod.rs, assigned_peers in network/linux/wireguard.rs). ApplyPeer models
//! NetworkPlane::rebuild_latest selecting from the last record it saw, excluding
//! kernel and watch latency, and the endpoint writes poll_endpoints and
//! apply_choice make to peers of the previous plan. Closing the stream stands for
//! the record watchers that drop C (MeshIo::incoming through
//! RecordOwner::peer_disconnect, visit::Server::serve, Embedded::follow, mirror
//! admission), with the same latency excluded.
//! Original grants remain in members.json even after Forget; apply_directory
//! derives C's standing from the whole history. ReadGrant's filter stands for
//! review's and resume_membership's removes_member checks.
//! Approval (admit_removal, removal::verify) and owner authentication are inputs.
//!
//! Explore to a fixed point with one pending read, grant and peer plan each,
//! up to two approved Forgets, one disconnect and one receiver restart.
//! Restart also disconnects the feed. Replays can repeat.
//! Safety needs no fairness. Repair requires a full read and apply while B
//! remains eligible. No progress is promised during an indefinite partition.

use ployz_core::RemovedMember;
use ployz_decide::member_removal::{
    Import, Standing, import, merge, permits_grant, removes_member, standings,
};
use stateright::{Checker, Model, Property};

use crate::assignment::{C, ENTRY};
use crate::harness::{self, Narrated, Variant};

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Publisher {
    #[default]
    Pinned,
    Removed,
    EndpointChanged,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Owner {
    B,
    Impostor,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Feed {
    #[default]
    Connected,
    PromptedPull(Owner),
    Offline,
    Snapshot,
    Replayed,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Record {
    #[default]
    Pinned,
    Denied,
    Unpinned,
}

impl Record {
    fn restrictions(self) -> Vec<RemovedMember> {
        (self == Self::Denied)
            .then_some(RemovedMember {
                id: C.id,
                public_key: None,
            })
            .into_iter()
            .collect()
    }

    fn refuses(self) -> bool {
        removes_member(&self.restrictions(), C.id, Some(C.public_key))
    }

    fn routes(self) -> bool {
        self != Self::Unpinned
            && standings(std::slice::from_ref(&C), &self.restrictions()) == [Standing::Active]
    }

    fn deny(&mut self) {
        // Project the edit back to the single ID. A surviving pin is observable
        // even if the record also contains the denial.
        let mut removed = self.restrictions();
        let mut pins = (*self == Self::Pinned)
            .then(|| C.clone())
            .into_iter()
            .collect();
        merge(
            &mut removed,
            &mut pins,
            &[RemovedMember {
                id: C.id,
                public_key: None,
            }],
        );
        *self = if !pins.is_empty() {
            Self::Pinned
        } else if removes_member(&removed, C.id, None) {
            Self::Denied
        } else {
            Self::Unpinned
        };
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    record: Record,
    publisher: Publisher,
    feed: Feed,
    forgets: u8,
    pending_grant: bool,
    planned_peer: bool,
    applied_denied_peer: bool,
    restarted: bool,
    stream_open: bool,
    // History independent of the record under test.
    committed: bool,
    unauthorized: bool,
    accepted_after_commit: bool,
    refused_offline: bool,
    rejected_delayed: bool,
    repaired: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Forget,
    UnsignedForget,
    MissingFact,
    ReadPromptedPull(Owner),
    ChangePublisher(Publisher),
    Disconnect,
    ReadSnapshot,
    Apply,
    StaleProfile,
    PlanPeer,
    ApplyPeer,
    ReadGrant,
    PublishGrant,
    Register,
    CrashAndRestart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    AcceptUnsigned,
    TrustAbsence,
    TrustForgedOwner,
    TrustOldRoster,
    IgnoreEndpointChange,
    SkipSnapshot,
    SkipPromptedPull,
    KeepStream,
    TrustProfile,
    ApplyStalePlan,
    ExposeBeforeReplay,
    SkipGrantRecheck,
    TrustStaleGrant,
    RegisterClearsDenial,
    RequireConnection,
    VolatileDenial,
}

#[derive(Clone, Copy, Debug, Default)]
struct Removal(Variant<Fault>);

const AUTHORITY: &str = "only an approved Forget or a current authenticated publisher can remove";
const REFUSAL: &str =
    "a committed denial survives and excludes C from pins, streams and enrollment";
const WIREGUARD: &str = "no WireGuard application installs C after a committed denial";
const REPAIR: &str = "applying B's full snapshot repairs a missed denial";

impl Model for Removal {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            stream_open: true,
            ..State::default()
        }]
    }

    fn actions(&self, s: &State, actions: &mut Vec<Action>) {
        use Action::*;
        actions.extend([UnsignedForget, MissingFact, StaleProfile, Register]);
        if s.planned_peer {
            actions.push(ApplyPeer);
        } else if s.record == Record::Pinned {
            actions.push(PlanPeer);
        }
        if s.forgets < 2 {
            actions.push(Forget);
        }
        if !s.restarted {
            actions.push(CrashAndRestart);
        }
        if s.publisher == Publisher::Pinned {
            actions.extend([
                ChangePublisher(Publisher::Removed),
                ChangePublisher(Publisher::EndpointChanged),
            ]);
        }
        match s.feed {
            Feed::Connected | Feed::PromptedPull(_) => actions.push(Disconnect),
            Feed::Offline => actions.push(ReadSnapshot),
            Feed::Snapshot | Feed::Replayed => {}
        }
        if s.feed == Feed::Connected && s.publisher == Publisher::Pinned {
            actions.extend([
                ReadPromptedPull(Owner::B),
                ReadPromptedPull(Owner::Impostor),
            ]);
        }
        if matches!(s.feed, Feed::PromptedPull(_) | Feed::Snapshot) {
            actions.push(Apply);
        }
        actions.push(if s.pending_grant {
            PublishGrant
        } else {
            ReadGrant
        });
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        use Action::*;
        use Fault::*;
        let mut s = *last;
        let fault = self.0.proposal();
        let mut commit = false;
        match action {
            Forget => {
                s.forgets += 1;
                commit = true;
            }
            UnsignedForget => commit = fault == Some(AcceptUnsigned),
            MissingFact => commit = fault == Some(TrustAbsence),
            ChangePublisher(publisher) => s.publisher = publisher,
            Disconnect => s.feed = Feed::Offline,
            ReadPromptedPull(owner) => s.feed = Feed::PromptedPull(owner),
            ReadSnapshot => s.feed = Feed::Snapshot,
            Apply => {
                let authenticated = s.feed != Feed::PromptedPull(Owner::Impostor);
                let snapshot = s.feed == Feed::Snapshot;
                s.feed = if snapshot {
                    Feed::Replayed
                } else {
                    Feed::Connected
                };
                let current = s.publisher == Publisher::Pinned;
                let cached = !snapshot
                    && (fault == Some(TrustOldRoster)
                        || (fault == Some(IgnoreEndpointChange)
                            && s.publisher == Publisher::EndpointChanged));
                let skip = if snapshot {
                    SkipSnapshot
                } else {
                    SkipPromptedPull
                };
                let sender =
                    (authenticated || fault == Some(TrustForgedOwner)) && (current || cached);
                commit = import(0, 0, sender, snapshot) != Import::Refuse && fault != Some(skip);
                s.repaired |= snapshot && commit && !last.committed;
                s.rejected_delayed |= !snapshot && authenticated && !current && !commit;
            }
            StaleProfile => {
                if s.record == Record::Pinned || fault == Some(TrustProfile) {
                    s.accepted_after_commit |= s.committed;
                }
            }
            PlanPeer => s.planned_peer = true,
            ApplyPeer => {
                s.planned_peer = false;
                if s.record.routes() || fault == Some(ApplyStalePlan) {
                    s.applied_denied_peer |= s.committed;
                }
            }
            ReadGrant => {
                if !s.record.refuses() || fault == Some(TrustStaleGrant) {
                    s.pending_grant = true;
                    s.accepted_after_commit |= s.committed;
                }
            }
            PublishGrant => {
                s.pending_grant = false;
                let active = (s.publisher == Publisher::Pinned).then_some(&*ENTRY);
                if permits_grant(
                    &ENTRY,
                    &C,
                    active.map_or(&[], std::slice::from_ref),
                    &s.record.restrictions(),
                ) || fault == Some(SkipGrantRecheck)
                {
                    s.record = Record::Pinned;
                }
            }
            Register => {
                if fault == Some(RegisterClearsDenial) {
                    s.record = Record::Pinned;
                }
                if s.record.refuses()
                    && !(s.feed == Feed::Offline && fault == Some(RequireConnection))
                {
                    s.refused_offline |= s.feed == Feed::Offline;
                } else {
                    s.accepted_after_commit |= s.committed;
                }
            }
            CrashAndRestart => {
                s.restarted = true;
                s.planned_peer = false;
                if fault == Some(ExposeBeforeReplay) || s.record.routes() {
                    s.applied_denied_peer |= s.committed;
                }
                s.stream_open = false;
                s.pending_grant = false;
                s.feed = Feed::Offline;
                if fault == Some(VolatileDenial) && s.record == Record::Denied {
                    s.record = Record::Unpinned;
                }
            }
        }
        let authorized = action == Forget
            || (action == Apply
                && last.publisher == Publisher::Pinned
                && matches!(last.feed, Feed::Snapshot | Feed::PromptedPull(Owner::B)));
        s.committed |= authorized;
        if commit {
            s.unauthorized |= !authorized;
            s.record.deny();
            if fault != Some(KeepStream) {
                s.stream_open = false;
            }
        }
        (s != *last).then_some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(AUTHORITY, |_, s: &State| !s.unauthorized),
            Property::always(REFUSAL, |_, s: &State| {
                !s.committed || (s.record.refuses() && !s.stream_open && !s.accepted_after_commit)
            }),
            Property::always(WIREGUARD, |_, s: &State| !s.applied_denied_peer),
            Property::always(REPAIR, |_, s: &State| {
                s.feed != Feed::Replayed || s.publisher != Publisher::Pinned || s.record.refuses()
            }),
            Property::sometimes(
                "B lost eligibility between read and commit",
                |_, s: &State| s.rejected_delayed && !s.committed,
            ),
            Property::sometimes("a pull prompted by B closes the stream", |_, s: &State| {
                s.feed == Feed::Connected
                    && s.forgets == 0
                    && !s.restarted
                    && s.record.refuses()
                    && !s.stream_open
            }),
            Property::sometimes("only the snapshot supplied the denial", |_, s: &State| {
                s.repaired && s.record.refuses()
            }),
            Property::sometimes("Register refused while disconnected", |_, s: &State| {
                s.refused_offline
            }),
            Property::sometimes("Forget repeats with a grant in flight", |_, s: &State| {
                s.forgets == 2 && s.pending_grant
            }),
        ]
    }
}

impl Narrated for Removal {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(_, action)| action.map(|a| format!("{a:?}")))
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

#[test]
fn removal_survives_delayed_work_and_restart() {
    let model = Removal::default();
    let checker = harness::check(model);
    println!(
        "member_removal: {} states, maximum depth {}",
        checker.unique_state_count(),
        checker.max_depth()
    );
    checker.assert_properties();

    use Action::*;
    let path = harness::follow(
        model,
        &[
            PlanPeer,
            ReadGrant,
            Disconnect,
            ReadSnapshot,
            Apply,
            PublishGrant,
            ApplyPeer,
            CrashAndRestart,
            Register,
        ],
    );
    let end = harness::last(&path);
    assert!(end.refused_offline && end.record.refuses());
}

#[test]
fn broken_guards_have_counterexamples() {
    use Fault::*;
    for (fault, property) in [
        (AcceptUnsigned, AUTHORITY),
        (TrustAbsence, AUTHORITY),
        (TrustForgedOwner, AUTHORITY),
        (TrustOldRoster, AUTHORITY),
        (IgnoreEndpointChange, AUTHORITY),
        (SkipSnapshot, REPAIR),
        (SkipPromptedPull, REFUSAL),
        (KeepStream, REFUSAL),
        (TrustProfile, REFUSAL),
        (ApplyStalePlan, WIREGUARD),
        (ExposeBeforeReplay, WIREGUARD),
        (SkipGrantRecheck, REFUSAL),
        (TrustStaleGrant, REFUSAL),
        (RegisterClearsDenial, REFUSAL),
        (RequireConnection, REFUSAL),
        (VolatileDenial, REFUSAL),
    ] {
        harness::breaks(Removal(Variant::Proposed(fault)), property);
    }
}

mod volume_source {
    //! LocalMachineStore::volume_source_disconnect (record_watch.rs) watches
    //! machine.json and members.json. Read abstracts load_membership's combined
    //! view. DropPin is the source turning Disputed or this Server losing its own
    //! assignment, either of which makes mesh_member_at answer none.
    //! One permanent withdrawal and at most one unrelated edit can share a
    //! wake. Assume a wake after commit.
    //!
    //! Stop::watch_source (transfer.rs) polls the watch first. The pull can stall in
    //! open_stream or in receive_opened with a child, from VolumeStorage::pull_stream
    //! and its full-stream fallback (mirror.rs). Assume pending wakes are delivered,
    //! local work runs and the child exits on cancellation. No network progress,
    //! timeout or restart helps. Successful transfers and retries belong to
    //! volume_fence and volume_keep.

    use super::{Checker, Model, Narrated, Property, Record, Variant, harness};

    #[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
    enum Phase {
        #[default]
        Unarmed,
        Reading,
        LateArm,
        Waiting,
        Cancelling,
        Idle,
    }

    #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
    enum Withdrawal {
        Forget,
        DropPin,
    }

    #[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
    struct State {
        withdrawal: Option<Withdrawal>,
        phase: Phase,
        pending: bool,
        unrelated_edit: bool,
        child_alive: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Action {
        Withdraw(Withdrawal),
        EditOtherPeer,
        Arm,
        Read,
        SpawnChild,
        Wake,
        Reap,
        ReportIdle,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Fault {
        ArmAfterRead,
        SkipFirstRead,
        SkipReread,
        CancelOnAnyWake,
        IgnoreStopDuringPump,
        ReleaseBeforeReap,
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct Pull(Variant<Fault>);

    const STRANDED: &str = "a withdrawn source never leaves a pull waiting for another edit";
    const SURVIVOR: &str = "an unrelated edit keeps the pull running";
    const BUSY: &str = "a live child keeps the volume busy";

    impl Model for Pull {
        type State = State;
        type Action = Action;

        fn init_states(&self) -> Vec<State> {
            vec![State::default()]
        }

        fn actions(&self, s: &State, actions: &mut Vec<Action>) {
            use Action::*;
            use Phase::*;
            let fault = self.0.proposal();
            if s.withdrawal.is_none() {
                actions.extend([Withdraw(Withdrawal::Forget), Withdraw(Withdrawal::DropPin)]);
            }
            if !s.unrelated_edit {
                actions.push(EditOtherPeer);
            }
            match s.phase {
                Unarmed if fault == Some(Fault::ArmAfterRead) => actions.push(Read),
                Unarmed | LateArm => actions.push(Arm),
                Reading => actions.push(Read),
                Waiting => {
                    if s.pending {
                        actions.push(Wake);
                    }
                    if !s.child_alive {
                        actions.push(SpawnChild);
                    }
                }
                Cancelling if s.child_alive && fault != Some(Fault::ReleaseBeforeReap) => {
                    actions.push(Reap);
                }
                Cancelling => actions.push(ReportIdle),
                Idle => {}
            }
        }

        fn next_state(&self, last: &State, action: Action) -> Option<State> {
            use Action::*;
            use Fault::*;
            use Phase::*;
            let mut s = *last;
            let fault = self.0.proposal();
            if matches!(action, Withdraw(_) | EditOtherPeer) && matches!(s.phase, Reading | Waiting)
            {
                s.pending = true;
            }
            match action {
                Withdraw(loss) => s.withdrawal = Some(loss),
                EditOtherPeer => s.unrelated_edit = true,
                Arm => {
                    s.phase = if s.phase == LateArm || fault == Some(SkipFirstRead) {
                        Waiting
                    } else {
                        Reading
                    };
                }
                Read => {
                    let mut record = Record::Pinned;
                    match s.withdrawal {
                        Some(Withdrawal::Forget) => record.deny(),
                        Some(Withdrawal::DropPin) => record = Record::Unpinned,
                        None => {}
                    }
                    let ignores_stop = s.child_alive && fault == Some(IgnoreStopDuringPump);
                    s.phase = if record != Record::Pinned && !ignores_stop {
                        Cancelling
                    } else if s.phase == Unarmed {
                        LateArm
                    } else {
                        Waiting
                    };
                }
                SpawnChild => s.child_alive = true,
                Wake => {
                    s.pending = false;
                    s.phase = match fault {
                        Some(SkipReread) => Waiting,
                        Some(CancelOnAnyWake) => Cancelling,
                        _ => Reading,
                    };
                }
                Reap => s.child_alive = false,
                ReportIdle => s.phase = Idle,
            }
            Some(s)
        }

        fn properties(&self) -> Vec<Property<Self>> {
            use Phase::*;
            vec![
                Property::always(STRANDED, |_, s: &State| {
                    s.withdrawal.is_none() || s.phase != Waiting || s.pending
                }),
                Property::always(SURVIVOR, |_, s: &State| {
                    s.withdrawal.is_some() || !matches!(s.phase, Cancelling | Idle)
                }),
                Property::always(BUSY, |_, s: &State| !s.child_alive || s.phase != Idle),
                Property::eventually("the stalled receive becomes idle", |_, s: &State| {
                    s.phase == Idle
                }),
            ]
        }
    }

    impl Narrated for Pull {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            path.iter()
                .filter_map(|(_, action)| action.map(|a| format!("{a:?}")))
                .collect::<Vec<_>>()
                .join(" -> ")
        }
    }

    #[test]
    fn withdrawal_stops_a_stalled_pull() {
        let model = Pull::default();
        let checker = harness::check(model);
        println!(
            "volume_source: {} states, maximum depth {}",
            checker.unique_state_count(),
            checker.max_depth()
        );
        checker.assert_properties();

        use Action::*;
        let path = harness::follow(
            model,
            &[
                Arm,
                Read,
                SpawnChild,
                EditOtherPeer,
                Withdraw(Withdrawal::Forget),
                Wake,
                Read,
                Reap,
                ReportIdle,
            ],
        );
        assert_eq!(harness::last(&path).phase, Phase::Idle);
    }

    #[test]
    fn broken_source_watches_have_counterexamples() {
        use Fault::*;
        for (fault, property) in [
            (ArmAfterRead, STRANDED),
            (SkipFirstRead, STRANDED),
            (SkipReread, STRANDED),
            (CancelOnAnyWake, SURVIVOR),
            (IgnoreStopDuringPump, STRANDED),
            (ReleaseBeforeReap, BUSY),
        ] {
            harness::breaks(Pull(Variant::Proposed(fault)), property);
        }
    }
}
