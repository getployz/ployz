//! A stop-first Deploy run's hand-off of an old copy on its owner, and the Restore that puts
//! the copy back once someone says the run is over.
//!
//! One Service on one Machine. O is the old copy, made by an earlier run, In and running.
//! Run R replaces it stop-first: N is R's copy in its replacement slot. Each step R sends
//! lands whenever it lands, so a step of a dead run, a slow run and a resent step all land
//! late; a run that stops sending is dead or slow, and the owner cannot tell which. The
//! steps, as `ployz/src/deploy/exec/stop_first.rs` and `start.rs` send them:
//!
//! - **Hold O** with N's slot: a Held write under the Service's claim that marks the
//!   hand-off in the same transaction (`rotation.rs` `write`, `spec_store.rs`
//!   `set_rotation_from`). A Held write O already meets marks nothing.
//! - **Stop O**, tagged with R: the drain, then the check and Docker's stop under the claim
//!   (`stop_checked`). A stop already draining when a Restore starts is checked after.
//! - **Create N**: the fence under the create lock (`create_with_admission`'s admission),
//!   Docker's create, then N's start under the claim (`restored_start`), all under the lock.
//!   A create that finds N already made adopts it and skips the admission.
//! - **In N**, labelled R. Then O retires: **Out O** expecting `Held(R)`, then **Gone O**.
//! - Or a rollback after the create or the In: **Gone N** with no drain; an N that is In is
//!   then **Held** (no mark) and **stopped** for R; then **In O**, which starts O and
//!   routes it. A refused Stop O puts O back In the same way.
//!
//! A Restore (`restore.rs`): R's refusal under the Service's claim with a read of the
//! marks, a wait for the create lock, then per marked copy a loop of `handoff::next` reads
//! and one step each, under its own claims: take N out, remove N, start O (rechecking the
//! mark and the empty slot under the claim), O's health outside any claim, then O's In write
//! (rechecking `Held(R)` and the mark). A failed step, or the same step twice, ends it
//! `Failed`. It then deletes the mark. A person's stop of O (`ployz service stop`, no run)
//! ends the hand-off under the claim. The daemon may crash twice anywhere; its boot resumes
//! a Restore for each mark whose run is refused, and a resent Create or Restore follows.
//!
//! Every fence calls `ployz_decide::handoff::RunEffect::fenced_run`, every rotation move
//! `CopyRotation::edge`, every end of a mark by a write `handoff::ends_handoff`, and each
//! Restore step `handoff::next`.
//!
//! Out of scope: several marked copies on one Machine, which each Restore loops one at a
//! time; two Restores of one run at once; Docker's restart policy; N or O exiting on their
//! own; a person's start; the reads of `handoff_next`, taken here as one; the Provisioned
//! Volume holder check, which backs the slot check up.

use std::{fmt::Write as _, sync::LazyLock};

use ployz_core::{CopyRotation, DeploymentLogId, RotationEdge, RotationTarget};
use ployz_decide::handoff::{self, InSlot, Next, RunEffect, Seen};
use stateright::{Model, Property};

use crate::harness::Variant;

const MAX_CRASHES: u8 = 2;
const MAX_ASKS: u8 = 2;
/// A Restore of one copy takes each of its four steps at most once.
const MAX_ACTS: u8 = 4;

static RESTORED: LazyLock<DeploymentLogId> =
    LazyLock::new(|| DeploymentLogId::parse("deploy-r").expect("a run ID"));
static OLDER: LazyLock<DeploymentLogId> =
    LazyLock::new(|| DeploymentLogId::parse("deploy-o").expect("a run ID"));

/// A recorded rotation. Only R holds a copy here.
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

    /// Where an allowed move to `target` leaves the copy, or `None` when it is refused.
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

/// R's steps, in the order the run sends them.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Step {
    HoldOld,
    StopOld,
    Create,
    InNew,
    OutOld,
    GoneOld,
    GoneNew,
    HoldNew,
    StopNew,
    InOld,
}

/// The owner's create of N, under the create lock from the fence to N's start.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Creating {
    Idle,
    Admitted,
    Made { adopted: bool },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Act {
    TakeOut,
    Remove,
    Start,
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

/// The owner's Restore, which a crash loses.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Process {
    Idle,
    /// Refused R; `open` is whether O's mark stood then.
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
    /// O's health passed; the In write is next.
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
    /// Read O; a running O takes `stop_checked`'s path.
    Read {
        running: bool,
    },
    Done,
}

