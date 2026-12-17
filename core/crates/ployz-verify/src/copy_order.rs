//! How two Deploy runs of Service `app/api` order their copies by gen, and what the
//! destination's guard and boot pass do with that order.
//!
//! Two operators, D1 and D2, each run one Deploy. A run plans, then starts executing, then
//! sends Create and then In to each of its two Machines; D1 places on M1 and M2, D2 on M2
//! and M3, so the runs meet on M2. Each step is one call:
//!
//! - Plan (`plan_deploy` taking a `DeploySnapshot`): the snapshot lists every copy that
//!   exists, or, stale, none of them, as when the newest copies sit on Servers the plan
//!   couldn't list. Its highest gen is the hint `Facts::newest_copy` carries.
//! - Start (`Approved::confirm` minting `exec::Start::now()` into `Gens::new`): the run
//!   mints its one gen with `ployz_decide::copy_gen::mint`, the call the executor makes,
//!   at the operator's clock. D1's clock is exact; D2's is exact, a second behind, or a
//!   second ahead, more than the whole schedule takes. Draws differ per operator.
//! - Create (`EnsureContainer` with `RunRotation::Pending`): a Pending copy at the run's gen.
//! - Read (`guard_reads` in ployzd's local_machine/rotation.rs, through `peer_containers`):
//!   an In asks each other Machine's owner for its copies directly. Each owner answers at
//!   its own moment, so other steps interleave between the reads. An owner that doesn't
//!   answer fails the In with no decision, which is the path where that In never lands.
//! - In (`confirm_newer`, then `newer_in` under the Service's claim): refused while a
//!   copy this Machine lists afresh, or one an owner answered with, is an In sibling at a
//!   strictly higher gen. Copies of the two runs supersede each other by spec, and one
//!   run's copies are `created_by` it, so every newer In sibling counts. `route_in` also
//!   runs this guard on earlier reads before it starts the copy; that check refuses only
//!   where a decision at that moment would, so the model keeps the deciding one. The
//!   guard lives in the daemon, so the model re-states it; the decision under check is
//!   `mint`.
//! - End: the run finishes or its operator dies. Steps it sent may still land after, as a
//!   dead run's late steps do, since nothing here waits on a run being alive.
//! - Power cycle (`boot_pass::candidates`): one Machine reads every owner's copies, then
//!   sets Out each of its In copies whose newest In sibling it sees has a strictly higher
//!   gen.
//!
//! Out of scope: drains and Global catch-up, which copy their source copy's gen; the
//! replica count the boot pass trims; Volumes, whose safety rides `VolumeGen`.

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    time::{Duration, SystemTime},
};

use ployz_core::Gen;
use ployz_decide::copy_gen::{self, CEILING};
use stateright::{Model, Property};

use crate::harness::Variant;

const RUNS: usize = 2;
const MACHINES: usize = 3;

/// Where each run places its copies.
const PLACED: [[usize; 2]; RUNS] = [[0, 1], [1, 2]];

/// The model's epoch on a real clock, and how far apart two steps that read it are.
const EPOCH_MS: u64 = 1_800_000_000_000;
const TICK_MS: u64 = 100;
const SKEW_MS: u64 = 1_000;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Clock {
    Behind,
    Exact,
    Ahead,
}

