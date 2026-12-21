//! The claims work takes on one Machine (`ployzd_core::machine::local_machine::turns`), and
//! what they order: a create of Service A, rotation writes and a removal of A's copies, an
//! In-write and a stop of Service B's copy, a key change that removes the caller's key, work
//! that runs alone, and membership work: a Register and a Forget of the Member it admits.
//!
//! Every claim list comes from `ployz_decide::order::Work::{admit, commit}`, as `turns.rs`
//! takes them: `finish_create` holds `Work::Create(s).admit()` for the work's life,
//! `finish_service`, `finish_keys`, `finish_members` and `finish_mutation` hold a work's
//! `admit` then its
//! `commit`, and `service_turn` holds `Work::Service(s).commit()` for one effect. Each
//! claim is a table: the switch, the create lock and the membership lock are mutexes, each
//! Service's claim is
//! an `RwLock` (`order.rs`'s `Claims`), and so is the gate (`admission_lock`). Every rotation
//! decision calls `CopyRotation::edge`. Each actor takes one step at a time:
//!
//! - **Create A** (`create_and_start` in container.rs): the create lock, the caller's
//!   access, `Lifecycle::checked_replaces`, which refuses the create when Docker no longer
//!   holds A0, Docker's create (the slow step, 10 to 22 s on a slow disk), then
//!   `put_created` (spec_store.rs), one transaction that writes the spec and records that
//!   A1 replaces A0 only if A0 is In or Held then. Then `service_turn`: A's claim and the
//!   gate shared, the caller's access again, and A1's start. Later the same caller writes
//!   A1 In (`rotation.rs` `write` under `finish_service`).
//! - **Retire A0**: an Out-write of A0 under `finish_service`, then `converge_now`'s
//!   Remove: the drain outside any claim (no step here: it reads nothing the model holds),
//!   `service_turn` (A's claim, keyed by Service ID, so A0 and a replacement A1 under
//!   another name share it), the caller's access, `leave_rotation`'s read for Gone with
//!   `Lifecycle::replaced`'s reads of the replacement record and A1's rotation and run,
//!   then `retire`'s Docker remove and record delete.
//! - **In-write B**: `finish_service(B)`, the caller's access, `rotation_turn`'s read of
//!   B1, and `set_rotation_from`'s compare-and-set.
//! - **Stop B1** and **Stop B2**: `converge_now`'s Stop through `stop_out_of_rotation`:
//!   `Leaving::withdraw` reads the copy and marks it withdrawn under B's claim shared
//!   (`Work::Withdraw(B).commit()`), then
//!   `stop_turn` (`Work::Stop(B).commit()`: B's claim and the gate, both shared), the
//!   caller's access, `Leaving::check`'s re-read, and Docker's stop. B2 is an old copy of
//!   B, Out, that a Deploy retires beside B1's stop.
//! - **Keys** (`finish_key_change` in switch.rs through `finish_keys`): the switch, the
//!   create lock and the gate exclusive, then the key write that removes the caller of the
//!   five actors above.
//! - **Alone** (`finish_mutation`, `Work::Whole`): the create lock and the gate exclusive,
//!   and one effect, by a caller the key change keeps.
//! - **Register** (`register` in register.rs through `finish_members`, `Work::Members`):
//!   the membership lock and the gate shared, the caller's access, `refuse_removed`'s check
//!   of the Member's removal, then the answer that admits it (`consume_join`, or the row
//!   write of a confirmed join).
//! - **Forget** (`forget` in departure.rs through `finish_members`): the same claims, the
//!   caller's access, then `remove_members` and the row's delete, and the answer.
//!
//! The key change removes the caller of every actor but Alone. A join approval takes the
//! same claims as a Register and orders nothing they don't, so it has no actor. Register
//! and Forget run in a second configuration in place of Retire A0, In-write B and B's
//! stops, which they order nothing against; all nine at once are too many to explore.
//!
//! A0 starts In or Held and running; B1 starts Pending and running. Each `RwLock` is
//! modelled two ways: any free side may be taken, and, as tokio's fair `RwLock` does, a
//! writer that found the lock held keeps new readers out while it stays held.
//!
//! Out of scope: the replicated reads `guard_reads` makes before the claim and the peer
//! round trips of `LastIn`, a listing's adoption (`adopt_unrotated`, which the
//! compare-and-set covers), the installation guard and `close_when_idle`, the switch held
//! by a Volume step across a create, a crash, stops of A1, whose withdraw takes A's claim
//! shared as Stop B1's does B's, a Volume delete by its copy (`Work::VolumeDelete`), whose
//! claims are the key change's, and an in-place update's `update_turn` (spec_store.rs),
//! taken last under the gate shared.

use std::fmt::{self, Write as _};

use ployz_core::{CopyRotation, DeploymentLogId, RotationEdge, RotationTarget};
use ployz_decide::order::{Claim, Side, Work};
use stateright::{Model, Property};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Service {
    A,
    B,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Actor {
    Create,
    Retire,
    InB,
    StopB1,
    StopB2,
    Keys,
    Alone,
    Register,
    Forget,
}

const ACTORS: [Actor; 9] = [
    Actor::Create,
    Actor::Retire,
    Actor::InB,
    Actor::StopB1,
    Actor::StopB2,
    Actor::Keys,
    Actor::Alone,
    Actor::Register,
    Actor::Forget,
];

impl Actor {
    const fn index(self) -> usize {
        self as usize
    }

    const fn bit(self) -> u16 {
        1 << self as u8
    }

    /// Whether the key change removes this actor's caller.
    const fn removed_caller(self) -> bool {
        matches!(
            self,
            Self::Create
                | Self::Retire
                | Self::InB
                | Self::StopB1
                | Self::StopB2
                | Self::Register
                | Self::Forget
        )
    }
}

/// A0 is A's old copy, A1 the copy Create A makes in its place, B1 B's new copy and B2
/// B's old one.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Copy {
    A0,
    A1,
    B1,
    B2,
}