/// An effect of R a fence refused in the step just taken.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Fenced {
    Hold,
    Stop,
    Create,
    Start { adopted: bool },
    In,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    old: Option<Container>,
    new: Option<Container>,
    /// The owner's durable mark: R handed O off to N's slot.
    marked: bool,
    /// The owner's durable refusal of R for the Service.
    refused: bool,
    /// R's next step, `None` once the run has nothing left to send.
    run: Option<Step>,
    creating: Creating,
    process: Process,
    person: Person,
    asks: u8,
    crashes: u8,
    booting: bool,
    /// Ghost: an effect of R landed after R's refusal.
    late: bool,
    /// Ghost: a person's stop of O was answered.
    person_stopped: bool,
    /// Ghost: a Restore started or routed O after the person's stop.
    undone: bool,
    /// Ghost: a Restore took a step.
    acted: bool,
    /// Ghost: R's stop stopped O.
    stopped_by_run: bool,
    /// Ghost: the fence that refused in the step just taken.
    fenced: Option<Fenced>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Land(Step),
    /// R gives up after its create or its In, as when another copy of the group fails.
    RollBack,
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
    Crash,
    Boot,
}

/// One change to the shipped code.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Mutation {
    /// A create's admission skips the refusal.
    NoCreateFence,
    /// A start of R's Pending copy skips the refusal.
    NoStartFence,
    /// A Held write for R skips the refusal.
    NoHoldFence,
    /// A stop tagged with R skips the refusal.
    NoStopFence,
    /// An In write of R's copy skips the refusal.
    NoInFence,
    /// The Restore reads the slot without waiting out the create lock.
    NoWaitForCreates,
    /// The Restore's start of O skips the mark under the claim.
    StartSkipsMark,
    /// A person's stop keeps the mark.
    PersonStopKeepsMark,
    /// A person's stop of a copy that stopped before the stop's turn returns without the
    /// claim, as `stop_checked` alone does.
    PersonStopSkipsStopped,
    /// The boot pass resumes every mark, refused or not.
    BootResumesBareMarks,
    /// The loop repeats a step that did not take effect.
    NoRepeatGuard,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StopFirstRestore {
    variant: Variant<Mutation>,
}

impl StopFirstRestore {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    /// Whether the fence refuses R's `effect`. One that lands after R's refusal is late.
    fn refuses(self, state: &mut State, effect: RunEffect<'_>, cut: Mutation) -> bool {
        let refuses = !self.has(cut) && state.refused && effect.fenced_run() == Some(&*RESTORED);
        if state.refused && !refuses {
            state.late = true;
        }
        refuses
    }