const CLOCKS: [Clock; 3] = [Clock::Behind, Clock::Exact, Clock::Ahead];

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Rotation {
    Pending,
    In,
    Out,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Copy {
    r#gen: u64,
    rotation: Rotation,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Phase {
    Idle,
    Planned,
    Started,
    Ended,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Run {
    clock: Clock,
    phase: Phase,
    /// The plan snapshot's highest gen.
    hint: Option<u64>,
    /// Ghost: the runs whose copies the plan listed.
    listed: BTreeSet<usize>,
    /// The minted gen, once started.
    r#gen: Option<u64>,
    /// Ghost: the other run had ended when this one started.
    after_other_ended: bool,
    /// Steps sent: Create then In, per placed Machine.
    sent: [u8; 2],
    /// What each owner answered the pending In on each placed Machine, by Machine.
    asked: [Answers; 2],
}

/// One In's reads: each owner's copies by run, once that owner answered.
type Answers = [Option<[Option<Copy>; RUNS]>; MACHINES];

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    /// Ticks of real time.
    now: u64,
    runs: [Run; RUNS],
    /// Each Machine's own copies, by run.
    local: [[Option<Copy>; RUNS]; MACHINES],
    power_cycled: bool,
    /// Ghost: an In refused, as (refused run, run of the newer copy).
    refusals: BTreeSet<(usize, usize)>,
    /// Ghost: the Machine that just ran its boot pass.
    booted: Option<usize>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Plan { run: usize, full: bool },
    Start(usize),
    Create { run: usize, at: usize },
    Read { run: usize, at: usize, owner: usize },
    In { run: usize, at: usize },
    End(usize),
    PowerCycle(usize),
}

/// One change to the shipped code.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Mutation {
    /// `mint` ignores the plan's newest copy.
    IgnoreHint,
    /// Each Create mints its own gen at the clock it reads, as a gen per Service step would.
    PerStep,
    /// The guard refuses at an equal gen too.
    GuardInclusive,
    /// The run mints when it plans, not when it starts executing.
    MintAtPlan,
    /// Today's numbering: the newest gen the run read, plus one.
    MaxPlusOne,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CopyOrder {
    variant: Variant<Mutation>,
}

impl CopyOrder {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn clock_ms(state: &State, clock: Clock) -> u64 {
        let real = EPOCH_MS + state.now * TICK_MS;
        match clock {
            Clock::Behind => real - SKEW_MS,
            Clock::Exact => real,
            Clock::Ahead => real + SKEW_MS,
        }
    }

    fn mint(self, state: &State, run: usize) -> u64 {
        let draw = u16::try_from(run).expect("a small run index");
        let hint = if self.has(Mutation::IgnoreHint) {
            None
        } else {
            state.run(run).hint
        };
        if self.has(Mutation::MaxPlusOne) {
            return hint.map_or(Gen::FIRST.get(), |hint| hint + 1);
        }
        let at = SystemTime::UNIX_EPOCH
            + Duration::from_millis(Self::clock_ms(state, state.run(run).clock));
        copy_gen::mint(at, draw, hint.map(Gen::new))
            .expect("the model's clocks stay below the ceiling")
            .get()
    }

    /// Every copy on every Machine, by run.
    fn all_copies(state: &State) -> impl Iterator<Item = (usize, Copy)> + '_ {
        state
            .local
            .iter()
            .flat_map(|copies| copies.iter().enumerate())
            .filter_map(|(run, copy)| copy.map(|copy| (run, copy)))
    }

    /// The In siblings an In of `run` on Machine `at` sees: the Machine's own copies,
    /// listed afresh, then what each owner answered.
    fn seen_in(state: &State, run: usize, at: usize) -> impl Iterator<Item = (usize, u64)> + '_ {
        let own = state.machine(at).iter().enumerate();
        let read = state
            .run(run)
            .asked
            .get(slot(run, at))
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|copies| copies.iter().enumerate());
        serving(own.chain(read))
    }

    /// Every In copy on every Machine, as the boot pass reads them from their owners.
    fn every_in(state: &State) -> impl Iterator<Item = (usize, u64)> + '_ {
        serving(
            state
                .local
                .iter()
                .flat_map(|copies| copies.iter().enumerate()),
        )
    }

    fn newer(self, sibling: u64, copy: u64) -> bool {
        if self.has(Mutation::GuardInclusive) {
            sibling >= copy
        } else {
            sibling > copy
        }
    }
}