impl Copy {
    const fn index(self) -> usize {
        self as usize
    }
}

/// A recorded rotation; `None` in a state is no row, which reads Pending.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Rot {
    Pending,
    In,
    Held,
    Out,
}

fn run() -> DeploymentLogId {
    DeploymentLogId::parse("deploy-7").expect("a run ID")
}

impl Rot {
    fn core(self) -> CopyRotation {
        match self {
            Self::Pending => CopyRotation::Pending,
            Self::In => CopyRotation::In,
            Self::Held => CopyRotation::Held(run()),
            Self::Out => CopyRotation::Out,
        }
    }

    const fn of(rotation: &CopyRotation) -> Self {
        match rotation {
            CopyRotation::Pending => Self::Pending,
            CopyRotation::In => Self::In,
            CopyRotation::Held(_) => Self::Held,
            CopyRotation::Out => Self::Out,
        }
    }

    /// spec_store.rs `slotted`: what the copy's slot routes.
    const fn slotted(self) -> bool {
        matches!(self, Self::In | Self::Held)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    In,
    Out,
    Stopped,
    Gone,
}

impl Want {
    fn target(self) -> RotationTarget {
        match self {
            Self::In => RotationTarget::In { run: None },
            Self::Out => RotationTarget::Out,
            Self::Stopped => RotationTarget::Stopped,
            Self::Gone => RotationTarget::Gone,
        }
    }
}

/// One step of an actor, each a statement of the code the module doc names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
    /// Wait for one claim, then hold it.
    Acquire(Claim<Service>),
    /// `checked_under`: the caller's access against the keys as they stand.
    Check,
    /// [`Broken::RecordReadBeforeCreate`]: A0's rotation, read before Docker's create.
    ReadEarly,
    /// `checked_replaces`: the create is refused when Docker no longer holds A0.
    CheckReplaces,
    /// Docker's create of A1: the slow step.
    DockerCreate,
    /// `put_created`: the spec and, when A0 is In or Held, the replacement record.
    PutCreated,
    StartA1,
    /// `rotation_turn`, refused when the edge to the want is refused or an In want's copy
    /// no longer runs; for Gone, also `Lifecycle::replaced`'s reads.
    Read(Copy, Want),
    /// `set_rotation_from`: the edge from the read rotation, written only if the row
    /// still holds what was read.
    Write(Copy, Want),
    /// `Leaving::withdraw`: the copy's rotation read and its withdrawal mark, under the
    /// Service's claim shared.
    Withdraw(Copy),
    /// Docker stops the copy.
    Stop(Copy),
    /// `retire`: Docker removes A0, with its anonymous volumes when `replaced` said so,
    /// and its records go.
    RemoveA0,
    /// The key change removes the other actors' caller.
    WriteKeys,
    AloneEffect,
    /// `refuse_removed`: the Register is refused when this Machine recorded the Member
    /// removed.
    RefuseRemoved,
    /// The Register's answer: the join consumed, or the confirmed joiner's row written.
    AdmitMember,
    /// `remove_members` and the row's delete.
    ForgetMember,
    /// Every claim the actor holds is dropped.
    Release,
    /// Drops the claims it holds and goes on: the withdrawal's claim, before the stop's.
    Unclaim,
}

/// One change to the code as it ships, each removing a guard this model shows is needed.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Broken {
    /// The Machine-wide admission turn this design replaced: every piece of work holds
    /// the claims of work that runs alone, a create across Docker's create and its start.
    OneTurn,
    /// A key change takes the switch and the gate, not the create lock.
    KeysWithoutCreates,
    /// A key change takes the gate before the create lock, against [`Claim`]'s order.
    KeysGateFirst,
    /// The create reads the replaced copy's rotation before Docker's create, as the check
    /// of the replaced copy once did, and records the replacement on that read.
    RecordReadBeforeCreate,
    /// A rotation write, start, stop or removal takes the gate alone, not its Service's
    /// claim, and `set_rotation_from` writes without comparing.
    NoServiceTurn,
    /// Membership work runs alone (`Work::Whole`), as it did before it had its own claim.
    MembersAlone,
    /// Membership work takes the gate shared alone, not the membership lock.
    NoMembersClaim,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Run {
    pc: u8,
    refused: bool,
    /// The rotation this actor last read and the copy's version then.
    read: Option<(Option<Rot>, u8)>,
}

/// An `RwLock`'s holders.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Rw {
    /// One bit per actor.
    readers: u16,
    writer: Option<Actor>,
}

