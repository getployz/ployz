use std::fmt::Write as _;
use std::ops::{Index, IndexMut};

use ployz_decide::github_build::{
    self as real, EndKind, First, GithubLook, Hold, Taken, Target, github_check_in_holds,
    github_end_holds,
};
use stateright::{Model, Property};

use crate::harness::Narrated;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Build {
    Web,
    Api,
}

const BUILDS: [Build; 2] = [Build::Web, Build::Api];

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Both<T> {
    web: T,
    api: T,
}

impl<T: Copy + PartialEq> Both<T> {
    const fn of(value: T) -> Self {
        Self {
            web: value,
            api: value,
        }
    }

    fn contains(&self, value: &T) -> bool {
        self.web == *value || self.api == *value
    }
}

impl<T> Index<Build> for Both<T> {
    type Output = T;

    fn index(&self, build: Build) -> &T {
        match build {
            Build::Web => &self.web,
            Build::Api => &self.api,
        }
    }
}

impl<T> IndexMut<Build> for Both<T> {
    fn index_mut(&mut self, build: Build) -> &mut T {
        match build {
            Build::Web => &mut self.web,
            Build::Api => &mut self.api,
        }
    }
}

pub(crate) const PRESENT_NOT_PASSED_ON: &str =
    "a build the run held at its check-in is never passed on";
pub(crate) const SKIPPED_ONLY_AFTER_THE_WAIT: &str =
    "a build is skipped for a closed cohort only once the check-in's wait ran out";
pub(crate) const NO_END_WHILE_BUILDING: &str =
    "no walk ends a build the runner is still building while the run goes on";
pub(crate) const ONE_CHECK_IN: &str = "the run checks in once";
pub(crate) const EVERY_BUILD_ENDS: &str = "every build ends once nothing else can happen";
pub(crate) const ONE_RERUN: &str = "GitHub is asked to run a push's run again at most once";
pub(crate) const NONE_HANDED_AFTER_CLOSE: &str =
    "no build is handed to a run after its check-in closed";