impl Model for CopyOrder {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let mut starts = Vec::new();
        {
            for second in CLOCKS {
                let first = Clock::Exact;
                let run = |clock| Run {
                    clock,
                    phase: Phase::Idle,
                    hint: None,
                    listed: BTreeSet::new(),
                    r#gen: None,
                    after_other_ended: false,
                    sent: [0; 2],
                    asked: [[None; MACHINES]; 2],
                };
                starts.push(State {
                    now: 0,
                    runs: [run(first), run(second)],
                    local: [[None; RUNS]; MACHINES],
                    power_cycled: false,
                    refusals: BTreeSet::new(),
                    booted: None,
                });
            }
        }
        starts
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for (index, run) in state.runs.iter().enumerate() {
            match run.phase {
                Phase::Idle => {
                    actions.push(Action::Plan {
                        run: index,
                        full: true,
                    });
                    actions.push(Action::Plan {
                        run: index,
                        full: false,
                    });
                }
                Phase::Planned => actions.push(Action::Start(index)),
                Phase::Started => actions.push(Action::End(index)),
                Phase::Ended => {}
            }
            if matches!(run.phase, Phase::Started | Phase::Ended) {
                for ((at, sent), asked) in placed(index).into_iter().zip(run.sent).zip(run.asked) {
                    match sent {
                        0 => actions.push(Action::Create { run: index, at }),
                        1 => {
                            let unread: Vec<_> = (0..MACHINES)
                                .filter(|owner| *owner != at)
                                .filter(|owner| asked.get(*owner).is_some_and(Option::is_none))
                                .collect();
                            if unread.is_empty() {
                                actions.push(Action::In { run: index, at });
                            }
                            for owner in unread {
                                actions.push(Action::Read {
                                    run: index,
                                    at,
                                    owner,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if !state.power_cycled && Self::all_copies(state).next().is_some() {
            for at in 0..MACHINES {
                actions.push(Action::PowerCycle(at));
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.booted = None;
        match action {
            Action::Plan { run, full } => {
                state.now += 1;
                if full {
                    let copies: Vec<_> = Self::all_copies(&state).collect();
                    state.run_mut(run).hint = copies.iter().map(|(_, copy)| copy.r#gen).max();
                    state.run_mut(run).listed = copies.iter().map(|(of, _)| *of).collect();
                }
                state.run_mut(run).phase = Phase::Planned;
                if self.has(Mutation::MintAtPlan) {
                    let minted = self.mint(&state, run);
                    state.run_mut(run).r#gen = Some(minted);
                }
            }
            Action::Start(run) => {
                state.now += 1;
                let other_ended = state.run(1 - run).phase == Phase::Ended;
                state.run_mut(run).after_other_ended = other_ended;
                if !self.has(Mutation::MintAtPlan) {
                    let minted = self.mint(&state, run);
                    state.run_mut(run).r#gen = Some(minted);
                }
                state.run_mut(run).phase = Phase::Started;
            }
            Action::End(run) => state.run_mut(run).phase = Phase::Ended,
            Action::Create { run, at } => {
                state.now += 1;
                let r#gen = if self.has(Mutation::PerStep) {
                    self.mint(&state, run)
                } else {
                    state.run(run).r#gen.expect("a started run has a gen")
                };
                *state.copy_mut(at, run) = Some(Copy {
                    r#gen,
                    rotation: Rotation::Pending,
                });
                state.mark_sent(run, at, 1);
            }
            Action::Read { run, at, owner } => {
                let copies = *state.machine(owner);
                if let Some(answer) = state
                    .run_mut(run)
                    .asked
                    .get_mut(slot(run, at))
                    .and_then(|asked| asked.get_mut(owner))
                {
                    *answer = Some(copies);
                }
            }
            Action::In { run, at } => {
                let copy = state.copy(at, run)?;
                let newer = Self::seen_in(&state, run, at)
                    .filter(|(_, r#gen)| self.newer(*r#gen, copy.r#gen))
                    .max_by_key(|(_, r#gen)| *r#gen);
                state.mark_sent(run, at, 2);
                if let Some(asked) = state.run_mut(run).asked.get_mut(slot(run, at)) {
                    *asked = [None; MACHINES];
                }
                if copy.rotation != Rotation::Pending {
                    return Some(state);
                }
                match newer {
                    Some((blocker, _)) => {
                        state.refusals.insert((run, blocker));
                    }
                    None => {
                        *state.copy_mut(at, run) = Some(Copy {
                            rotation: Rotation::In,
                            ..copy
                        });
                    }
                }
            }
            Action::PowerCycle(at) => {
                let newest = Self::every_in(&state).map(|(_, r#gen)| r#gen).max();
                for copy in state.local.get_mut(at).into_iter().flatten().flatten() {
                    if copy.rotation == Rotation::In
                        && newest.is_some_and(|newest| newest > copy.r#gen)
                    {
                        copy.rotation = Rotation::Out;
                    }
                }
                state.power_cycled = true;
                state.booted = Some(at);
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(SAME_RUN_SHARES, |_, state: &State| {
                (0..RUNS).all(|run| {
                    let gens: BTreeSet<_> = state
                        .local
                        .iter()
                        .filter_map(|copies| {
                            copies.get(run).copied().flatten().map(|copy| copy.r#gen)
                        })
                        .collect();
                    gens.len() <= 1
                })
            }),
            Property::always(DISTINCT_RUNS, |_, state: &State| {
                match (state.runs[0].r#gen, state.runs[1].r#gen) {
                    (Some(first), Some(second)) => first != second,
                    _ => true,
                }
            }),
            Property::always(ORDER_FOLLOWS_EXECUTION, |_, state: &State| {
                (0..RUNS).all(|later| {
                    let (run, earlier) = (state.run(later), state.run(1 - later));
                    let (Some(late), Some(early)) = (run.r#gen, earlier.r#gen) else {
                        return true;
                    };
                    let ordered = run.clock >= earlier.clock || run.listed.contains(&(1 - later));
                    !(run.after_other_ended && ordered) || late > early
                })
            }),
            Property::always(NEVER_REFUSED_BY_LISTED, |_, state: &State| {
                state
                    .refusals
                    .iter()
                    .all(|(refused, by)| refused != by && !state.run(*refused).listed.contains(by))
            }),
            Property::always(NO_OLDER_OVER_SEEN, |_, state: &State| {
                state.booted.is_none_or(|at| {
                    let newest = CopyOrder::every_in(state).map(|(_, r#gen)| r#gen).max();
                    state.machine(at).iter().flatten().all(|copy| {
                        copy.rotation != Rotation::In
                            || newest.is_none_or(|newest| newest <= copy.r#gen)
                    })
                })
            }),
            Property::always(BELOW_CEILING, |_, state: &State| {
                state
                    .runs
                    .iter()
                    .filter_map(|run| run.r#gen)
                    .all(|r#gen| r#gen <= CEILING)
            }),
            Property::sometimes(LATE_IN_BESIDE_NEWER, |_, state: &State| {
                let ins: Vec<_> = CopyOrder::all_copies(state)
                    .filter(|(_, copy)| copy.rotation == Rotation::In)
                    .collect();
                ins.iter().any(|(run, older)| {
                    state.run(*run).phase == Phase::Ended
                        && ins
                            .iter()
                            .any(|(other, newer)| other != run && newer.r#gen > older.r#gen)
                })
            }),
            Property::sometimes(BOOT_PASS_RETIRES, |_, state: &State| {
                state.booted.is_some_and(|at| {
                    state
                        .machine(at)
                        .iter()
                        .flatten()
                        .any(|copy| copy.rotation == Rotation::Out)
                })
            }),
            Property::sometimes(CLOCK_BEHIND_REFUSED, |_, state: &State| {
                state.refusals.iter().any(|(refused, by)| {
                    state.run(*refused).clock < state.run(*by).clock
                        && state.run(*refused).after_other_ended
                })
            }),
        ]
    }
}

fn placed(run: usize) -> [usize; 2] {
    *PLACED.get(run).expect("a run")
}

/// Which of its placed Machines `at` is for `run`.
fn slot(run: usize, at: usize) -> usize {
    placed(run)
        .iter()
        .position(|machine| *machine == at)
        .expect("a placed Machine")
}

/// The In copies among `copies`, by run and gen.
fn serving<'a>(
    copies: impl Iterator<Item = (usize, &'a Option<Copy>)> + 'a,
) -> impl Iterator<Item = (usize, u64)> + 'a {
    copies.filter_map(|(run, copy)| {
        copy.filter(|copy| copy.rotation == Rotation::In)
            .map(|copy| (run, copy.r#gen))
    })
}

impl State {
    fn run(&self, run: usize) -> &Run {
        self.runs.get(run).expect("a run")
    }

    fn run_mut(&mut self, run: usize) -> &mut Run {
        self.runs.get_mut(run).expect("a run")
    }

    fn machine(&self, at: usize) -> &[Option<Copy>; RUNS] {
        self.local.get(at).expect("a Machine")
    }

    fn copy(&self, at: usize, run: usize) -> Option<Copy> {
        self.machine(at).get(run).copied().flatten()
    }

    fn copy_mut(&mut self, at: usize, run: usize) -> &mut Option<Copy> {
        self.local
            .get_mut(at)
            .and_then(|copies| copies.get_mut(run))
            .expect("a Machine and a run")
    }

    fn mark_sent(&mut self, run: usize, at: usize, step: u8) {
        if let Some(sent) = self.run_mut(run).sent.get_mut(slot(run, at)) {
            *sent = step;
        }
    }
}

const SAME_RUN_SHARES: &str = "every copy of one run has the same gen";
const DISTINCT_RUNS: &str = "two runs never mint the same gen";
const ORDER_FOLLOWS_EXECUTION: &str = "a run that starts after another ended mints above it, unless its clock is behind and its plan missed that run's copies";
const NEVER_REFUSED_BY_LISTED: &str =
    "no In is refused by a copy its own plan listed, or by its own run's copies";
const NO_OLDER_OVER_SEEN: &str =
    "after its boot pass a Machine routes no copy below a newer In sibling it sees";
const BELOW_CEILING: &str = "no run mints past 2^53 - 1";
const LATE_IN_BESIDE_NEWER: &str =
    "an ended run's copy is In beside a newer run's In copy its owner reads hadn't seen";
const BOOT_PASS_RETIRES: &str = "a boot pass sets Out a copy a newer one superseded";
const CLOCK_BEHIND_REFUSED: &str =
    "a run behind the clock whose plan missed the newer copies is refused NewerServing";

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), reads_as);
        led_by = *action;
        let runs: Vec<String> = state
            .runs
            .iter()
            .enumerate()
            .map(|(index, run)| {
                format!(
                    "D{}[{:?} {:?} hint={:?} gen={:?}]",
                    index + 1,
                    run.clock,
                    run.phase,
                    run.hint,
                    run.r#gen
                )
            })
            .collect();
        let machines: Vec<String> = state
            .local
            .iter()
            .enumerate()
            .map(|(at, copies)| {
                let held: Vec<String> = copies
                    .iter()
                    .enumerate()
                    .filter_map(|(run, copy)| {
                        copy.map(|copy| format!("D{}@{}:{:?}", run + 1, copy.r#gen, copy.rotation))
                    })
                    .collect();
                format!("M{}{{{}}}", at + 1, held.join(","))
            })
            .collect();
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    {} {} refusals={:?}",
            runs.join(" "),
            machines.join(" "),
            state.refusals
        );
    }
    story
}

fn reads_as(action: Action) -> String {
    match action {
        Action::Plan { run, full: true } => format!("D{}: plan_deploy lists every copy", run + 1),
        Action::Plan { run, full: false } => {
            format!("D{}: plan_deploy's snapshot misses every copy", run + 1)
        }
        Action::Start(run) => format!("D{}: confirm mints the run's gen", run + 1),
        Action::Create { run, at } => format!("D{}: Create on M{}", run + 1, at + 1),
        Action::Read { run, at, owner } => format!(
            "D{}'s In on M{} reads M{}'s copies from their owner",
            run + 1,
            at + 1,
            owner + 1
        ),
        Action::In { run, at } => format!("D{}: In on M{}, newer_in decides", run + 1, at + 1),
        Action::End(run) => format!("D{} ends; its sent steps may still land", run + 1),
        Action::PowerCycle(at) => format!("M{} powers off and on; the boot pass runs", at + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for CopyOrder {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn mutated(mutation: Mutation) -> CopyOrder {
        CopyOrder {
            variant: Variant::Proposed(mutation),
        }
    }

    /// Every interleaving of two runs, skewed clocks, stale plans, late steps, owner reads
    /// and a power cycle keeps every property, and every `sometimes` is reached.
    #[test]
    fn a_run_minted_gen_orders_copies_by_execution() {
        let checker = check(CopyOrder {
            variant: Variant::Shipped,
        });
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// Without the hint, a run behind the clock mints below a run it listed, and its In
    /// is refused by that run's copy.
    #[test]
    fn the_plan_hint_covers_a_clock_behind() {
        breaks(mutated(Mutation::IgnoreHint), NEVER_REFUSED_BY_LISTED);
    }

    /// A gen per step gives one run's copies different gens.
    #[test]
    fn one_gen_serves_the_whole_run() {
        breaks(mutated(Mutation::PerStep), SAME_RUN_SHARES);
    }

    /// Refusing at an equal gen, a run's copy is refused by its own copy on another Machine.
    #[test]
    fn the_guard_compares_strictly() {
        breaks(mutated(Mutation::GuardInclusive), NEVER_REFUSED_BY_LISTED);
    }

    /// Minted at plan time, a run that planned before another started executing sorts
    /// below it, though it started after that run ended.
    #[test]
    fn the_run_mints_when_it_starts_executing() {
        breaks(mutated(Mutation::MintAtPlan), ORDER_FOLLOWS_EXECUTION);
    }

    /// Today's max plus one gives two runs that read the same copies the same gen.
    #[test]
    fn max_plus_one_ties_concurrent_runs() {
        breaks(mutated(Mutation::MaxPlusOne), DISTINCT_RUNS);
    }
}