impl Rw {
    fn held(self) -> bool {
        self.readers != 0 || self.writer.is_some()
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    runs: [Run; 9],
    switch: Option<Actor>,
    creates: Option<Actor>,
    members: Option<Actor>,
    /// The stop slots, modelled as one: the tightest the daemon could set.
    stops: Option<Actor>,
    service_a: Rw,
    service_b: Rw,
    gate: Rw,
    rotations: [Option<Rot>; 4],
    /// Ghost: bumped on each write or delete of a copy's rotation.
    versions: [u8; 4],
    a1_running: bool,
    b1_running: bool,
    b2_running: bool,
    b1_withdrawn: bool,
    /// The record that A1 takes A0's place.
    replacement: bool,
    early: Option<Rot>,
    /// What `replaced` decided for the removal under way.
    drop_volumes: bool,
    caller_trusted: bool,
    keys_returned: bool,
    /// Ghost: an effect for the removed caller ran once the key change returned.
    effect_after_keys: bool,
    /// Ghost: a write, stop or removal acted on a rotation another write changed since its
    /// read.
    stale_effect: bool,
    /// Ghost: a replacement was recorded while A0 was neither In nor Held.
    recorded_unslotted: bool,
    /// Ghost: A0's volumes went while A1 was not running In or Held.
    dropped_unslotted: bool,
    /// Ghost: an In-write landed on a copy whose stop had passed its check and not yet
    /// stopped it.
    in_between_stop: bool,
    stops_overlapped: bool,
    in_write_during_create: bool,
    record_skipped: bool,
    /// Ghost: `checked_replaces` refused the create because A0 was removed.
    replaced_gone: bool,
    recorded: bool,
    volumes_dropped: bool,
    volumes_kept_with_record: bool,
    stop_refused_for_in: bool,
    /// This Machine recorded the Member removed.
    member_removed: bool,
    /// Ghost: a Register admitted the Member after a Forget recorded it removed.
    admitted_after_forget: bool,
    register_during_create: bool,
    register_refused_removed: bool,
}

impl State {
    fn run(&self, actor: Actor) -> &Run {
        self.runs.get(actor.index()).expect("an actor")
    }

    fn run_mut(&mut self, actor: Actor) -> &mut Run {
        self.runs.get_mut(actor.index()).expect("an actor")
    }

    fn rotation(&self, copy: Copy) -> Option<Rot> {
        *self.rotations.get(copy.index()).expect("a copy")
    }

    fn version(&self, copy: Copy) -> u8 {
        *self.versions.get(copy.index()).expect("a copy")
    }

    fn set_rotation(&mut self, copy: Copy, rotation: Option<Rot>) {
        *self.rotations.get_mut(copy.index()).expect("a copy") = rotation;
        *self.versions.get_mut(copy.index()).expect("a copy") += 1;
    }

    const fn running(&self, copy: Copy) -> bool {
        match copy {
            Copy::A0 => self.rotations[0].is_some(),
            Copy::A1 => self.a1_running,
            Copy::B1 => self.b1_running,
            Copy::B2 => self.b2_running,
        }
    }

    fn release(&mut self, actor: Actor) {
        for lock in [
            &mut self.switch,
            &mut self.creates,
            &mut self.members,
            &mut self.stops,
        ] {
            if *lock == Some(actor) {
                *lock = None;
            }
        }
        for rw in [&mut self.service_a, &mut self.service_b, &mut self.gate] {
            if rw.writer == Some(actor) {
                rw.writer = None;
            }
            rw.readers &= !actor.bit();
        }
    }

    const fn rw(&self, claim: &Claim<Service>) -> Option<&Rw> {
        match claim {
            Claim::Service(Service::A, _) => Some(&self.service_a),
            Claim::Service(Service::B, _) => Some(&self.service_b),
            Claim::Gate(_) => Some(&self.gate),
            Claim::Switch | Claim::Creates | Claim::Members | Claim::Stops => None,
        }
    }
}

#[derive(Clone)]
struct MachineOrder {
    broken: Option<Broken>,
    /// A writer waiting at an `RwLock` keeps new readers out, as tokio's does.
    fair_gate: bool,
    /// Register and Forget run, and Retire A0, In-write B and B's stops don't: membership
    /// work orders nothing against those, and the nine together are too many to explore.
    members: bool,
    scripts: [Vec<Op>; 9],
}

impl fmt::Debug for MachineOrder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "MachineOrder {{ broken: {:?}, fair_gate: {}, members: {} }}",
            self.broken, self.fair_gate, self.members
        )
    }
}

fn acquire(claims: Vec<Claim<Service>>) -> impl Iterator<Item = Op> {
    claims.into_iter().map(Op::Acquire)
}

fn claim_all(work: &Work<Service>) -> Vec<Claim<Service>> {
    work.admit().into_iter().chain(work.commit()).collect()
}

impl MachineOrder {
    fn new(broken: Option<Broken>, fair_gate: bool, members: bool) -> Self {
        let mut model = Self {
            broken,
            fair_gate,
            members,
            scripts: Default::default(),
        };
        model.scripts = model.scripts();
        model
    }

    fn has(&self, broken: Broken) -> bool {
        self.broken == Some(broken)
    }

    fn commit(&self, work: &Work<Service>) -> Vec<Claim<Service>> {
        let mut claims = work.commit();
        if self.has(Broken::NoServiceTurn) {
            claims.retain(|claim| !matches!(claim, Claim::Service(..)));
        }
        claims
    }

    /// `finish_service`, `finish_keys`, `finish_members` and `finish_mutation`:
    /// `claim_all`.
    fn finish(&self, work: &Work<Service>) -> Vec<Claim<Service>> {
        if self.has(Broken::OneTurn) && *work != Work::Keys
            || self.has(Broken::MembersAlone) && *work == Work::Members
        {
            return claim_all(&Work::Whole);
        }
        if self.has(Broken::NoMembersClaim) && *work == Work::Members {
            return self.commit(work);
        }
        let mut claims: Vec<_> = work.admit().into_iter().chain(self.commit(work)).collect();
        if self.has(Broken::KeysWithoutCreates) && *work == Work::Keys {
            claims.retain(|claim| *claim != Claim::Creates);
        }
        if self.has(Broken::KeysGateFirst) && *work == Work::Keys {
            claims.sort_by_key(|claim| *claim != Claim::Gate(Side::Exclusive));
        }
        claims
    }

