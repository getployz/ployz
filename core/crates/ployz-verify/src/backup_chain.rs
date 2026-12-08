//! One Volume's backups in the Organization's bucket over time: its Server's ticks on the
//! fixed schedule, uploads that put their objects then write a manifest and stall while time
//! passes, writes to the Volume, and two Servers pruning the Volume's prefix, as around a
//! move, one with its clock an hour ahead, each listing, deleting one object at a time and
//! crashing mid-prune.
//!
//! The model runs the schedule in small units: an hour is 1, a day 3, a week 6 and a month
//! 12, and a backup of each tier is kept 2, 3, 10 and 26 after its snapshot, tight enough
//! that an hourly late in its day finds its daily ending first. The decisions are the
//! production `ployz_decide::backup` functions with that schedule, so a rule that holds for
//! any schedule holds for the fixed one.

use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

use ployz_decide::backup::{
    Delete, Listed, Newest, Plan, Schedule, Tier, due, plan, plan_past_ending_base, prune,
    worth_finishing,
};
use stateright::{Model, Property};

use crate::harness::{Coverage, Variant};

const SCHEDULE: Schedule = Schedule {
    hour: Duration::from_secs(1),
    day: Duration::from_secs(3),
    week: Duration::from_secs(6),
    month: Duration::from_secs(12),
    hourly_kept: Duration::from_secs(2),
    daily_kept: Duration::from_secs(3),
    weekly_kept: Duration::from_secs(10),
    monthly_kept: Duration::from_secs(26),
};

fn at(unit: u8) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(u64::from(unit))
}

