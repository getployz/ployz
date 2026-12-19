//! A stop-first Deploy run's hand-off of an old copy on its owner, and the Restore that puts
//! it back, against late steps of a dead run, a rollback, a person's stop and daemon crashes.
//! `.claude/skills/verify-stop-first-restore/SKILL.md` names the properties, the mutations,
//! the code each step copies, and what the model leaves out. The run's steps copy
//! ployz-client's deploy/exec/{stop_first,start,publish}.rs and deploy/cleanup.rs; the
//! owner's side copies ployzd-core's machine/local_machine/{restore,rotation,container,
//! admission,turns}.rs and docker/spec_store.rs.

use std::{fmt::Write as _, sync::LazyLock};

use ployz_core::{CopyRotation, DeploymentLogId, RotationEdge, RotationTarget};
use ployz_decide::handoff::{self, InSlot, Next, OldCopy, RunEffect, StopBy};
use stateright::{Model, Property};

use crate::harness::Variant;

const MAX_CRASHES: u8 = 2;
const MAX_ASKS: u8 = 2;
const MAX_ACTS: u8 = 4;

static RESTORED: LazyLock<DeploymentLogId> =
    LazyLock::new(|| DeploymentLogId::parse("deploy-r").expect("a run ID"));
static OLDER: LazyLock<DeploymentLogId> =
    LazyLock::new(|| DeploymentLogId::parse("deploy-o").expect("a run ID"));
static THEIRS: LazyLock<DeploymentLogId> =
    LazyLock::new(|| DeploymentLogId::parse("deploy-s").expect("a run ID"));
static STOPPED_BY_RUN: LazyLock<StopBy> = LazyLock::new(|| StopBy::Run(RESTORED.clone()));

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Rot {
    Pending,
    In,
    Held,
    Out,
}

impl Rot {
    fn core(self) -> CopyRotation {
        match self {
            Self::Pending => CopyRotation::Pending,
            Self::In => CopyRotation::In,
            Self::Held => CopyRotation::Held(RESTORED.clone()),
            Self::Out => CopyRotation::Out,
        }
    }

    fn edge(self, target: &RotationTarget) -> RotationEdge {
        self.core().edge(target)
    }

    fn moved(self, target: &RotationTarget) -> Option<Self> {
        match self.edge(target) {
            RotationEdge::Write(CopyRotation::Pending) => Some(Self::Pending),
            RotationEdge::Write(CopyRotation::In) => Some(Self::In),
            RotationEdge::Write(CopyRotation::Held(_)) => Some(Self::Held),
            RotationEdge::Write(CopyRotation::Out) => Some(Self::Out),
            RotationEdge::Keep | RotationEdge::Remove => Some(self),
            RotationEdge::Refused(_) => None,
        }
    }