    /// `finish_create`.
    fn create_admit(&self) -> Vec<Claim<Service>> {
        if self.has(Broken::OneTurn) {
            claim_all(&Work::Whole)
        } else {
            Work::Create(Service::A).admit()
        }
    }

    /// `Admission::service_turn` for the start after a create.
    fn create_commit(&self) -> Vec<Claim<Service>> {
        if self.has(Broken::OneTurn) {
            Vec::new()
        } else {
            self.commit(&Work::Create(Service::A))
        }
    }

    /// `Installed::service_turn` for `Work::Service` and `stop_turn` for `Work::Stop`,
    /// both of which the old code took as `exclusive_turn`.
    fn turn(&self, work: &Work<Service>) -> Vec<Claim<Service>> {
        if self.has(Broken::OneTurn) {
            claim_all(&Work::Whole)
        } else {
            self.commit(work)
        }
    }

    fn stop(&self, copy: Copy) -> Vec<Op> {
        acquire(self.commit(&Work::Withdraw(Service::B)))
            .chain([Op::Withdraw(copy), Op::Unclaim])
            .chain(acquire(self.turn(&Work::Stop(Service::B))))
            .chain([
                Op::Check,
                Op::Read(copy, Want::Stopped),
                Op::Stop(copy),
                Op::Release,
            ])
            .collect()
    }

    fn scripts(&self) -> [Vec<Op>; 9] {
        let create = acquire(self.create_admit())
            .chain([Op::Check])
            .chain(
                self.has(Broken::RecordReadBeforeCreate)
                    .then_some(Op::ReadEarly),
            )
            .chain([Op::CheckReplaces, Op::DockerCreate, Op::PutCreated])
            .chain(acquire(self.create_commit()))
            .chain([Op::Check, Op::StartA1, Op::Release])
            .chain(acquire(self.finish(&Work::Service(Service::A))))
            .chain([
                Op::Check,
                Op::Read(Copy::A1, Want::In),
                Op::Write(Copy::A1, Want::In),
                Op::Release,
            ])
            .collect();
        let retire = acquire(self.finish(&Work::Service(Service::A)))
            .chain([
                Op::Check,
                Op::Read(Copy::A0, Want::Out),
                Op::Write(Copy::A0, Want::Out),
                Op::Release,
            ])
            .chain(acquire(self.turn(&Work::Service(Service::A))))
            .chain([
                Op::Check,
                Op::Read(Copy::A0, Want::Gone),
                Op::RemoveA0,
                Op::Release,
            ])
            .collect();
        let in_b = acquire(self.finish(&Work::Service(Service::B)))
            .chain([
                Op::Check,
                Op::Read(Copy::B1, Want::In),
                Op::Write(Copy::B1, Want::In),
                Op::Release,
            ])
            .collect();
        let keys = acquire(self.finish(&Work::Keys))
            .chain([Op::WriteKeys, Op::Release])
            .collect();
        let alone = acquire(self.finish(&Work::Whole))
            .chain([Op::AloneEffect, Op::Release])
            .collect();
        let register = acquire(self.finish(&Work::Members))
            .chain([Op::Check, Op::RefuseRemoved, Op::AdmitMember, Op::Release])
            .collect();
        let forget = acquire(self.finish(&Work::Members))
            .chain([Op::Check, Op::ForgetMember, Op::Release])
            .collect();
        let [retire, in_b, stop_b1, stop_b2, register, forget] = if self.members {
            [
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                register,
                forget,
            ]
        } else {
            [
                retire,
                in_b,
                self.stop(Copy::B1),
                self.stop(Copy::B2),
                Vec::new(),
                Vec::new(),
            ]
        };
        [
            create, retire, in_b, stop_b1, stop_b2, keys, alone, register, forget,
        ]
    }

    fn script(&self, actor: Actor) -> &[Op] {
        self.scripts.get(actor.index()).expect("a script")
    }

    /// The step `actor` takes next, or `None` once it ended.
    fn op(&self, state: &State, actor: Actor) -> Option<&Op> {
        let run = state.run(actor);
        if run.refused {
            return None;
        }
        self.script(actor).get(usize::from(run.pc))
    }

    fn at(&self, state: &State, actor: Actor, op: &Op) -> bool {
        self.op(state, actor) == Some(op)
    }

    /// Create A is in Docker's create.
    fn creating(&self, state: &State) -> bool {
        self.at(state, Actor::Create, &Op::DockerCreate)
    }

    /// Who keeps `actor` from taking `claim` now; empty when it may.
    fn holders(&self, state: &State, actor: Actor, claim: &Claim<Service>) -> Vec<Actor> {
        let Some(rw) = state.rw(claim) else {
            let lock = match claim {
                Claim::Switch => state.switch,
                Claim::Creates => state.creates,
                Claim::Members => state.members,
                Claim::Stops => state.stops,
                Claim::Service(..) | Claim::Gate(_) => None,
            };
            return lock.into_iter().collect();
        };
        let mut holders: Vec<Actor> = rw.writer.into_iter().collect();
        match claim {
            Claim::Service(_, Side::Exclusive) | Claim::Gate(Side::Exclusive) => holders.extend(
                ACTORS
                    .into_iter()
                    .filter(|reader| rw.readers & reader.bit() != 0),
            ),
            // A writer queues only behind a lock someone holds; one that finds it free
            // takes it, so a reader arriving then races it either way.
            Claim::Service(service, Side::Shared) if self.fair_gate && rw.held() => {
                let writer = Claim::Service(*service, Side::Exclusive);
                holders.extend(self.waiting(state, actor, &writer));
            }
            Claim::Gate(Side::Shared) if self.fair_gate && rw.held() => {
                holders.extend(self.waiting(state, actor, &Claim::Gate(Side::Exclusive)));
            }
            Claim::Service(_, Side::Shared)
            | Claim::Gate(Side::Shared)
            | Claim::Switch
            | Claim::Creates
            | Claim::Members
            | Claim::Stops => {}
        }
        holders
    }