fn unit(time: SystemTime) -> u8 {
    let secs = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("model time after the epoch")
        .as_secs();
    u8::try_from(secs).unwrap_or(u8::MAX)
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Backup {
    tier: Tier,
    snapped: u8,
    version: u8,
    base: Option<usize>,
    objects: bool,
    manifest: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Pruner {
    /// How far its clock runs ahead of the uploader's.
    ahead: u8,
    deletes: Vec<Delete<usize>>,
    runs: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Event {
    Diff,
    FullForEndingBase,
    QuietSkip,
    Monthly,
    Abandoned,
    Pruned,
    CutShort,
    OrphansTaken,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    now: u8,
    version: u8,
    backups: Vec<Backup>,
    in_flight: Option<usize>,
    stalls: u8,
    pruners: Vec<Pruner>,
    crashes: u8,
    event: Option<Event>,
}

impl State {
    fn chain(&self, backup: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut next = Some(backup);
        while let Some(index) = next {
            chain.push(index);
            next = self.backups.get(index).and_then(|backup| backup.base);
        }
        chain
    }

    fn listed(&self) -> Vec<Listed<usize>> {
        self.backups
            .iter()
            .enumerate()
            .filter(|(_, backup)| backup.manifest)
            .map(|(index, backup)| Listed {
                backup: index,
                tier: backup.tier,
                snapped: at(backup.snapped),
                base: backup.base,
            })
            .collect()
    }

    fn orphans(&self) -> Vec<(usize, Tier, SystemTime)> {
        self.backups
            .iter()
            .enumerate()
            .filter(|(_, backup)| backup.objects && !backup.manifest)
            .map(|(index, backup)| (index, backup.tier, at(backup.snapped)))
            .collect()
    }

    fn newest(&self) -> Newest {
        let mut newest = Newest::default();
        for listed in self.listed() {
            let slot = match listed.tier {
                Tier::Hourly => &mut newest.hourly,
                Tier::Daily => &mut newest.daily,
                Tier::Weekly => &mut newest.weekly,
                Tier::Monthly => &mut newest.monthly,
            };
            *slot = (*slot).max(Some(listed.snapped));
        }
        newest
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    /// A diff goes against its base however soon the base ends.
    NoOutlive,
    /// A prune takes a backup the moment its tier's time is up, with no hour's grace.
    NoGrace,
    /// A prune deletes a backup's objects before its manifest.
    ObjectsFirst,
    /// A weekly is skipped when nothing was written since the newest full.
    SkipQuietWeekly,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Scenario {
    /// Writes, uploads that stall while time passes, and two pruners that may crash.
    Busy,
    /// Nobody writes, every upload finishes within its tick, and one pruner.
    Quiet,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Tick,
    Write,
    Put,
    Manifest,
    List(usize),
    Step(usize),
    Crash(usize),
}

#[derive(Clone, Copy, Debug)]
struct BackupChain {
    scenario: Scenario,
    variant: Variant<Mutation>,
    until: u8,
}

const BUSY: BackupChain = BackupChain {
    scenario: Scenario::Busy,
    variant: Variant::Shipped,
    until: 9,
};

const QUIET: BackupChain = BackupChain {
    scenario: Scenario::Quiet,
    variant: Variant::Shipped,
    until: 26,
};

impl BackupChain {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    const fn busy(self) -> bool {
        matches!(self.scenario, Scenario::Busy)
    }

    fn start(self, state: &mut State) {
        let Some(tier) = due(&SCHEDULE, &state.newest(), at(state.now)) else {
            return;
        };
        let listed = state.listed();
        let written_since = |base: &usize| {
            state
                .backups
                .get(*base)
                .is_some_and(|base| state.version > base.version)
        };
        let decided = if self.has(Mutation::NoOutlive) {
            plan_past_ending_base(&SCHEDULE, tier, &listed, written_since, at(state.now))
        } else {
            plan(&SCHEDULE, tier, &listed, written_since, at(state.now))
        };
        let skipped = self.has(Mutation::SkipQuietWeekly)
            && decided == Plan::Full
            && tier.full()
            && listed.iter().any(|listed| {
                listed.tier.full()
                    && state
                        .backups
                        .get(listed.backup)
                        .is_some_and(|backup| backup.version == state.version)
            });
        let decided = if skipped { Plan::Skip } else { decided };
        let base = match decided {
            Plan::Skip => {
                state.event = Some(Event::QuietSkip);
                return;
            }
            Plan::Diff { base } => {
                state.event = Some(Event::Diff);
                Some(base)
            }
            Plan::Full => {
                if tier
                    .base()
                    .is_some_and(|least| listed.iter().any(|candidate| candidate.tier >= least))
                {
                    state.event = Some(Event::FullForEndingBase);
                }
                if tier == Tier::Monthly {
                    state.event = Some(Event::Monthly);
                }
                None
            }
        };
        state.backups.push(Backup {
            tier,
            snapped: state.now,
            version: state.version,
            base,
            objects: false,
            manifest: false,
        });
        state.in_flight = Some(state.backups.len() - 1);
    }

    fn prune(self, state: &State, clock: u8) -> Vec<Delete<usize>> {
        let schedule = if self.has(Mutation::NoGrace) {
            Schedule {
                hour: Duration::ZERO,
                ..SCHEDULE
            }
        } else {
            SCHEDULE
        };
        let deletes = prune(&schedule, &state.listed(), &state.orphans(), at(clock));
        if !self.has(Mutation::ObjectsFirst) {
            return deletes;
        }
        let mut reordered = Vec::new();
        let mut rest = deletes.into_iter().peekable();
        while let Some(delete) = rest.next() {
            if let Delete::Manifest(backup) = delete
                && rest.next_if_eq(&Delete::Objects(backup)).is_some()
            {
                reordered.push(Delete::Objects(backup));
            }
            reordered.push(delete);
        }
        reordered
    }
}

impl Model for BackupChain {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let pruners = if self.busy() {
            vec![
                Pruner {
                    ahead: 0,
                    deletes: Vec::new(),
                    runs: 1,
                },
                Pruner {
                    ahead: 1,
                    deletes: Vec::new(),
                    runs: 1,
                },
            ]
        } else {
            vec![Pruner {
                ahead: 1,
                deletes: Vec::new(),
                runs: 3,
            }]
        };
        let mut state = State {
            now: 0,
            version: 0,
            backups: Vec::new(),
            in_flight: None,
            stalls: if self.busy() { 2 } else { 0 },
            pruners,
            crashes: u8::from(self.busy()),
            event: None,
        };
        self.start(&mut state);
        vec![state]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.now < self.until && (state.in_flight.is_none() || state.stalls > 0) {
            actions.push(Action::Tick);
        }
        if self.busy() && state.version < 2 {
            actions.push(Action::Write);
        }
        if let Some(index) = state.in_flight {
            if state
                .backups
                .get(index)
                .is_some_and(|backup| backup.objects)
            {
                actions.push(Action::Manifest);
            } else {
                actions.push(Action::Put);
            }
        }
        for (index, pruner) in state.pruners.iter().enumerate() {
            if pruner.deletes.is_empty() {
                if pruner.runs > 0 {
                    actions.push(Action::List(index));
                }
            } else {
                actions.push(Action::Step(index));
                if state.crashes > 0 {
                    actions.push(Action::Crash(index));
                }
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.event = None;
        match action {
            Action::Tick => {
                if state.in_flight.is_some() {
                    state.stalls -= 1;
                }
                state.now += 1;
                if state.in_flight.is_none() {
                    self.start(&mut state);
                }
            }
            Action::Write => state.version += 1,
            Action::Put => {
                let index = state.in_flight?;
                state.backups.get_mut(index)?.objects = true;
            }
            Action::Manifest => {
                let index = state.in_flight.take()?;
                let now = state.now;
                let backup = state.backups.get_mut(index)?;
                if worth_finishing(&SCHEDULE, backup.tier, at(backup.snapped), at(now)) {
                    backup.manifest = true;
                } else {
                    state.event = Some(Event::Abandoned);
                }
            }
            Action::List(index) => {
                let clock = state.now + state.pruners.get(index)?.ahead;
                let deletes = self.prune(&state, clock);
                if deletes.iter().any(|delete| {
                    matches!(delete, Delete::Objects(backup)
                        if !deletes.contains(&Delete::Manifest(*backup)))
                }) {
                    state.event = Some(Event::OrphansTaken);
                }
                let pruner = state.pruners.get_mut(index)?;
                pruner.runs -= 1;
                pruner.deletes = deletes;
            }
            Action::Step(index) => {
                let delete = state.pruners.get_mut(index)?.deletes.remove(0);
                match delete {
                    Delete::Manifest(backup) => {
                        let backup = state.backups.get_mut(backup)?;
                        if backup.manifest {
                            state.event = Some(Event::Pruned);
                        }
                        backup.manifest = false;
                    }
                    Delete::Objects(backup) => state.backups.get_mut(backup)?.objects = false,
                }
            }
            Action::Crash(index) => {
                let pruner = state.pruners.get_mut(index)?;
                if matches!(pruner.deletes.first(), Some(Delete::Objects(_))) {
                    state.event = Some(Event::CutShort);
                }
                pruner.deletes.clear();
                state.crashes -= 1;
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![Property::always(LISTED_WHOLE, |_, state: &State| {
            listed_whole(state)
        })];
        if !self.busy() {
            properties.push(Property::always(QUIET_HAS_A_WEEK, |_, state: &State| {
                quiet_has_a_week(state)
            }));
        }
        properties.extend(crate::harness::sometimes(COVERAGE, self));
        properties
    }
}

fn listed_whole(state: &State) -> bool {
    state.backups.iter().enumerate().all(|(index, backup)| {
        !backup.manifest
            || state.chain(index).into_iter().all(|link| {
                state
                    .backups
                    .get(link)
                    .is_some_and(|link| link.manifest && link.objects)
            })
    })
}

fn quiet_has_a_week(state: &State) -> bool {
    let week = unit(at(0) + SCHEDULE.week);
    state.now < week
        || state
            .listed()
            .iter()
            .any(|listed| state.now - unit(listed.snapped) <= week)
}

const LISTED_WHOLE: &str =
    "every listed backup's manifest names only objects in the bucket, its chain's included";
const QUIET_HAS_A_WEEK: &str =
    "a Volume nobody writes always has a listed chain younger than a week";

fn busy(model: &BackupChain) -> bool {
    model.variant.is_shipped() && model.busy()
}

fn quiet(model: &BackupChain) -> bool {
    model.variant.is_shipped() && !model.busy()
}

const COVERAGE: &[Coverage<BackupChain>] = &[
    Coverage {
        name: "an hourly or daily goes up as a diff against its base",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Diff),
    },
    Coverage {
        name: "an upload whose base ends first goes up as a full",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::FullForEndingBase),
    },
    Coverage {
        name: "an upload past its tier's time is abandoned before its manifest",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Abandoned),
    },
    Coverage {
        name: "a prune deletes a listed backup past its time",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Pruned),
    },
    Coverage {
        name: "a crash cuts a prune short between a manifest and its objects",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::CutShort),
    },
    Coverage {
        name: "a prune takes objects no manifest names",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::OrphansTaken),
    },
    Coverage {
        name: "a diff with nothing written since its base is skipped",
        on: quiet,
        omit: None,
        reached: |_, state| state.event == Some(Event::QuietSkip),
    },
    Coverage {
        name: "a weekly a month after the last monthly goes up as a monthly",
        on: quiet,
        omit: None,
        reached: |_, state| state.event == Some(Event::Monthly),
    },
    Coverage {
        name: "a prune deletes a backup a Volume nobody writes outgrew",
        on: quiet,
        omit: None,
        reached: |_, state| state.event == Some(Event::Pruned),
    },
];

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let _ = writeln!(
            story,
            "{n:2}. {what} now={} version={} event={:?}",
            state.now, state.version, state.event
        );
        for (index, backup) in state.backups.iter().enumerate() {
            let _ = writeln!(
                story,
                "    #{index} {:?} snapped {} base {:?} objects {} manifest {}",
                backup.tier, backup.snapped, backup.base, backup.objects, backup.manifest
            );
        }
        for (index, pruner) in state.pruners.iter().enumerate() {
            if !pruner.deletes.is_empty() {
                let _ = writeln!(story, "    pruner {index} next {:?}", pruner.deletes);
            }
        }
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for BackupChain {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn changed(model: BackupChain, mutation: Mutation) -> BackupChain {
        BackupChain {
            variant: Variant::Proposed(mutation),
            ..model
        }
    }

    #[test]
    fn nothing_a_listed_backup_depends_on_is_pruned() {
        let checker = check(BUSY);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn a_volume_nobody_writes_keeps_a_chain_younger_than_a_week() {
        let checker = check(QUIET);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn a_diff_goes_only_against_a_base_that_outlives_it() {
        breaks(changed(BUSY, Mutation::NoOutlive), LISTED_WHOLE);
    }

    #[test]
    fn a_prune_waits_an_hour_past_a_backups_time() {
        breaks(changed(BUSY, Mutation::NoGrace), LISTED_WHOLE);
    }

    #[test]
    fn a_prune_deletes_a_manifest_before_its_objects() {
        breaks(changed(BUSY, Mutation::ObjectsFirst), LISTED_WHOLE);
    }

    #[test]
    fn a_weekly_full_is_never_skipped() {
        breaks(changed(QUIET, Mutation::SkipQuietWeekly), QUIET_HAS_A_WEEK);
    }
}