const BOTH_BUILT: &str = "the run builds both Services";
const LATE_SKIPPED: &str = "a Deployment that follows the run late is skipped";
const SIBLING_FAILS_ALONE: &str = "one build fails and the other is built";
const ACCEPTED_UNBUILT: &str = "the run ends before it built a build it took";
const RERUN_BUILT: &str = "a run that ended before any build followed it builds both once rerun";

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Broken {
    pub(crate) first_row: bool,
    pub(crate) early_closure: bool,
    pub(crate) report_as_run_end: bool,
    pub(crate) replay: bool,
    pub(crate) unlocked_hand_off: bool,
    pub(crate) rerun_each: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct BuildCohort {
    pub(crate) broken: Broken,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Held {
    Dispatched,
    Accepted,
    Granted { accepted: bool },
    Reported,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Status {
    Building,
    Built,
    Failed,
    Pending,
    Skipped,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Walk {
    Admitted,
    Rerunning,
    Handing,
    Following,
    Looking { limit_looked: bool },
    Done,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Runner {
    Waiting,
    Building { next: usize, granted: bool },
    Exited,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    walks: Both<Walk>,
    rows: Both<Option<Held>>,
    status: Both<Status>,
    taken: Vec<Build>,
    present: Both<bool>,
    closed: Option<Closure>,
    runner: Runner,
    run_ended: bool,
    woken: bool,
    check_ins: u8,
    reran: bool,
    reruns: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Closure {
    Settled,
    TimedOut,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Follow(Build),
    Rerun(Build),
    Hand(Build),
    RecordStarts(Build),
    StartLimit(Build),
    Look(Build),
    CheckIn,
    WaitRunsOut,
    Grant,
    Report { built: bool },
    RunnerStops,
    RunEnds,
}

impl State {
    fn pending(&self) -> bool {
        BUILDS.into_iter().any(|build| {
            matches!(
                self.walks[build],
                Walk::Admitted | Walk::Rerunning | Walk::Handing | Walk::Following
            )
        })
    }

    fn hold(&self, build: Build) -> Option<Hold> {
        self.rows[build].map(|held| match held {
            Held::Dispatched => Hold::Dispatched,
            Held::Accepted => Hold::Accepted,
            Held::Granted { .. } => Hold::CheckedIn,
            Held::Reported => Hold::Reported,
        })
    }

    fn building(&self) -> Option<Build> {
        match self.runner {
            Runner::Building {
                next,
                granted: true,
            } => self.taken.get(next).copied(),
            Runner::Waiting | Runner::Building { .. } | Runner::Exited => None,
        }
    }

    fn end_run(&mut self) {
        self.run_ended = true;
        self.runner = Runner::Exited;
        self.woken = true;
    }

    fn end(&mut self, build: Build, kind: EndKind, status: Status) -> bool {
        let target = Target::Run {
            building_on: self.hold(build),
        };
        if !github_end_holds(kind, target) {
            return false;
        }
        self.status[build] = status;
        self.walks[build] = Walk::Done;
        true
    }

    fn check_in(&mut self, broken: Broken, timed_out: bool) {
        self.check_ins += 1;
        if self.closed.is_some() {
            self.runner = Runner::Exited;
            self.run_ended = true;
            self.woken = true;
            return;
        }
        let mut taken = Vec::new();
        for build in BUILDS {
            self.present[build] = self.rows[build] == Some(Held::Dispatched)
                && self.status[build] == Status::Building;
            if !github_check_in_holds(self.hold(build), self.status[build] == Status::Building)
                || self.rows[build] != Some(Held::Dispatched)
            {
                continue;
            }
            if broken.first_row && !taken.is_empty() {
                continue;
            }
            if !broken.first_row {
                self.rows[build] = Some(Held::Accepted);
            }
            taken.push(build);
        }
        if taken.is_empty() {
            self.end_run();
            return;
        }
        if !broken.first_row {
            self.closed = Some(if timed_out {
                Closure::TimedOut
            } else {
                Closure::Settled
            });
        }
        self.taken = taken;
        self.runner = Runner::Building {
            next: 0,
            granted: false,
        };
    }
}

impl Model for BuildCohort {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            walks: Both::of(Walk::Admitted),
            rows: Both::of(None),
            status: Both::of(Status::Building),
            taken: Vec::new(),
            present: Both::of(false),
            closed: None,
            runner: Runner::Waiting,
            run_ended: false,
            woken: false,
            check_ins: 0,
            reran: false,
            reruns: 0,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let broken = self.broken;
        for build in BUILDS {
            match state.walks[build] {
                Walk::Admitted => actions.push(Action::Follow(build)),
                Walk::Rerunning => actions.push(Action::Rerun(build)),
                Walk::Handing => actions.push(Action::Hand(build)),
                Walk::Following => actions.push(Action::RecordStarts(build)),
                Walk::Looking { limit_looked } => {
                    if !limit_looked {
                        actions.push(Action::StartLimit(build));
                    }
                    let reported = state.rows[build] == Some(Held::Reported);
                    let ended = state.run_ended || (broken.report_as_run_end && state.woken);
                    if reported || ended {
                        actions.push(Action::Look(build));
                    }
                }
                Walk::Done => {}
            }
        }
        match state.runner {
            Runner::Waiting => {
                let holds = state.rows.contains(&Some(Held::Dispatched));
                let settled = !state.pending() || (broken.early_closure && holds);
                if settled && (holds || state.closed.is_some()) {
                    actions.push(Action::CheckIn);
                }
                actions.push(Action::WaitRunsOut);
            }
            Runner::Building { granted, .. } => {
                if granted {
                    actions.push(Action::Report { built: true });
                    actions.push(Action::Report { built: false });
                } else {
                    actions.push(Action::Grant);
                }
                actions.push(Action::RunnerStops);
            }
            Runner::Exited => {
                if !state.run_ended {
                    actions.push(Action::RunEnds);
                }
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let broken = self.broken;
        let mut state = last.clone();
        match action {
            Action::Follow(build) => {
                if state.closed.is_some() {
                    if broken.replay && state.run_ended && !state.reran {
                        state.reran = true;
                        state.run_ended = false;
                        state.runner = Runner::Waiting;
                        state.rows[build] = Some(Held::Dispatched);
                        state.walks[build] = Walk::Following;
                    } else {
                        state.status[build] = Status::Skipped;
                        state.walks[build] = Walk::Done;
                    }
                } else if state.run_ended {
                    state.walks[build] = Walk::Rerunning;
                } else if broken.unlocked_hand_off {
                    state.walks[build] = Walk::Handing;
                } else {
                    state.rows[build] = Some(Held::Dispatched);
                    state.walks[build] = Walk::Following;
                }
            }
            Action::Rerun(build) => {
                if state.reruns == 0 || broken.rerun_each {
                    state.reruns += 1;
                    state.run_ended = false;
                    state.runner = Runner::Waiting;
                    state.woken = false;
                    state.check_ins = 0;
                }
                if state.closed.is_some() {
                    state.status[build] = Status::Skipped;
                    state.walks[build] = Walk::Done;
                } else if state.run_ended {
                    state.status[build] = Status::Pending;
                    state.walks[build] = Walk::Done;
                } else {
                    state.rows[build] = Some(Held::Dispatched);
                    state.walks[build] = Walk::Following;
                }
            }
            Action::Hand(build) => {
                state.rows[build] = Some(Held::Dispatched);
                state.walks[build] = Walk::Following;
            }
            Action::RecordStarts(build) => {
                state.walks[build] = Walk::Looking {
                    limit_looked: false,
                };
            }
            Action::StartLimit(build) => {
                state.walks[build] = Walk::Looking { limit_looked: true };
                if let First::Unstarted(_) = real::first(state.taken(build), GithubLook::StartLimit)
                {
                    state.end(build, EndKind::Unstarted, Status::Pending);
                }
            }
            Action::Look(build) => {
                if state.rows[build] == Some(Held::Reported) {
                    state.walks[build] = Walk::Done;
                } else {
                    match real::first(state.taken(build), GithubLook::Ended) {
                        First::Unstarted(_) => {
                            state.end(build, EndKind::Unstarted, Status::Pending);
                        }
                        First::Unbuilt(_) | First::ReadGrant(()) => {
                            state.end(build, EndKind::Failed, Status::Failed);
                        }
                    }
                }
            }
            Action::CheckIn => state.check_in(broken, false),
            Action::WaitRunsOut => {
                if state.rows.contains(&Some(Held::Dispatched)) || state.closed.is_some() {
                    state.check_in(broken, true);
                } else {
                    state.check_ins += 1;
                    state.end_run();
                }
            }
            Action::Grant => {
                let Runner::Building { next, .. } = state.runner else {
                    unreachable!("a grant is offered while building")
                };
                let build = *state
                    .taken
                    .get(next)
                    .expect("a grant is offered for a build the run took");
                let accepted = state.rows[build] == Some(Held::Accepted);
                if !github_check_in_holds(
                    state.hold(build),
                    state.status[build] == Status::Building,
                ) {
                    state.advance();
                    return Some(state);
                }
                state.rows[build] = Some(Held::Granted { accepted });
                state.runner = Runner::Building {
                    next,
                    granted: true,
                };
            }
            Action::Report { built } => {
                let build = state
                    .building()
                    .expect("a report is offered while building");
                if state.status[build] == Status::Building {
                    state.rows[build] = Some(Held::Reported);
                    state.status[build] = if built { Status::Built } else { Status::Failed };
                }
                let open = BUILDS.into_iter().any(|other| {
                    other != build
                        && matches!(
                            state.rows[other],
                            Some(Held::Dispatched | Held::Accepted | Held::Granted { .. })
                        )
                        && state.status[other] == Status::Building
                });
                if broken.report_as_run_end || !open {
                    state.woken = true;
                }
                state.advance();
            }
            Action::RunnerStops => state.runner = Runner::Exited,
            Action::RunEnds => state.end_run(),
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(PRESENT_NOT_PASSED_ON, |_, state: &State| {
                BUILDS
                    .into_iter()
                    .all(|build| !(state.present[build] && state.status[build] == Status::Pending))
            }),
            Property::always(SKIPPED_ONLY_AFTER_THE_WAIT, |_, state: &State| {
                !state.status.contains(&Status::Skipped) || state.closed == Some(Closure::TimedOut)
            }),
            Property::always(NO_END_WHILE_BUILDING, |_, state: &State| {
                state.run_ended
                    || state
                        .building()
                        .is_none_or(|build| state.status[build] == Status::Building)
            }),
            Property::always(ONE_CHECK_IN, |_, state: &State| state.check_ins <= 1),
            Property::always(EVERY_BUILD_ENDS, |model: &Self, state: &State| {
                let mut offered = Vec::new();
                model.actions(state, &mut offered);
                !offered.is_empty() || !state.status.contains(&Status::Building)
            }),
            Property::always(ONE_RERUN, |_, state: &State| state.reruns <= 1),
            Property::always(NONE_HANDED_AFTER_CLOSE, |_, state: &State| {
                state.closed.is_none()
                    || BUILDS.into_iter().all(|build| {
                        state.rows[build] != Some(Held::Dispatched)
                            || state.status[build] != Status::Building
                    })
            }),
            Property::sometimes(BOTH_BUILT, |_, state: &State| {
                state.status == Both::of(Status::Built)
            }),
            Property::sometimes(LATE_SKIPPED, |_, state: &State| {
                state.status.contains(&Status::Skipped)
            }),
            Property::sometimes(SIBLING_FAILS_ALONE, |_, state: &State| {
                state.status.contains(&Status::Failed) && state.status.contains(&Status::Built)
            }),
            Property::sometimes(RERUN_BUILT, |_, state: &State| {
                state.reruns == 1 && state.status == Both::of(Status::Built)
            }),
            Property::sometimes(ACCEPTED_UNBUILT, |_, state: &State| {
                state.run_ended
                    && BUILDS.into_iter().any(|build| {
                        state.walks[build] == Walk::Done
                            && state.status[build] == Status::Failed
                            && state.rows[build] == Some(Held::Accepted)
                    })
            }),
        ]
    }
}

impl State {
    fn taken(&self, build: Build) -> Taken<()> {
        match self.rows[build] {
            Some(Held::Granted { .. }) => Taken::Granted(()),
            Some(Held::Accepted) => Taken::Accepted,
            Some(Held::Dispatched | Held::Reported) | None => Taken::NotCheckedIn,
        }
    }

    fn advance(&mut self) {
        let Runner::Building { next, .. } = self.runner else {
            return;
        };
        self.runner = if next + 1 < self.taken.len() {
            Runner::Building {
                next: next + 1,
                granted: false,
            }
        } else {
            Runner::Exited
        };
    }
}

impl Narrated for BuildCohort {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        let mut story = String::new();
        for (step, (state, action)) in path.iter().enumerate() {
            let Some(action) = action else {
                let _ = writeln!(
                    story,
                    "{step}. ends with builds {:?}, rows {:?}, check-ins {}",
                    state.status, state.rows, state.check_ins
                );
                continue;
            };
            let line = match action {
                Action::Follow(build) => format!("Deployment {build:?}'s walk follows the run"),
                Action::Rerun(build) => {
                    format!("Deployment {build:?} asks GitHub to run the ended run again")
                }
                Action::Hand(build) => {
                    format!("Deployment {build:?} hands its build to the run it read open")
                }
                Action::RecordStarts(build) => format!("Deployment {build:?} records its starts"),
                Action::StartLimit(build) => {
                    format!("Deployment {build:?}'s walk looks at the start limit")
                }
                Action::Look(build) => format!("Deployment {build:?}'s walk looks at the run"),
                Action::CheckIn => "the runner checks in".to_owned(),
                Action::WaitRunsOut => "the runner's check-in stops waiting".to_owned(),
                Action::Grant => "the runner takes the next build's grant".to_owned(),
                Action::Report { built: true } => "the runner reports the build built".to_owned(),
                Action::Report { built: false } => "the runner reports the build failed".to_owned(),
                Action::RunnerStops => "the runner's job stops".to_owned(),
                Action::RunEnds => "GitHub ends the run".to_owned(),
            };
            let _ = writeln!(story, "{step}. {line}");
        }
        story
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker as _;

    use super::*;
    use crate::harness::{breaks, check};

    fn without(broken: Broken) -> BuildCohort {
        BuildCohort { broken }
    }

    #[test]
    fn the_cohort_builds_every_service_the_run_held() {
        let checker = check(BuildCohort::default());
        for property in [
            PRESENT_NOT_PASSED_ON,
            SKIPPED_ONLY_AFTER_THE_WAIT,
            NO_END_WHILE_BUILDING,
            ONE_CHECK_IN,
            EVERY_BUILD_ENDS,
            NONE_HANDED_AFTER_CLOSE,
            ONE_RERUN,
        ] {
            assert!(checker.discovery(property).is_none(), "{property} fails");
        }
        for reached in [
            BOTH_BUILT,
            LATE_SKIPPED,
            SIBLING_FAILS_ALONE,
            ACCEPTED_UNBUILT,
            RERUN_BUILT,
        ] {
            assert!(
                checker.discovery(reached).is_some(),
                "{reached} is never reached"
            );
        }
    }

    #[test]
    fn checking_in_for_the_first_build_alone_passes_the_other_on() {
        breaks(
            without(Broken {
                first_row: true,
                ..Broken::default()
            }),
            PRESENT_NOT_PASSED_ON,
        );
    }

    #[test]
    fn closing_before_every_deployment_followed_skips_one_that_was_on_its_way() {
        breaks(
            without(Broken {
                early_closure: true,
                ..Broken::default()
            }),
            SKIPPED_ONLY_AFTER_THE_WAIT,
        );
    }

    #[test]
    fn a_report_read_as_the_run_s_end_fails_the_build_still_building() {
        breaks(
            without(Broken {
                report_as_run_end: true,
                ..Broken::default()
            }),
            NO_END_WHILE_BUILDING,
        );
    }

    #[test]
    fn rerunning_a_run_that_took_its_builds_checks_in_again() {
        breaks(
            without(Broken {
                replay: true,
                ..Broken::default()
            }),
            ONE_CHECK_IN,
        );
    }

    #[test]
    fn handing_a_build_to_a_run_it_read_open_lets_the_check_in_close_without_it() {
        breaks(
            without(Broken {
                unlocked_hand_off: true,
                ..Broken::default()
            }),
            NONE_HANDED_AFTER_CLOSE,
        );
    }

    #[test]
    fn every_deployment_that_finds_the_run_ended_reruns_it() {
        breaks(
            without(Broken {
                rerun_each: true,
                ..Broken::default()
            }),
            ONE_RERUN,
        );
    }
}