    /// The actors other than `actor` waiting to take `claim`.
    fn waiting(&self, state: &State, actor: Actor, claim: &Claim<Service>) -> Vec<Actor> {
        let waits = Op::Acquire(claim.clone());
        ACTORS
            .into_iter()
            .filter(|other| *other != actor && self.at(state, *other, &waits))
            .collect()
    }

    fn enabled(&self, state: &State, actor: Actor) -> bool {
        match self.op(state, actor) {
            None => false,
            Some(Op::Acquire(claim)) => self.holders(state, actor, claim).is_empty(),
            Some(_) => true,
        }
    }

    fn all_done(&self, state: &State) -> bool {
        ACTORS
            .into_iter()
            .all(|actor| self.op(state, actor).is_none())
    }

    fn no_one_stuck(&self, state: &State) -> bool {
        self.all_done(state) || ACTORS.into_iter().any(|actor| self.enabled(state, actor))
    }

    /// Whether In-write B waits for a claim a create of Service A holds in Docker's create.
    fn in_write_behind_create(&self, state: &State) -> bool {
        let Some(Op::Acquire(claim)) = self.op(state, Actor::InB) else {
            return false;
        };
        self.creating(state)
            && self
                .holders(state, Actor::InB, claim)
                .contains(&Actor::Create)
    }

    /// Whether the membership `actor` waits for a claim a create of Service A holds in
    /// Docker's create.
    fn membership_behind_create(&self, state: &State, actor: Actor) -> bool {
        let Some(Op::Acquire(claim)) = self.op(state, actor) else {
            return false;
        };
        self.creating(state) && self.holders(state, actor, claim).contains(&Actor::Create)
    }

    fn waits_on_create(&self, state: &State, actor: Actor) -> bool {
        self.at(state, actor, &Op::Acquire(Claim::Creates))
            && state.creates == Some(Actor::Create)
            && self.creating(state)
    }

    fn effect(state: &mut State, actor: Actor) {
        state.effect_after_keys |= actor.removed_caller() && state.keys_returned;
    }

    /// The effect relies on the read `actor` made of `copy` under its turn.
    fn relies_on_read(state: &mut State, actor: Actor, copy: Copy) {
        let read = state.run(actor).read.expect("a read before the effect");
        state.stale_effect |= read.1 != state.version(copy);
    }

    fn refuse(state: &mut State, actor: Actor) {
        state.release(actor);
        state.run_mut(actor).refused = true;
        if actor == Actor::StopB1 {
            state.b1_withdrawn = false;
        }
    }

    fn take(state: &mut State, actor: Actor, claim: &Claim<Service>) {
        let rw = match claim {
            Claim::Switch => return state.switch = Some(actor),
            Claim::Creates => return state.creates = Some(actor),
            Claim::Members => return state.members = Some(actor),
            Claim::Stops => return state.stops = Some(actor),
            Claim::Service(Service::A, _) => &mut state.service_a,
            Claim::Service(Service::B, _) => &mut state.service_b,
            Claim::Gate(_) => &mut state.gate,
        };
        match claim {
            Claim::Service(_, Side::Shared) | Claim::Gate(Side::Shared) => {
                rw.readers |= actor.bit();
            }
            Claim::Service(_, Side::Exclusive)
            | Claim::Gate(Side::Exclusive)
            | Claim::Switch
            | Claim::Creates
            | Claim::Members
            | Claim::Stops => rw.writer = Some(actor),
        }
    }

    /// Whether both stops of Service B hold its claim at once.
    fn stops_overlap(state: &State) -> bool {
        let both = Actor::StopB1.bit() | Actor::StopB2.bit();
        state.service_b.readers & both == both
    }
}

impl Model for MachineOrder {
    type State = State;
    type Action = Actor;

    fn init_states(&self) -> Vec<State> {
        [Rot::In, Rot::Held]
            .into_iter()
            .map(|a0| State {
                runs: [Run::default(); 9],
                switch: None,
                creates: None,
                members: None,
                stops: None,
                service_a: Rw::default(),
                service_b: Rw::default(),
                gate: Rw::default(),
                rotations: [Some(a0), None, None, Some(Rot::Out)],
                versions: [0; 4],
                a1_running: false,
                b1_running: true,
                b2_running: true,
                b1_withdrawn: false,
                replacement: false,
                early: None,
                drop_volumes: false,
                caller_trusted: true,
                keys_returned: false,
                effect_after_keys: false,
                stale_effect: false,
                recorded_unslotted: false,
                dropped_unslotted: false,
                in_between_stop: false,
                stops_overlapped: false,
                in_write_during_create: false,
                record_skipped: false,
                replaced_gone: false,
                recorded: false,
                volumes_dropped: false,
                volumes_kept_with_record: false,
                stop_refused_for_in: false,
                member_removed: false,
                admitted_after_forget: false,
                register_during_create: false,
                register_refused_removed: false,
            })
            .collect()
    }