    /// `handoff::next` for the copy, from the owner's state.
    fn next(state: &State) -> Next<()> {
        let old = state.old.map(|old| Seen {
            rotation: old.rot.core(),
            running: old.running,
        });
        let slot = state.new.map(|new| InSlot {
            id: (),
            rotation: new.rot.core(),
            made_by_run: true,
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
                        run: Some(&RESTORED),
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
                if self.refuses(
                    state,
                    RunEffect::Route {
                        label: Some(&RESTORED),
                    },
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
                        run: Some(&RESTORED),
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
                let fenced = state.refused
                    && (RunEffect::Route {
                        label: Some(&OLDER),
                    })
                    .fenced_run()
                        == Some(&*RESTORED);
                if !fenced
                    && let Some(old) = state.old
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
        let rotation = new.rot.core();
        if self.refuses(
            state,
            RunEffect::Start {
                label: Some(&RESTORED),
                rotation: &rotation,
            },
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

    /// One Restore step; `Some(failed)` once it ends, `None` when O's health passed and
    /// the In write follows.
    fn act(self, state: &mut State, act: Act, healthy: bool) -> Option<bool> {
        state.acted = true;
        match act {
            Act::TakeOut => Some(match state.new.as_mut() {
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
                Some(new) if new.rot.removable() => {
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
        if old.rot != Rot::Held || !state.marked {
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
        let stop = RunEffect::Stop { run: None };
        if stop.fenced_run().is_none() && !self.has(Mutation::PersonStopKeepsMark) {
            state.marked = false;
        }
    }
}

impl Model for StopFirstRestore {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            old: Some(Container {
                rot: Rot::In,
                running: true,
            }),
            new: None,
            marked: false,
            refused: false,
            run: Some(Step::HoldOld),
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
            fenced: None,
        }]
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
                actions.push(Action::Act { healthy: true });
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
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.fenced = None;
        match action {
            Action::Land(step) => self.land(&mut state, step),
            Action::RollBack => state.run = Some(Step::GoneNew),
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
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONE_RUNNING, |_, state: &State| {
                !(state.old.is_some_and(|old| old.running)
                    && state.new.is_some_and(|new| new.running))
            }),
            Property::always(NO_LATE_EFFECT, |_, state: &State| !state.late),
            Property::always(OBLIGATION_OWNED, |_, state: &State| {
                !(state.refused && state.marked) || state.booting || state.process != Process::Idle
            }),
            Property::always(BOUNDED, |_, state: &State| state.process.acts() <= MAX_ACTS),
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
        ]
    }
}

const ONE_RUNNING: &str = "O and N never run at once";
const NO_LATE_EFFECT: &str = "no Held, stop, create, start or In of R lands after R's refusal";
const OBLIGATION_OWNED: &str =
    "a mark of a refused run always has a Restore working on it, or a boot that resumes one";
const BOUNDED: &str = "a Restore takes at most four steps per copy";
const USER_STOP_WINS: &str = "no Restore starts or routes O after a person's stop of it";
const ONLY_WHEN_ASKED: &str = "no Restore acts unless someone asked for one";
const RESTORED_SERVES: &str = "a Restore ends Restored only with O In and running";
const RESTORED_CLEARS: &str = "a Restore ends Restored only with no Pending N left";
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
            "{n:2}. {what}\n    O={} N={} marked={} refused={} next={:?} create={:?} restore={:?} person={:?}{}",
            container_words(state.old),
            container_words(state.new),
            state.marked,
            state.refused,
            state.run,
            state.creating,
            state.process,
            state.person,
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
        Action::Crash => "the daemon crashes".to_owned(),
        Action::Boot => "the daemon boots; its boot pass runs".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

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

    /// Every interleaving of R's steps, landing late or never, its rollback, a resent
    /// create, a Restore asked once or twice, a person's stop, and a crash anywhere keeps
    /// every property, and every `sometimes` is reached.
    #[test]
    fn a_restore_takes_back_only_what_the_run_handed_off() {
        let checker = check(StopFirstRestore {
            variant: Variant::Shipped,
        });
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// With no fence at admission, R's create lands after the Restore started O, and O is
    /// reported Restored beside a Pending N.
    #[test]
    fn the_create_is_fenced_at_admission() {
        breaks(mutated(Mutation::NoCreateFence), RESTORED_CLEARS);
    }

    /// With no fence at the start, a create admitted before the refusal starts N after it.
    #[test]
    fn the_start_of_a_pending_copy_is_fenced() {
        breaks(mutated(Mutation::NoStartFence), NO_LATE_EFFECT);
    }

    /// With no fence on Held, R's Hold lands after a Restore found nothing to restore, and
    /// its mark is left with no Restore to finish it.
    #[test]
    fn the_hold_is_fenced() {
        breaks(mutated(Mutation::NoHoldFence), OBLIGATION_OWNED);
    }

    /// With no fence on a tagged stop, a stop that was draining stops O between its health
    /// and its In write, and the Restore reports a stopped O Restored.
    #[test]
    fn a_draining_stop_is_fenced() {
        breaks(mutated(Mutation::NoStopFence), RESTORED_SERVES);
    }

    /// With no fence on In, R routes N while the Restore removes it.
    #[test]
    fn the_in_of_the_runs_copy_is_fenced() {
        breaks(mutated(Mutation::NoInFence), NO_LATE_EFFECT);
    }

    /// Without the wait, a create admitted before the refusal makes N after the Restore read
    /// an empty slot, and N is left Pending beside a restored O.
    #[test]
    fn the_restore_waits_out_the_create_lock() {
        breaks(mutated(Mutation::NoWaitForCreates), RESTORED_CLEARS);
    }

    /// Without the mark under the claim, a person's stop between the Restore's read and its
    /// start is undone.
    #[test]
    fn the_start_rechecks_the_mark() {
        breaks(mutated(Mutation::StartSkipsMark), USER_STOP_WINS);
    }

    /// A person's stop that keeps the mark is undone by the next Restore.
    #[test]
    fn a_persons_stop_ends_the_hand_off() {
        breaks(mutated(Mutation::PersonStopKeepsMark), USER_STOP_WINS);
    }

    /// A person's stop that read O running, while R's stop stopped it first, would return
    /// with the mark standing, and a Restore would start O again.
    #[test]
    fn a_persons_stop_of_a_stopped_copy_ends_the_hand_off() {
        breaks(mutated(Mutation::PersonStopSkipsStopped), USER_STOP_WINS);
    }

    /// Resuming a mark no Restore refused brings O back under a live run, which then starts
    /// N beside it.
    #[test]
    fn the_boot_pass_resumes_only_refused_runs() {
        breaks(mutated(Mutation::BootResumesBareMarks), ONLY_WHEN_ASKED);
        breaks(mutated(Mutation::BootResumesBareMarks), ONE_RUNNING);
    }

    /// Without the repeat guard, a Restore whose O never turns healthy loops for good.
    #[test]
    fn a_step_without_effect_ends_the_restore() {
        breaks(mutated(Mutation::NoRepeatGuard), BOUNDED);
    }
}