    fn removable(self) -> bool {
        self.edge(&RotationTarget::Gone) == RotationEdge::Remove
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Container {
    rot: Rot,
    running: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Step {
    /// `stop_first.rs` `withdraw` → `cleanup::hold` with N's slot; `rotation.rs` `write`.
    HoldOld,
    /// `stop_first.rs` `stop_withdrawn`; `container.rs` `stop_copy`, `hold_stopped`, `Leaving`.
    StopOld,
    /// `container.rs` `create_and_start`, `create_container_admitted`, `restored_start`.
    Create,
    /// `publish.rs` `route_new` → `cleanup::bring_in`; `rotation.rs` `route_in`.
    InNew,
    /// `cleanup.rs` `retire`: Out expecting `Held(R)`, then the removal.
    OutOld,
    GoneOld,
    /// `start.rs` `discard_new` from `stop_first.rs` `restore_group`, which keeps an N the
    /// start adopted (`copy.made()`) and blocks the Machine.
    GoneNew,
    HoldNew,
    StopNew,
    /// `stop_first.rs` `restore_old` → `cleanup::bring_in`, or a Pending start sent by R.
    InOld,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Creating {
    Idle,
    Admitted,
    Made { adopted: bool },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Act {
    /// `rotation.rs` `take_out_replacement`, expecting `Held(R)`.
    TakeOut,
    /// `restore.rs` `step` → `container.rs` `converge_now` with `Departure::Replaced`.
    Remove,
    /// `restore.rs` `start_handed_off` → `admission.rs` `start_kept`.
    Start,
    /// `rotation.rs` `restore_in`.
    BringIn,
}

impl Act {
    const fn failed_at(self) -> Failed {
        match self {
            Self::TakeOut | Self::Remove => Failed::RemoveReplacement,
            Self::Start => Failed::StartOld,
            Self::BringIn => Failed::BringOldIn,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Failed {
    RemoveReplacement,
    StartOld,
    BringOldIn,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Outcome {
    Restored,
    KeptReplacement,
    Released,
    Failed(Failed),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Process {
    Idle,
    Waiting {
        open: bool,
    },
    Reading {
        last: Option<(Act, bool)>,
        acts: u8,
        resumed: bool,
    },
    Acting {
        act: Act,
        acts: u8,
        resumed: bool,
    },
    Settled {
        acts: u8,
        resumed: bool,
    },
    Releasing {
        outcome: Outcome,
        resumed: bool,
    },
}

impl Process {
    const fn acts(self) -> u8 {
        match self {
            Self::Reading { acts, .. } | Self::Acting { acts, .. } | Self::Settled { acts, .. } => {
                acts
            }
            Self::Idle | Self::Waiting { .. } | Self::Releasing { .. } => 0,
        }
    }

    const fn releasing(self) -> Option<Outcome> {
        match self {
            Self::Releasing { outcome, .. } => Some(outcome),
            Self::Idle
            | Self::Waiting { .. }
            | Self::Reading { .. }
            | Self::Acting { .. }
            | Self::Settled { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Person {
    Idle,
    Read { running: bool },
    Done,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Starting {
    Idle,
    Waiting,
    Refused,
    Started,
    Routed { after_refusal: bool },
    Unrouted,
}

impl Starting {
    const fn started(self) -> bool {
        matches!(self, Self::Started | Self::Routed { .. } | Self::Unrouted)
    }

    const fn holds_switch(self) -> bool {
        matches!(self, Self::Waiting | Self::Started)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Fenced {
    Hold,
    Stop,
    Create,
    Start { adopted: bool },
    In,
    InOld,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    old: Option<Container>,
    new: Option<Container>,
    marked: bool,
    refused: bool,
    run: Option<Step>,
    creating: Creating,
    process: Process,
    person: Person,
    asks: u8,
    crashes: u8,
    booting: bool,
    late: bool,
    person_stopped: bool,
    undone: bool,
    acted: bool,
    stopped_by_run: bool,
    orphaned: bool,
    resent: bool,
    new_theirs: bool,
    other_made: bool,
    starting: Starting,
    taken_over: bool,
    lost: bool,
    fenced: Option<Fenced>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Land(Step),
    RollBack,
    /// The health of an N R's start adopted fails, and `stop_first.rs` `compensate` keeps
    /// it (`NewCopy::made`) and restores O.
    Unhealthy,
    CreateMake,
    CreateStart,
    Ask,
    WaitCreates,
    Read,
    Act {
        healthy: bool,
    },
    WriteIn,
    Release,
    PersonRead,
    PersonStop,
    DropRequest,
    Resend,
    OtherCreate,
    PersonStart,
    PersonIn,
    TakeOver,
    Crash,
    Boot,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Mutation {
    NoCreateFence,
    NoStartFence,
    NoHoldFence,
    NoStopFence,
    NoInFence,
    NoWaitForCreates,
    StartSkipsMark,
    PersonStopKeepsMark,
    PersonStopSkipsStopped,
    BootResumesBareMarks,
    NoRepeatGuard,
    InFencesTheLabel,
    RestoreDiesWithRequest,
    AdoptFencesOnlyPending,
    AdoptedInFencesTheLabel,
    PersonStartFencedAsRun,
    PersonStartSkipsOpenRestore,
    UntaggedStartWaits,
    RemoveSkipsMark,
    /// The proposed fix: `compensate` leaves O stopped beside an adopted N it keeps, as
    /// `restore_group` does.
    KeepOldStoppedBesideAdopted,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StopFirstRestore {
    variant: Variant<Mutation>,
}

impl StopFirstRestore {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn refuses(self, state: &mut State, effect: RunEffect<'_>, cut: Mutation) -> bool {
        let refuses = !self.has(cut) && state.refused && effect.fenced_run() == Some(&*RESTORED);
        if state.refused && !refuses {
            state.late = true;
        }
        refuses
    }

    fn next(state: &State) -> Next<()> {
        let old = state.old.map(|old| OldCopy {
            rotation: old.rot.core(),
            running: old.running,
        });
        let slot = state.new.map(|new| InSlot {
            id: (),
            rotation: new.rot.core(),
            made_by_run: !state.new_theirs,
        });
        handoff::next(&RESTORED, state.marked, old.as_ref(), slot.as_ref())
    }

    fn end_mark_by_write(state: &mut State, to: Rot) {
        if handoff::ends_handoff(&to.core()) {
            state.marked = false;
        }
    }

    fn land(self, state: &mut State, step: Step) {
        state.run = match step {
            Step::HoldOld => self.hold_old(state),
            Step::StopOld => {
                if self.refuses(
                    state,
                    RunEffect::Stop {
                        by: &STOPPED_BY_RUN,
                    },
                    Mutation::NoStopFence,
                ) {
                    state.fenced = Some(Fenced::Stop);
                    Some(Step::InOld)
                } else if let Some(old) = state.old.as_mut()
                    && old.running
                {
                    if old.rot.moved(&RotationTarget::Stopped).is_some() {
                        old.running = false;
                        state.stopped_by_run = true;
                        Some(Step::Create)
                    } else {
                        None
                    }
                } else {
                    Some(Step::Create)
                }
            }
            Step::Create => {
                if state.new.is_some() {
                    state.creating = Creating::Made { adopted: true };
                    Some(Step::Create)
                } else if self.refuses(
                    state,
                    RunEffect::Create {
                        deployment: Some(&RESTORED),
                    },
                    Mutation::NoCreateFence,
                ) {
                    state.fenced = Some(Fenced::Create);
                    Some(Step::GoneNew)
                } else {
                    state.creating = Creating::Admitted;
                    Some(Step::Create)
                }
            }
            Step::InNew => {
                let rotation = state
                    .new
                    .map_or(CopyRotation::Pending, |new| new.rot.core());
                let acting = (!self.has(Mutation::AdoptedInFencesTheLabel)).then_some(&*RESTORED);
                let label = if state.new_theirs {
                    &*THEIRS
                } else {
                    &*RESTORED
                };
                if self.refuses(
                    state,
                    RunEffect::bring_up(acting, Some(label), &rotation),
                    Mutation::NoInFence,
                ) {
                    state.fenced = Some(Fenced::In);
                    Some(Step::GoneNew)
                } else {
                    match state.new.as_mut() {
                        Some(new) if new.running && new.rot == Rot::Pending => {
                            new.rot = new
                                .rot
                                .moved(&RotationTarget::In { run: None })
                                .unwrap_or(new.rot);
                            Some(Step::OutOld)
                        }
                        Some(_) | None => Some(Step::GoneNew),
                    }
                }
            }
            Step::OutOld => match state.old {
                Some(old) if old.rot == Rot::Held => {
                    let to = old.rot.moved(&RotationTarget::Out).unwrap_or(old.rot);
                    state.old = Some(Container { rot: to, ..old });
                    Self::end_mark_by_write(state, to);
                    Some(Step::GoneOld)
                }
                Some(_) | None => None,
            },
            Step::GoneOld => {
                if state.old.is_some_and(|old| old.rot.removable()) {
                    state.old = None;
                    state.marked = false;
                }
                None
            }
            Step::GoneNew => match state.new {
                None => Some(Step::InOld),
                Some(_) if state.new_theirs => None,
                Some(new) if new.rot.removable() => {
                    state.new = None;
                    Some(Step::InOld)
                }
                Some(_) => Some(Step::HoldNew),
            },
            Step::HoldNew => {
                if self.refuses(
                    state,
                    RunEffect::Hold { run: &RESTORED },
                    Mutation::NoHoldFence,
                ) {
                    state.fenced = Some(Fenced::Hold);
                    None
                } else {
                    match state.new.as_mut() {
                        Some(new) => match new.rot.moved(&RotationTarget::Held(RESTORED.clone())) {
                            Some(to) => {
                                new.rot = to;
                                Some(Step::StopNew)
                            }
                            None => None,
                        },
                        None => None,
                    }
                }
            }
            Step::StopNew => {
                if self.refuses(
                    state,
                    RunEffect::Stop {
                        by: &STOPPED_BY_RUN,
                    },
                    Mutation::NoStopFence,
                ) {
                    state.fenced = Some(Fenced::Stop);
                    None
                } else {
                    match state.new.as_mut() {
                        Some(new) if new.rot.moved(&RotationTarget::Stopped).is_some() => {
                            new.running = false;
                            Some(Step::InOld)
                        }
                        Some(_) => None,
                        None => Some(Step::InOld),
                    }
                }
            }
            Step::InOld => {
                let rotation = state
                    .old
                    .map_or(CopyRotation::Held(RESTORED.clone()), |old| old.rot.core());
                let acting = (!self.has(Mutation::InFencesTheLabel)).then_some(&*RESTORED);
                let fenced = self.refuses(
                    state,
                    RunEffect::bring_up(acting, Some(&OLDER), &rotation),
                    Mutation::NoInFence,
                );
                if fenced {
                    state.fenced = Some(Fenced::InOld);
                } else if let Some(old) = state.old.as_mut()
                    && old.rot == Rot::Pending
                {
                    old.running = true;
                } else if let Some(old) = state.old
                    && old.rot == Rot::Held
                {
                    let to = old
                        .rot
                        .moved(&RotationTarget::In {
                            run: Some(RESTORED.clone()),
                        })
                        .unwrap_or(old.rot);
                    state.old = Some(Container {
                        rot: to,
                        running: true,
                    });
                    Self::end_mark_by_write(state, to);
                }
                None
            }
        };
    }

    fn hold_old(self, state: &mut State) -> Option<Step> {
        if self.refuses(
            state,
            RunEffect::Hold { run: &RESTORED },
            Mutation::NoHoldFence,
        ) {
            state.fenced = Some(Fenced::Hold);
            return None;
        }
        let old = state.old?;
        match old.rot.edge(&RotationTarget::Held(RESTORED.clone())) {
            RotationEdge::Write(_) => {
                state.old = Some(Container {
                    rot: Rot::Held,
                    ..old
                });
                state.marked = true;
                Some(Step::StopOld)
            }
            RotationEdge::Keep => Some(Step::StopOld),
            RotationEdge::Remove | RotationEdge::Refused(_) => None,
        }
    }

    fn create_start(self, state: &mut State, adopted: bool) {
        state.creating = Creating::Idle;
        let Some(new) = state.new else {
            state.run = Some(Step::GoneNew);
            return;
        };
        if new.running {
            state.run = Some(Step::InNew);
            return;
        }
        let rotation = new.rot.core();
        if self.refuses(
            state,
            RunEffect::bring_up(Some(&RESTORED), Some(&RESTORED), &rotation),
            Mutation::NoStartFence,
        ) {
            state.fenced = Some(Fenced::Start { adopted });
            state.run = Some(Step::GoneNew);
            return;
        }
        state.new = Some(Container {
            running: true,
            ..new
        });
        state.run = Some(Step::InNew);
    }

    fn act(self, state: &mut State, act: Act, healthy: bool) -> Option<bool> {
        state.acted = true;
        match act {
            Act::TakeOut => Some(match state.new.as_mut() {
                _ if !state.marked => true,
                Some(new) if new.rot != Rot::Held => true,
                Some(new) => match new.rot.edge(&RotationTarget::Out) {
                    RotationEdge::Write(_) => {
                        new.rot = Rot::Out;
                        false
                    }
                    RotationEdge::Keep | RotationEdge::Remove | RotationEdge::Refused(_) => true,
                },
                None => true,
            }),
            Act::Remove => Some(match state.new {
                None => false,
                _ if !state.marked && !self.has(Mutation::RemoveSkipsMark) => true,
                Some(new) if new.rot.removable() => {
                    state.lost |= state.taken_over;
                    state.new = None;
                    false
                }
                Some(_) => true,
            }),
            Act::Start => Some(
                if (!state.marked && !self.has(Mutation::StartSkipsMark)) || state.new.is_some() {
                    true
                } else if let Some(old) = state.old.as_mut() {
                    old.running = true;
                    state.undone |= state.person_stopped;
                    false
                } else {
                    true
                },
            ),
            Act::BringIn => {
                if state.old.is_some_and(|old| old.running) && healthy {
                    None
                } else {
                    Some(true)
                }
            }
        }
    }

    fn write_in(state: &mut State) -> bool {
        let Some(old) = state.old else {
            return true;
        };
        if old.rot != Rot::Held || !state.marked || !old.running {
            return true;
        }
        let Some(to) = old.rot.moved(&RotationTarget::In {
            run: Some(RESTORED.clone()),
        }) else {
            return true;
        };
        state.old = Some(Container { rot: to, ..old });
        Self::end_mark_by_write(state, to);
        state.undone |= state.person_stopped;
        false
    }

    fn resend(self, state: &mut State) {
        state.resent = true;
        let Some(new) = state.new else {
            return;
        };
        let rotation = new.rot.core();
        let acting = (!self.has(Mutation::AdoptFencesOnlyPending)).then_some(&*RESTORED);
        if self.refuses(
            state,
            RunEffect::bring_up(acting, Some(&RESTORED), &rotation),
            Mutation::NoStartFence,
        ) {
            state.fenced = Some(Fenced::Start { adopted: true });
            return;
        }
        state.new = Some(Container {
            running: true,
            ..new
        });
    }

    fn open(state: &State) -> bool {
        state.marked && state.refused
    }

    fn person_start(self, state: &mut State) {
        if self.has(Mutation::PersonStartFencedAsRun) && state.refused {
            state.starting = Starting::Refused;
            return;
        }
        if Self::open(state) && !self.has(Mutation::PersonStartSkipsOpenRestore) {
            state.starting = if self.has(Mutation::UntaggedStartWaits) {
                Starting::Waiting
            } else {
                Starting::Refused
            };
            return;
        }
        if let Some(old) = state.old.as_mut() {
            old.running = true;
        }
        state.starting = Starting::Started;
    }

    fn person_in(self, state: &mut State) {
        state.starting = Starting::Unrouted;
        if (Self::open(state) && !self.has(Mutation::PersonStartSkipsOpenRestore))
            || (self.has(Mutation::PersonStartFencedAsRun) && state.refused)
        {
            return;
        }
        let Some(old) = state.old else {
            return;
        };
        if !old.running {
            return;
        }
        let Some(to) = old.rot.moved(&RotationTarget::In {
            run: Some(RESTORED.clone()),
        }) else {
            return;
        };
        state.old = Some(Container { rot: to, ..old });
        Self::end_mark_by_write(state, to);
        state.starting = Starting::Routed {
            after_refusal: state.refused,
        };
    }

    fn take_over(state: &mut State) {
        state.taken_over = true;
        let Some(old) = state.old else {
            return;
        };
        let Some(to) = old.rot.moved(&RotationTarget::Out) else {
            return;
        };
        state.old = Some(Container { rot: to, ..old });
        Self::end_mark_by_write(state, to);
    }

    fn person_stop(self, state: &mut State, read_running: bool) {
        state.person = Person::Done;
        let Some(old) = state.old.as_mut() else {
            return;
        };
        if read_running && !old.running && self.has(Mutation::PersonStopSkipsStopped) {
            state.person_stopped = true;
            return;
        }
        if old.rot.moved(&RotationTarget::Stopped).is_none() {
            return;
        }
        old.running = false;
        state.person_stopped = true;
        let by = StopBy::Person;
        if (RunEffect::Stop { by: &by }).fenced_run().is_none()
            && !self.has(Mutation::PersonStopKeepsMark)
        {
            state.marked = false;
        }
    }
}

impl Model for StopFirstRestore {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        [(Rot::In, Step::HoldOld), (Rot::Pending, Step::StopOld)]
            .into_iter()
            .map(|(rot, first)| State {
                old: Some(Container { rot, running: true }),
                new: None,
                marked: false,
                refused: false,
                run: Some(first),
                creating: Creating::Idle,
                process: Process::Idle,
                person: Person::Idle,
                asks: 0,
                crashes: 0,
                booting: false,
                late: false,
                person_stopped: false,
                undone: false,
                acted: false,
                stopped_by_run: false,
                orphaned: false,
                resent: false,
                new_theirs: false,
                other_made: false,
                starting: Starting::Idle,
                taken_over: false,
                lost: false,
                fenced: None,
            })
            .collect()
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.booting {
            actions.push(Action::Boot);
            return;
        }
        if state.crashes < MAX_CRASHES {
            actions.push(Action::Crash);
        }
        if let Some(step) = state.run
            && state.creating == Creating::Idle
        {
            actions.push(Action::Land(step));
            if matches!(step, Step::InNew | Step::OutOld) {
                actions.push(Action::RollBack);
            }
            if step == Step::InNew && state.new_theirs && state.new.is_some_and(|new| new.running) {
                actions.push(Action::Unhealthy);
            }
        }
        match state.creating {
            Creating::Idle => {}
            Creating::Admitted => actions.push(Action::CreateMake),
            Creating::Made { .. } => actions.push(Action::CreateStart),
        }
        match state.process {
            Process::Idle => {
                if state.asks < MAX_ASKS {
                    actions.push(Action::Ask);
                }
            }
            Process::Waiting { .. } => {
                if state.creating == Creating::Idle || self.has(Mutation::NoWaitForCreates) {
                    actions.push(Action::WaitCreates);
                }
            }
            Process::Reading { .. } => actions.push(Action::Read),
            Process::Acting { act, .. } => {
                if act != Act::Start || !state.starting.holds_switch() {
                    actions.push(Action::Act { healthy: true });
                }
                if act == Act::BringIn {
                    actions.push(Action::Act { healthy: false });
                }
            }
            Process::Settled { .. } => actions.push(Action::WriteIn),
            Process::Releasing { .. } => actions.push(Action::Release),
        }
        match state.person {
            Person::Idle => {
                if state.old.is_some_and(|old| old.rot != Rot::In) {
                    actions.push(Action::PersonRead);
                }
            }
            Person::Read { .. } => actions.push(Action::PersonStop),
            Person::Done => {}
        }
        if !state.orphaned
            && matches!(
                state.process,
                Process::Waiting { .. }
                    | Process::Reading { resumed: false, .. }
                    | Process::Acting { resumed: false, .. }
                    | Process::Settled { resumed: false, .. }
            )
        {
            actions.push(Action::DropRequest);
        }
        if state.refused && !state.resent && state.new.is_some() {
            actions.push(Action::Resend);
        }
        if !state.other_made
            && state.new.is_none()
            && state.creating == Creating::Idle
            && state.run == Some(Step::Create)
            && state.old.is_none_or(|old| !old.running)
        {
            actions.push(Action::OtherCreate);
        }
        match state.starting {
            Starting::Idle if state.old.is_some_and(|old| old.rot == Rot::Held) => {
                actions.push(Action::PersonStart);
            }
            Starting::Waiting if !Self::open(state) => actions.push(Action::PersonStart),
            Starting::Started => actions.push(Action::PersonIn),
            Starting::Idle
            | Starting::Waiting
            | Starting::Refused
            | Starting::Routed { .. }
            | Starting::Unrouted => {}
        }
        if !state.taken_over
            && state.refused
            && state.marked
            && state
                .old
                .is_some_and(|old| old.rot == Rot::Held && !old.running)
            && state.new.is_some_and(|new| new.rot == Rot::Pending)
        {
            actions.push(Action::TakeOver);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.fenced = None;
        match action {
            Action::Land(step) => self.land(&mut state, step),
            Action::RollBack => state.run = Some(Step::GoneNew),
            Action::Unhealthy => {
                state.run =
                    (!self.has(Mutation::KeepOldStoppedBesideAdopted)).then_some(Step::InOld);
            }
            Action::CreateMake => {
                state.new = Some(Container {
                    rot: Rot::Pending,
                    running: false,
                });
                state.creating = Creating::Made { adopted: false };
            }
            Action::CreateStart => {
                let Creating::Made { adopted } = state.creating else {
                    return None;
                };
                self.create_start(&mut state, adopted);
            }
            Action::Ask => {
                state.asks += 1;
                state.refused = true;
                state.process = Process::Waiting { open: state.marked };
            }
            Action::WaitCreates => {
                let Process::Waiting { open } = state.process else {
                    return None;
                };
                state.process = if open {
                    Process::Reading {
                        last: None,
                        acts: 0,
                        resumed: false,
                    }
                } else {
                    Process::Idle
                };
            }
            Action::Read => {
                let Process::Reading {
                    last,
                    acts,
                    resumed,
                } = state.process
                else {
                    return None;
                };
                let act = match Self::next(&state) {
                    Next::Restored => Err(Outcome::Restored),
                    Next::Released => Err(Outcome::Released),
                    Next::KeepReplacement(()) => Err(Outcome::KeptReplacement),
                    Next::OldGone => Err(Outcome::Failed(Failed::StartOld)),
                    Next::SlotTaken(()) => Err(Outcome::Failed(Failed::RemoveReplacement)),
                    Next::TakeOutReplacement(()) => Ok(Act::TakeOut),
                    Next::RemoveReplacement { .. } => Ok(Act::Remove),
                    Next::StartOld => Ok(Act::Start),
                    Next::BringOldIn => Ok(Act::BringIn),
                };
                let act = match (act, last) {
                    (Ok(act), Some((before, failed)))
                        if !self.has(Mutation::NoRepeatGuard) && (failed || before == act) =>
                    {
                        Err(Outcome::Failed(before.failed_at()))
                    }
                    (act, _) => act,
                };
                state.process = match act {
                    Ok(act) => Process::Acting { act, acts, resumed },
                    Err(outcome) => Process::Releasing { outcome, resumed },
                };
            }
            Action::Act { healthy } => {
                let Process::Acting { act, acts, resumed } = state.process else {
                    return None;
                };
                let acts = (acts + 1).min(MAX_ACTS + 1);
                state.process = match self.act(&mut state, act, healthy) {
                    Some(failed) => Process::Reading {
                        last: Some((act, failed)),
                        acts,
                        resumed,
                    },
                    None => Process::Settled { acts, resumed },
                };
            }
            Action::WriteIn => {
                let Process::Settled { acts, resumed } = state.process else {
                    return None;
                };
                let failed = Self::write_in(&mut state);
                state.process = Process::Reading {
                    last: Some((Act::BringIn, failed)),
                    acts,
                    resumed,
                };
            }
            Action::Release => {
                state.marked = false;
                state.process = Process::Idle;
            }
            Action::PersonRead => {
                state.person = Person::Read {
                    running: state.old.is_some_and(|old| old.running),
                };
            }
            Action::PersonStop => {
                let Person::Read { running } = state.person else {
                    return None;
                };
                self.person_stop(&mut state, running);
            }
            Action::DropRequest => {
                state.orphaned = true;
                if self.has(Mutation::RestoreDiesWithRequest) {
                    state.process = Process::Idle;
                }
            }
            Action::Resend => self.resend(&mut state),
            Action::OtherCreate => {
                state.other_made = true;
                state.new_theirs = true;
                state.new = Some(Container {
                    rot: Rot::Pending,
                    running: true,
                });
            }
            Action::PersonStart => self.person_start(&mut state),
            Action::PersonIn => self.person_in(&mut state),
            Action::TakeOver => Self::take_over(&mut state),
            Action::Crash => {
                state.crashes += 1;
                state.booting = true;
                state.process = Process::Idle;
                if state.creating != Creating::Idle {
                    state.creating = Creating::Idle;
                    state.run = Some(Step::Create);
                }
                if matches!(state.person, Person::Read { .. }) {
                    state.person = Person::Idle;
                }
            }
            Action::Boot => {
                state.booting = false;
                let resumes = if self.has(Mutation::BootResumesBareMarks) {
                    state.marked
                } else {
                    state.marked && state.refused
                };
                if resumes {
                    state.process = Process::Reading {
                        last: None,
                        acts: 0,
                        resumed: true,
                    };
                }
            }
        }
        if state.new.is_none() {
            state.new_theirs = false;
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONE_RUNNING, |_, state: &State| {
                !(state.old.is_some_and(|old| old.running)
                    && state.new.is_some_and(|new| new.running))
                    || state.starting.started()
            }),
            Property::always(NO_LATE_EFFECT, |_, state: &State| !state.late),
            Property::always(OBLIGATION_OWNED, |_, state: &State| {
                !(state.refused && state.marked) || state.booting || state.process != Process::Idle
            }),
            Property::always(BOUNDED, |_, state: &State| state.process.acts() <= MAX_ACTS),
            Property::always(NO_CROSSED_WAIT, |_, state: &State| {
                !(state.starting == Starting::Waiting
                    && matches!(
                        state.process,
                        Process::Acting {
                            act: Act::Start,
                            ..
                        }
                    ))
            }),
            Property::always(TAKEOVER_KEPT, |_, state: &State| !state.lost),
            Property::always(USER_STOP_WINS, |_, state: &State| !state.undone),
            Property::always(ONLY_WHEN_ASKED, |_, state: &State| {
                !state.acted || state.asks > 0
            }),
            Property::always(RESTORED_SERVES, |_, state: &State| {
                state.process.releasing() != Some(Outcome::Restored)
                    || state
                        .old
                        .is_some_and(|old| old.rot == Rot::In && old.running)
            }),
            Property::always(RESTORED_CLEARS, |_, state: &State| {
                state.process.releasing() != Some(Outcome::Restored)
                    || state.new_theirs
                    || state.person_stopped
                    || state.new.is_none_or(|new| new.rot != Rot::Pending)
            }),
            Property::sometimes(RESTORES_STOPPED, |_, state: &State| {
                state.process.releasing() == Some(Outcome::Restored) && state.stopped_by_run
            }),
            Property::sometimes(RESTORES_AFTER_CRASH, |_, state: &State| {
                matches!(
                    state.process,
                    Process::Releasing {
                        outcome: Outcome::Restored,
                        resumed: true,
                    }
                )
            }),
            Property::sometimes(KEEPS_IN_REPLACEMENT, |_, state: &State| {
                state.process.releasing() == Some(Outcome::KeptReplacement)
            }),
            Property::sometimes(RELEASED_BY_PERSON, |_, state: &State| {
                state.process.releasing() == Some(Outcome::Released) && state.person_stopped
            }),
            Property::sometimes(FAILS_ON_HEALTH, |_, state: &State| {
                state.process.releasing() == Some(Outcome::Failed(Failed::BringOldIn))
            }),
            Property::sometimes(REMOVES_STARTED_REPLACEMENT, |_, state: &State| {
                matches!(
                    state.process,
                    Process::Acting {
                        act: Act::Remove,
                        ..
                    }
                ) && state.new.is_some_and(|new| new.running)
            }),
            Property::sometimes(TAKES_OUT_ROLLED_BACK, |_, state: &State| {
                matches!(
                    state.process,
                    Process::Acting {
                        act: Act::TakeOut,
                        ..
                    }
                ) && state.new.is_some_and(|new| new.rot == Rot::Held)
            }),
            Property::sometimes(DRAINING_STOP_REFUSED, |_, state: &State| {
                state.fenced == Some(Fenced::Stop) && state.old.is_some_and(|old| old.running)
            }),
            Property::sometimes(CREATE_REFUSED, |_, state: &State| {
                state.fenced == Some(Fenced::Create)
            }),
            Property::sometimes(ADMITTED_START_REFUSED, |_, state: &State| {
                state.fenced == Some(Fenced::Start { adopted: false })
            }),
            Property::sometimes(ADOPTED_START_REFUSED, |_, state: &State| {
                state.fenced == Some(Fenced::Start { adopted: true })
            }),
            Property::sometimes(LATE_RESEND_REFUSED, |_, state: &State| {
                state.fenced == Some(Fenced::Start { adopted: true })
                    && state.new.is_some_and(|new| new.rot == Rot::Held)
            }),
            Property::sometimes(LATE_IN_OF_OLD_REFUSED, |_, state: &State| {
                state.fenced == Some(Fenced::InOld) && state.person_stopped
            }),
            Property::sometimes(RESTORES_AFTER_DROP, |_, state: &State| {
                state.orphaned && state.process.releasing() == Some(Outcome::Restored)
            }),
            Property::sometimes(LATE_IN_OF_ADOPTED_REFUSED, |_, state: &State| {
                state.fenced == Some(Fenced::In) && state.new_theirs
            }),
            Property::sometimes(LATE_PENDING_RESTART_REFUSED, |_, state: &State| {
                state.fenced == Some(Fenced::InOld)
                    && state.old.is_some_and(|old| old.rot == Rot::Pending)
            }),
            Property::sometimes(PERSON_STARTS_AFTER_REFUSAL, |_, state: &State| {
                person_restarted(state)
            }),
            Property::sometimes(PERSON_START_REFUSED_WHILE_OPEN, |_, state: &State| {
                state.starting == Starting::Refused && Self::open(state)
            }),
            Property::sometimes(RELEASED_AFTER_TAKEOVER, |_, state: &State| {
                state.taken_over
                    && state.new.is_some()
                    && state.process.releasing() == Some(Outcome::Released)
            }),
        ]
    }
}

const ONE_RUNNING: &str = "O and N never run at once";
const NO_LATE_EFFECT: &str = "no Held, stop, create, start or In of R lands after R's refusal";
const OBLIGATION_OWNED: &str =
    "a mark of a refused run always has a Restore working on it, or a boot that resumes one";
const BOUNDED: &str = "a Restore takes at most four steps per copy";
const NO_CROSSED_WAIT: &str =
    "no start holding the switch waits on a Restore whose start of O waits for the switch";
const TAKEOVER_KEPT: &str = "a Restore never removes an N after a newer run took O Out";
const USER_STOP_WINS: &str = "no Restore starts or routes O after a person's stop of it";
const ONLY_WHEN_ASKED: &str = "no Restore acts unless someone asked for one";
const RESTORED_SERVES: &str = "a Restore ends Restored only with O In and running";
const RESTORED_CLEARS: &str = "a Restore ends Restored only with no Pending N of R's left, unless a person's stop ended the hand-off";
const RESTORES_STOPPED: &str = "a Restore brings back an O that R stopped";
const RESTORES_AFTER_CRASH: &str = "a Restore a crash cut off ends Restored after the boot";
const KEEPS_IN_REPLACEMENT: &str = "a Restore keeps an N that is In";
const RELEASED_BY_PERSON: &str = "a Restore ends Released after a person stopped O";
const FAILS_ON_HEALTH: &str = "a Restore ends Failed when O's health fails";
const REMOVES_STARTED_REPLACEMENT: &str = "a Restore removes an N that runs Pending";
const TAKES_OUT_ROLLED_BACK: &str = "a Restore takes out an N R's rollback held";
const DRAINING_STOP_REFUSED: &str = "R's stop of a running O is refused after the refusal";
const CREATE_REFUSED: &str = "R's create is refused at admission";
const ADMITTED_START_REFUSED: &str =
    "R's create admitted before the refusal makes N, whose start is refused";
const ADOPTED_START_REFUSED: &str = "R's resent create adopts N, and N's start is refused";
const LATE_RESEND_REFUSED: &str = "a resend of R's create landing after the refusal adopts the N R held, and its start is refused";
const LATE_IN_OF_OLD_REFUSED: &str =
    "R's In of O, which an earlier run made, is refused after a person stopped O";
const RESTORES_AFTER_DROP: &str = "a Restore whose caller stopped waiting ends Restored";
const LATE_IN_OF_ADOPTED_REFUSED: &str =
    "R's In of an N another run made, which R's create adopted running, is refused";
const LATE_PENDING_RESTART_REFUSED: &str =
    "R's restart of a Pending O it stopped is refused after the refusal";
const PERSON_STARTS_AFTER_REFUSAL: &str =
    "a person's start brings back In an O they stopped after R's refusal";
const PERSON_START_REFUSED_WHILE_OPEN: &str =
    "a start no run sends is refused at once while a Restore of O is open";
const RELEASED_AFTER_TAKEOVER: &str =
    "a Restore ends Released and leaves N after a newer run took O Out";

fn person_restarted(state: &State) -> bool {
    state.starting
        == (Starting::Routed {
            after_refusal: true,
        })
        && state.person_stopped
        && state
            .old
            .is_some_and(|old| old.rot == Rot::In && old.running)
}

fn container_words(container: Option<Container>) -> String {
    container.map_or_else(
        || "-".to_owned(),
        |container| {
            format!(
                "{:?}{}",
                container.rot,
                if container.running { "+run" } else { "" }
            )
        },
    )
}

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), reads_as);
        led_by = *action;
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    O={} N={}{}{} marked={} refused={} next={:?} create={:?} restore={:?} person={:?} start={:?}{}",
            container_words(state.old),
            container_words(state.new),
            if state.new_theirs { "(theirs)" } else { "" },
            if state.taken_over { "(taken over)" } else { "" },
            state.marked,
            state.refused,
            state.run,
            state.creating,
            state.process,
            state.person,
            state.starting,
            state
                .fenced
                .map_or_else(String::new, |fenced| format!(" fenced={fenced:?}")),
        );
    }
    story
}

fn reads_as(action: Action) -> String {
    match action {
        Action::Land(step) => format!("R's {step:?} lands"),
        Action::RollBack => "R rolls back".to_owned(),
        Action::Unhealthy => {
            "the adopted N fails its health; R's compensate keeps it and restores O".to_owned()
        }
        Action::CreateMake => "Docker makes N under the create lock".to_owned(),
        Action::CreateStart => {
            "R's create starts N under the claim, if the fence allows".to_owned()
        }
        Action::Ask => "a Restore of R refuses R under the claim and reads the mark".to_owned(),
        Action::WaitCreates => "the Restore waits out the create lock".to_owned(),
        Action::Read => "the Restore reads handoff::next".to_owned(),
        Action::Act { healthy: true } => "the Restore takes its step".to_owned(),
        Action::Act { healthy: false } => "the Restore takes its step; O's health fails".to_owned(),
        Action::WriteIn => "the Restore writes O In under the claim".to_owned(),
        Action::Release => "the Restore deletes the mark".to_owned(),
        Action::PersonRead => "a person's stop of O reads it".to_owned(),
        Action::PersonStop => "a person's stop of O lands".to_owned(),
        Action::DropRequest => "the Restore's caller stops waiting".to_owned(),
        Action::Resend => "a resend of R's create lands and adopts N".to_owned(),
        Action::OtherCreate => "another run's create makes and starts N in R's slot".to_owned(),
        Action::PersonStart => {
            "a start no run sends (a person's, or a Move's holding the switch) starts O".to_owned()
        }
        Action::PersonIn => "that start writes O In and lets go of the switch".to_owned(),
        Action::TakeOver => "a newer run takes O Out and adopts N".to_owned(),
        Action::Crash => "the daemon crashes".to_owned(),
        Action::Boot => "the daemon boots; its boot pass runs".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, breaks_where, check, last, reaches, took_action};
    use stateright::{Checker, Expectation};

    impl Narrated for StopFirstRestore {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn mutated(mutation: Mutation) -> StopFirstRestore {
        StopFirstRestore {
            variant: Variant::Proposed(mutation),
        }
    }

    const SHIPPED: StopFirstRestore = StopFirstRestore {
        variant: Variant::Shipped,
    };

    /// The code as it ships breaks only `ONE_RUNNING`, and reaches every `sometimes`.
    #[test]
    fn current_code_breaks_only_the_finding() {
        let checker = check(SHIPPED);
        println!("as shipped: {} states", checker.unique_state_count());
        for property in SHIPPED.properties() {
            let found = checker.discovery(property.name).is_some();
            match property.expectation {
                Expectation::Always if property.name == ONE_RUNNING => {
                    assert!(found, "{ONE_RUNNING} holds");
                }
                Expectation::Always | Expectation::Eventually => {
                    assert!(!found, "{} breaks", property.name);
                }
                Expectation::Sometimes => assert!(found, "{} is never reached", property.name),
            }
        }
    }

    /// The finding, NIC-981. Another run's create lands a running N in R's slot after R stopped O;
    /// R's start adopts it, its health fails, and `compensate` keeps the N it did not make
    /// but still restores O, so both run. A Provisioned Volume's holder check would refuse
    /// O's start; nothing else does.
    #[test]
    fn compensate_restores_o_beside_an_adopted_n() {
        let path = breaks(SHIPPED, ONE_RUNNING);
        let broken = last(&path);
        assert!(took_action(&path, Action::OtherCreate));
        assert!(took_action(&path, Action::Unhealthy));
        assert!(broken.new_theirs && !broken.refused);
    }

    /// Leaving O stopped beside an adopted N it keeps, as `restore_group` already does,
    /// keeps every property.
    #[test]
    fn the_fix_keeps_one_copy_running() {
        let checker = check(mutated(Mutation::KeepOldStoppedBesideAdopted));
        println!("fixed: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    fn not_the_finding(path: &[(State, Option<Action>)]) -> bool {
        !took_action(path, Action::Unhealthy)
    }

    #[test]
    fn the_create_is_fenced_at_admission() {
        breaks(mutated(Mutation::NoCreateFence), RESTORED_CLEARS);
    }

    #[test]
    fn the_start_of_a_pending_copy_is_fenced() {
        breaks(mutated(Mutation::NoStartFence), NO_LATE_EFFECT);
    }

    #[test]
    fn the_hold_is_fenced() {
        breaks(mutated(Mutation::NoHoldFence), OBLIGATION_OWNED);
    }

    #[test]
    fn a_draining_stop_is_fenced() {
        breaks(mutated(Mutation::NoStopFence), NO_LATE_EFFECT);
    }

    #[test]
    fn the_in_of_the_runs_copy_is_fenced() {
        breaks(mutated(Mutation::NoInFence), NO_LATE_EFFECT);
    }

    #[test]
    fn the_restore_waits_out_the_create_lock() {
        breaks(mutated(Mutation::NoWaitForCreates), RESTORED_CLEARS);
    }

    #[test]
    fn the_start_rechecks_the_mark() {
        breaks(mutated(Mutation::StartSkipsMark), USER_STOP_WINS);
    }

    #[test]
    fn a_persons_stop_ends_the_hand_off() {
        breaks(mutated(Mutation::PersonStopKeepsMark), USER_STOP_WINS);
    }

    #[test]
    fn a_persons_stop_of_a_stopped_copy_ends_the_hand_off() {
        breaks(mutated(Mutation::PersonStopSkipsStopped), USER_STOP_WINS);
    }

    #[test]
    fn the_boot_pass_resumes_only_refused_runs() {
        breaks(mutated(Mutation::BootResumesBareMarks), ONLY_WHEN_ASKED);
        breaks_where(
            mutated(Mutation::BootResumesBareMarks),
            ONE_RUNNING,
            |path| not_the_finding(path),
        );
    }

    #[test]
    fn a_step_without_effect_ends_the_restore() {
        breaks(mutated(Mutation::NoRepeatGuard), BOUNDED);
    }

    #[test]
    fn the_in_is_fenced_on_the_run_that_sends_it() {
        breaks(mutated(Mutation::InFencesTheLabel), NO_LATE_EFFECT);
    }

    #[test]
    fn the_restore_outlives_its_caller() {
        breaks(mutated(Mutation::RestoreDiesWithRequest), OBLIGATION_OWNED);
    }

    #[test]
    fn an_adopting_resend_is_fenced_on_its_run() {
        breaks_where(
            mutated(Mutation::AdoptFencesOnlyPending),
            ONE_RUNNING,
            |path| not_the_finding(path),
        );
    }

    #[test]
    fn the_restart_of_a_pending_copy_is_fenced_on_the_run() {
        breaks_where(
            mutated(Mutation::InFencesTheLabel),
            NO_LATE_EFFECT,
            |path| {
                path.last().is_some_and(|(state, _)| {
                    state.stopped_by_run
                        && state
                            .old
                            .is_some_and(|old| old.rot == Rot::Pending && old.running)
                })
            },
        );
    }

    #[test]
    fn the_in_of_an_adopted_copy_is_fenced_on_the_run_that_sends_it() {
        breaks(mutated(Mutation::AdoptedInFencesTheLabel), NO_LATE_EFFECT);
    }

    #[test]
    fn a_persons_start_is_refused_while_a_restore_is_open() {
        breaks(
            mutated(Mutation::PersonStartSkipsOpenRestore),
            RESTORED_CLEARS,
        );
    }

    #[test]
    fn a_start_no_run_sends_never_waits_on_a_restore() {
        breaks(mutated(Mutation::UntaggedStartWaits), NO_CROSSED_WAIT);
    }

    #[test]
    fn the_removal_rechecks_the_mark() {
        breaks(mutated(Mutation::RemoveSkipsMark), TAKEOVER_KEPT);
    }

    #[test]
    fn a_persons_start_is_not_fenced_as_the_holding_run() {
        assert!(!reaches(
            mutated(Mutation::PersonStartFencedAsRun),
            person_restarted
        ));
    }
}