    fn actions(&self, state: &State, actions: &mut Vec<Actor>) {
        actions.extend(
            ACTORS
                .into_iter()
                .filter(|actor| self.enabled(state, *actor)),
        );
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per step of the code, each short"
    )]
    fn next_state(&self, last: &State, actor: Actor) -> Option<State> {
        let mut state = last.clone();
        let op = self.op(&state, actor)?.clone();
        state.run_mut(actor).pc += 1;
        match op {
            Op::Acquire(claim) => {
                Self::take(&mut state, actor, &claim);
                state.stops_overlapped |= Self::stops_overlap(&state);
            }
            Op::Check => {
                if actor.removed_caller() && !state.caller_trusted {
                    Self::refuse(&mut state, actor);
                }
            }
            Op::ReadEarly => state.early = state.rotation(Copy::A0),
            Op::CheckReplaces => {
                if !state.running(Copy::A0) {
                    state.replaced_gone = true;
                    Self::refuse(&mut state, actor);
                }
            }
            Op::DockerCreate => Self::effect(&mut state, actor),
            Op::PutCreated => {
                Self::effect(&mut state, actor);
                let basis = if self.has(Broken::RecordReadBeforeCreate) {
                    state.early
                } else {
                    state.rotation(Copy::A0)
                };
                if basis.is_some_and(Rot::slotted) {
                    state.replacement = true;
                    state.recorded = true;
                    state.recorded_unslotted |= !state.rotation(Copy::A0).is_some_and(Rot::slotted);
                } else {
                    state.record_skipped = true;
                }
            }
            Op::StartA1 => {
                Self::effect(&mut state, actor);
                state.a1_running = true;
            }
            Op::Read(copy, want) => {
                let read = state.rotation(copy);
                let refused = matches!(
                    read.unwrap_or(Rot::Pending).core().edge(&want.target()),
                    RotationEdge::Refused(_)
                ) || (want == Want::In && !state.running(copy));
                if refused {
                    state.stop_refused_for_in |= actor == Actor::StopB1 && state.b1_withdrawn;
                    Self::refuse(&mut state, actor);
                } else {
                    state.run_mut(actor).read = Some((read, state.version(copy)));
                    if want == Want::Gone {
                        state.drop_volumes = state.replacement
                            && state.rotation(Copy::A1).is_some_and(Rot::slotted)
                            && state.a1_running;
                    }
                }
            }
            Op::Write(copy, want) => {
                let read = state.run(actor).read.expect("a read before the write").0;
                if !self.has(Broken::NoServiceTurn) && state.rotation(copy) != read {
                    Self::refuse(&mut state, actor);
                } else {
                    Self::effect(&mut state, actor);
                    Self::relies_on_read(&mut state, actor, copy);
                    let RotationEdge::Write(to) =
                        read.unwrap_or(Rot::Pending).core().edge(&want.target())
                    else {
                        unreachable!("the read passed the edge")
                    };
                    state.set_rotation(copy, Some(Rot::of(&to)));
                    state.in_write_during_create |= actor == Actor::InB && self.creating(last);
                    state.in_between_stop |= to == CopyRotation::In
                        && [Actor::StopB1, Actor::StopB2]
                            .into_iter()
                            .any(|stop| self.at(last, stop, &Op::Stop(copy)));
                }
            }
            Op::Withdraw(copy) => {
                let read = state.rotation(copy).unwrap_or(Rot::Pending);
                if matches!(
                    read.core().edge(&Want::Stopped.target()),
                    RotationEdge::Refused(_)
                ) {
                    Self::refuse(&mut state, actor);
                } else {
                    state.b1_withdrawn |= copy == Copy::B1;
                }
            }
            Op::Stop(copy) => {
                Self::effect(&mut state, actor);
                Self::relies_on_read(&mut state, actor, copy);
                match copy {
                    Copy::B1 => state.b1_running = false,
                    Copy::B2 => state.b2_running = false,
                    Copy::A0 | Copy::A1 => unreachable!("only B's copies stop"),
                }
            }
            Op::RemoveA0 => {
                Self::effect(&mut state, actor);
                Self::relies_on_read(&mut state, actor, Copy::A0);
                if state.drop_volumes {
                    state.volumes_dropped = true;
                    state.dropped_unslotted |=
                        !(state.a1_running && state.rotation(Copy::A1).is_some_and(Rot::slotted));
                } else {
                    state.volumes_kept_with_record |= state.replacement;
                }
                state.set_rotation(Copy::A0, None);
                state.replacement = false;
            }
            Op::WriteKeys => state.caller_trusted = false,
            Op::AloneEffect => {}
            Op::RefuseRemoved => {
                if state.member_removed {
                    state.register_refused_removed = true;
                    Self::refuse(&mut state, actor);
                }
            }
            Op::AdmitMember => {
                Self::effect(&mut state, actor);
                state.admitted_after_forget |= state.member_removed;
                state.register_during_create |= self.creating(last);
            }
            Op::ForgetMember => {
                Self::effect(&mut state, actor);
                state.member_removed = true;
            }
            Op::Unclaim => state.release(actor),
            Op::Release => {
                state.release(actor);
                match actor {
                    Actor::Keys => state.keys_returned = true,
                    Actor::StopB1 => state.b1_withdrawn = false,
                    Actor::Create
                    | Actor::Retire
                    | Actor::InB
                    | Actor::StopB2
                    | Actor::Alone
                    | Actor::Register
                    | Actor::Forget => {}
                }
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(NO_DEADLOCK, |model: &Self, state: &State| {
                model.no_one_stuck(state)
            }),
            Property::always(NOT_BEHIND_CREATE, |model: &Self, state: &State| {
                !model.in_write_behind_create(state)
            }),
            Property::always(NO_EFFECT_AFTER_KEYS, |_, state: &State| {
                !state.effect_after_keys
            }),
            Property::always(RECORD_SLOTTED, |_, state: &State| !state.recorded_unslotted),
            Property::always(DROP_WHILE_ROUTED, |_, state: &State| {
                !state.dropped_unslotted
            }),
            Property::always(ROTATION_TURN, |_, state: &State| !state.stale_effect),
            Property::always(NO_IN_BETWEEN_STOP, |_, state: &State| {
                !state.in_between_stop
            }),
            Property::always(MEMBERS_NOT_BEHIND_CREATE, |model: &Self, state: &State| {
                [Actor::Register, Actor::Forget]
                    .into_iter()
                    .all(|actor| !model.membership_behind_create(state, actor))
            }),
            Property::always(NO_JOIN_AFTER_FORGET, |_, state: &State| {
                !state.admitted_after_forget
            }),
            Property::sometimes(
                "the key change waits for the create under way, holding the switch",
                |model: &Self, state: &State| {
                    state.switch == Some(Actor::Keys) && model.waits_on_create(state, Actor::Keys)
                },
            ),
            Property::sometimes(
                "work that runs alone waits for the create under way",
                |model: &Self, state: &State| model.waits_on_create(state, Actor::Alone),
            ),
            Property::sometimes(
                "a create's start is refused once the key change removed its caller",
                |_, state: &State| {
                    state.run(Actor::Create).refused
                        && state.keys_returned
                        && state.rotation(Copy::A1).is_none()
                        && !state.a1_running
                },
            ),
            Property::sometimes("the replacement is recorded", |_, state: &State| {
                state.recorded
            }),
        ];
        if self.members {
            properties.extend([
                Property::sometimes(
                    "a Register admits the Member while Service A's create is in Docker's create",
                    |_, state: &State| state.register_during_create,
                ),
                Property::sometimes(
                    "a Register is refused on the removal a Forget recorded",
                    |_, state: &State| state.register_refused_removed,
                ),
            ]);
        } else {
            properties.extend([
                Property::sometimes(STOPS_OVERLAP, |_, state: &State| state.stops_overlapped),
                Property::sometimes(
                    "every piece of work ends with its effects, but one of B1's In-write and stop",
                    |model: &Self, state: &State| {
                        let refused: Vec<Actor> = ACTORS
                            .into_iter()
                            .filter(|actor| state.run(*actor).refused)
                            .collect();
                        model.all_done(state) && (refused == [Actor::InB] || refused == [Actor::StopB1])
                    },
                ),
                Property::sometimes(IN_WRITE_DURING_CREATE, |_, state: &State| {
                    state.in_write_during_create
                }),
                Property::sometimes(
                    "a create whose replaced copy went Out during Docker's create records no replacement",
                    |_, state: &State| {
                        state.record_skipped && state.rotation(Copy::A0) == Some(Rot::Out)
                    },
                ),
                Property::sometimes(
                    "a create whose replaced copy was removed first is refused before Docker's create",
                    |_, state: &State| state.replaced_gone && !state.a1_running,
                ),
                Property::sometimes(VOLUMES_DROPPED, |_, state: &State| state.volumes_dropped),
                Property::sometimes(
                    "a removal keeps A0's volumes while A1 is recorded but not yet In",
                    |_, state: &State| state.volumes_kept_with_record,
                ),
                Property::sometimes(
                    "a stop is refused under its turn because an In-write landed after its withdraw",
                    |_, state: &State| state.stop_refused_for_in,
                ),
            ]);
        }
        properties
    }
}

const NO_DEADLOCK: &str = "no state leaves work unfinished with every actor waiting";
const NOT_BEHIND_CREATE: &str = "an In-write for Service B never waits on a claim a create of Service A holds in Docker's create";
const NO_EFFECT_AFTER_KEYS: &str =
    "once the key change returned, no effect runs for the caller it removed";
const RECORD_SLOTTED: &str = "a replacement is recorded only while the replaced copy is In or Held";
const DROP_WHILE_ROUTED: &str =
    "a removal drops the replaced copy's volumes only while its replacement runs In or Held";
const ROTATION_TURN: &str =
    "a write, stop or removal acts on the rotation it read under its turn, with no write between";
const NO_IN_BETWEEN_STOP: &str =
    "no In-write lands between a stop's rotation check and its Docker stop";
const MEMBERS_NOT_BEHIND_CREATE: &str =
    "a Register or a Forget never waits on a claim a create of Service A holds in Docker's create";
const NO_JOIN_AFTER_FORGET: &str =
    "once a Forget recorded the Member removed, no Register admits it";
const STOPS_OVERLAP: &str = "two stops of Service B hold its claim at once";
const IN_WRITE_DURING_CREATE: &str =
    "an In-write for Service B lands while Service A's create is in Docker's create";
const VOLUMES_DROPPED: &str = "a removal drops A0's anonymous volumes for a running In A1";

impl MachineOrder {
    fn reads_as(&self, state: &State, actor: Actor) -> String {
        let Some(op) = self.op(state, actor) else {
            return format!("{actor:?} has ended");
        };
        let what = match op {
            Op::Acquire(claim) => format!("takes {claim:?}"),
            Op::Check => "checks the caller's access".to_owned(),
            Op::ReadEarly => "reads A0's rotation before Docker's create (Broken)".to_owned(),
            Op::CheckReplaces => "checked_replaces asks Docker for A0".to_owned(),
            Op::DockerCreate => "Docker creates A1 (the slow step)".to_owned(),
            Op::PutCreated => "put_created writes A1's spec and maybe the replacement".to_owned(),
            Op::StartA1 => "starts A1".to_owned(),
            Op::Read(copy, want) => format!("rotation_turn reads {copy:?} for {want:?}"),
            Op::Write(copy, want) => format!("set_rotation_from writes {copy:?} {want:?}"),
            Op::Withdraw(copy) => {
                format!("Leaving::withdraw reads {copy:?} and marks it withdrawn")
            }
            Op::Stop(copy) => format!("Docker stops {copy:?}"),
            Op::RemoveA0 => "retire removes A0 and its records".to_owned(),
            Op::WriteKeys => "writes the keys without the caller's".to_owned(),
            Op::AloneEffect => "acts alone".to_owned(),
            Op::RefuseRemoved => "refuse_removed checks the Member's removal".to_owned(),
            Op::AdmitMember => "admits the Member".to_owned(),
            Op::ForgetMember => "records the Member removed and deletes its row".to_owned(),
            Op::Release => "drops its claims".to_owned(),
            Op::Unclaim => "drops its withdrawal's claim".to_owned(),
        };
        format!("{actor:?} {what}")
    }

    fn story(&self, path: &[(State, Option<Actor>)]) -> String {
        let mut story = String::new();
        for (n, (state, actor)) in path.iter().enumerate() {
            let _ = writeln!(
                story,
                "{n:2}. switch={:?} creates={:?} members={:?} A={:?} B={:?} gate={:?} rotations={:?} a1_running={} b1_running={} replacement={} trusted={} pcs={:?}",
                state.switch,
                state.creates,
                state.members,
                state.service_a,
                state.service_b,
                state.gate,
                state.rotations,
                state.a1_running,
                state.b1_running,
                state.replacement,
                state.caller_trusted,
                state
                    .runs
                    .map(|run| if run.refused { None } else { Some(run.pc) }),
            );
            if let Some(actor) = actor {
                let _ = writeln!(story, "    -> {}", self.reads_as(state, *actor));
            }
        }
        story
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for MachineOrder {
        fn story(&self, path: &[(State, Option<Actor>)]) -> String {
            Self::story(self, path)
        }
    }

    /// Every interleaving keeps every property, with any free claim taken and with tokio's
    /// fair gate, and every `sometimes` is reached: once with the rotation actors, once with
    /// the membership actors in their place.
    #[test]
    fn each_piece_of_work_waits_only_on_the_work_it_touches() {
        for members in [false, true] {
            for fair_gate in [false, true] {
                let checker = check(MachineOrder::new(None, fair_gate, members));
                println!(
                    "as shipped, members {members}, fair gate {fair_gate}: {} states",
                    checker.unique_state_count()
                );
                checker.assert_properties();
            }
        }
    }

    /// Under the Machine-wide turn, B's In-write waits on the create lock Create A holds
    /// across Docker's create: the missed 10 s deadline.
    #[test]
    fn the_machine_wide_turn_queues_an_in_write_behind_another_service_s_create() {
        breaks(
            MachineOrder::new(Some(Broken::OneTurn), false, false),
            NOT_BEHIND_CREATE,
        );
    }

    /// Without the create lock, the key change passes a create admitted before it, which
    /// runs Docker's create and writes A1's spec for the removed caller after the change
    /// returned.
    #[test]
    fn a_key_change_waits_out_the_create_under_way() {
        breaks(
            MachineOrder::new(Some(Broken::KeysWithoutCreates), false, false),
            NO_EFFECT_AFTER_KEYS,
        );
    }

    /// Taken out of order, the key change holds the gate while it waits for the create
    /// lock, and the work that runs alone holding that lock waits for the gate.
    #[test]
    fn every_claim_is_taken_in_order() {
        breaks(
            MachineOrder::new(Some(Broken::KeysGateFirst), false, false),
            NO_DEADLOCK,
        );
    }

    /// Read before Docker's create, A0's In stays the basis of the record after the
    /// Out-write lands during the create.
    #[test]
    fn the_replacement_is_recorded_in_the_spec_s_own_write() {
        breaks(
            MachineOrder::new(Some(Broken::RecordReadBeforeCreate), false, false),
            RECORD_SLOTTED,
        );
    }

    /// Without B's claim or the compare-and-set, the stop reads B1 Pending under its turn,
    /// B's In-write lands, and the stop stops a copy In.
    #[test]
    fn a_rotation_turn_needs_its_service_s_claim() {
        breaks(
            MachineOrder::new(Some(Broken::NoServiceTurn), false, false),
            ROTATION_TURN,
        );
        breaks(
            MachineOrder::new(Some(Broken::NoServiceTurn), false, false),
            NO_IN_BETWEEN_STOP,
        );
    }

    /// Run alone, as before it had its own claim, a Register waits for the create lock
    /// Create A holds across Docker's create: a join queued behind a Deploy's creates.
    #[test]
    fn membership_work_run_alone_queues_a_join_behind_a_deploy_s_create() {
        breaks(
            MachineOrder::new(Some(Broken::MembersAlone), false, true),
            MEMBERS_NOT_BEHIND_CREATE,
        );
    }

    /// Without the membership lock, a Register passes `refuse_removed`, a Forget of the
    /// Member records its removal, and the Register then admits it.
    #[test]
    fn a_forget_never_lands_between_a_register_s_check_and_its_answer() {
        breaks(
            MachineOrder::new(Some(Broken::NoMembersClaim), false, true),
            NO_JOIN_AFTER_FORGET,
        );
    }
}
