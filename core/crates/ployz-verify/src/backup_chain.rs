use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

use ployz_decide::backup::{
    Listed, Newest, Pending, Plan, Pruned, Schedule, Since, Tier, due, plan, plan_ignoring_newer,
    prune, prune_ignoring_dependents, publishes, swept, swept_by_listing, uploads_to_hold,
};
use stateright::{Model, Property};

use crate::harness::{Coverage, Variant};

const SCHEDULE: Schedule = Schedule {
    hour: Duration::from_secs(1),
    day: Duration::from_secs(3),
    week: Duration::from_secs(6),
    month: Duration::from_secs(12),
    check_jitter: Duration::ZERO,
    hourly_kept: Duration::from_secs(2),
    daily_kept: Duration::from_secs(3),
    weekly_kept: Duration::from_secs(10),
    monthly_kept: Duration::from_secs(26),
    abandon_after: Duration::from_secs(4),
};

fn at(unit: u8) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(u64::from(unit))
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Upload {
    tier: Tier,
    snapped: u8,
    version: u8,
    base: Option<usize>,
    objects: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct Catalog {
    next: usize,
    listed: Vec<usize>,
    pending: Vec<usize>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Uploader {
    Idle,
    Reserved(usize),
    Put(usize),
    Publishing(usize, Catalog),
    CrashedWithReservation(usize),
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Phase {
    Idle,
    Read(Catalog),
    Deleting { read: Catalog, swept: bool },
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Pruner {
    clock_ahead: u8,
    phase: Phase,
    deletes: Vec<usize>,
    runs: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Event {
    Diff,
    QuietSkip,
    HeldByHourly,
    Monthly,
    Refused,
    PublishAbandoned,
    PublishBaseGone,
    Pruned,
    KeptForDependent,
    Abandoned,
    Swept,
    Retired,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    now: u8,
    version: u8,
    catalog: Catalog,
    uploads: Vec<Upload>,
    uploader: Uploader,
    stalls: u8,
    pruners: Vec<Pruner>,
    crashes: u8,
    skipped_at: Option<u8>,
    ever_listed: bool,
    repeated: bool,
    held: Vec<usize>,
    lost_base: bool,
    event: Option<Event>,
}

impl State {
    fn listed(&self, catalog: &Catalog) -> Vec<Listed<usize>> {
        catalog
            .listed
            .iter()
            .filter_map(|&backup| {
                self.uploads.get(backup).map(|upload| Listed {
                    backup,
                    tier: upload.tier,
                    snapped: at(upload.snapped),
                    base: upload.base,
                })
            })
            .collect()
    }

    fn pending(&self, catalog: &Catalog) -> Vec<Pending<usize>> {
        catalog
            .pending
            .iter()
            .filter_map(|&upload| {
                self.uploads.get(upload).map(|held| Pending {
                    upload,
                    started: at(held.snapped),
                })
            })
            .collect()
    }

    fn newest(&self, catalog: &Catalog) -> Newest {
        let mut newest = Newest::default();
        for listed in self.listed(catalog) {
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

    fn chain(&self, backup: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut next = Some(backup);
        while let Some(index) = next {
            chain.push(index);
            next = self.uploads.get(index).and_then(|upload| upload.base);
        }
        chain
    }

    fn delete_objects(&mut self, uploads: &[usize]) {
        for &upload in uploads {
            if let Some(upload) = self.uploads.get_mut(upload) {
                upload.objects = false;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    PublishIgnoresPending,
    SweepByListing,
    BlindCatalogWrite,
    DeletesBeforeCatalog,
    IgnoreDependents,
    SkipQuietWeekly,
    SkipAgainstBaseOnly,
    HoldNewestOnly,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Scenario {
    Busy,
    Move,
    Late,
    Quiet,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Tick,
    Write,
    Reserve,
    Put,
    ReadToPublish,
    Publish,
    CrashUploader,
    CrashKeepingReservation,
    Retire,
    Read(usize),
    Commit(usize),
    Sweep(usize),
    Step(usize),
    CrashPruner(usize),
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

const MOVE: BackupChain = BackupChain {
    scenario: Scenario::Move,
    variant: Variant::Shipped,
    until: 7,
};

const LATE: BackupChain = BackupChain {
    scenario: Scenario::Late,
    variant: Variant::Shipped,
    until: 5,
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
        matches!(self.scenario, Scenario::Busy | Scenario::Move)
    }

    const fn writes(self) -> u8 {
        match self.scenario {
            Scenario::Busy => 2,
            Scenario::Move => 1,
            Scenario::Late | Scenario::Quiet => 0,
        }
    }

    const fn stalls(self) -> u8 {
        match self.scenario {
            Scenario::Busy | Scenario::Move | Scenario::Quiet => 2,
            Scenario::Late => 4,
        }
    }

    const fn stalls_each_upload(self) -> bool {
        matches!(self.scenario, Scenario::Late | Scenario::Quiet)
    }

    fn lands(self, state: &State, read: &Catalog) -> bool {
        self.has(Mutation::BlindCatalogWrite) || state.catalog == *read
    }

    fn write(self, state: &mut State, catalog: Catalog) {
        state.catalog = catalog;
    }

    fn reserve(self, state: &mut State, read: &Catalog) -> Uploader {
        let Some(tier) = due(&SCHEDULE, &state.newest(read), at(state.now)) else {
            return Uploader::Idle;
        };
        let listed = state.listed(read);
        let since = |base: &usize| {
            if state
                .uploads
                .get(*base)
                .is_some_and(|base| state.version > base.version)
            {
                Since::Written
            } else {
                Since::Quiet
            }
        };
        let decided = if self.has(Mutation::SkipAgainstBaseOnly) {
            plan_ignoring_newer(tier, &listed, since)
        } else {
            plan(tier, &listed, since)
        };
        let since_held = |base: &usize| {
            if state.held.contains(base) {
                since(base)
            } else {
                Since::Elsewhere
            }
        };
        let lost_base = plan(tier, &listed, since_held) != plan(tier, &listed, since);
        let holding = |listed: &Listed<usize>| {
            state
                .uploads
                .get(listed.backup)
                .is_some_and(|upload| upload.version == state.version)
        };
        let skipped = if self.has(Mutation::SkipQuietWeekly) && decided == Plan::Full && tier.full()
        {
            listed
                .iter()
                .find(|listed| listed.tier.full() && holding(listed))
                .map(|listed| Plan::Skip {
                    holds: listed.backup,
                })
        } else {
            None
        };
        if tier == Tier::Hourly
            && !matches!(decided, Plan::Skip { .. })
            && listed.iter().any(holding)
        {
            state.repeated = true;
        }
        state.lost_base |= lost_base;
        let base = match skipped.unwrap_or(decided) {
            Plan::Skip { holds } => {
                state.event = Some(
                    if state
                        .uploads
                        .get(holds)
                        .is_some_and(|upload| upload.tier == Tier::Hourly)
                    {
                        Event::HeldByHourly
                    } else {
                        Event::QuietSkip
                    },
                );
                state.skipped_at = Some(state.now);
                return Uploader::Idle;
            }
            Plan::Diff { base } => {
                state.event = Some(Event::Diff);
                Some(base)
            }
            Plan::Full => {
                if tier == Tier::Monthly {
                    state.event = Some(Event::Monthly);
                }
                None
            }
        };
        if !self.lands(state, read) {
            state.event = Some(Event::Refused);
            return Uploader::Idle;
        }
        let upload = read.next;
        let mut catalog = read.clone();
        catalog.next += 1;
        catalog.pending.push(upload);
        self.write(state, catalog);
        state.uploads.truncate(upload);
        state.uploads.push(Upload {
            tier,
            snapped: state.now,
            version: state.version,
            base,
            objects: false,
        });
        state.held.retain(|held| *held < upload);
        state.held.push(upload);
        if self.stalls_each_upload() {
            state.stalls = self.stalls();
        }
        Uploader::Reserved(upload)
    }

    fn refresh_holds(self, state: &mut State) {
        let listed = state.listed(&state.catalog);
        let keep = if self.has(Mutation::HoldNewestOnly) {
            let newest = listed.iter().max_by_key(|listed| listed.snapped);
            newest.map(|listed| listed.backup).into_iter().collect()
        } else {
            uploads_to_hold(&listed, &state.pending(&state.catalog))
        };
        state.held.retain(|held| keep.contains(held));
    }

    fn publish(self, state: &mut State, upload: usize, read: &Catalog) -> Uploader {
        if !self.lands(state, read) {
            state.event = Some(Event::Refused);
            return Uploader::Put(upload);
        }
        let base = state.uploads.get(upload).and_then(|upload| upload.base);
        let pending = if self.has(Mutation::PublishIgnoresPending) {
            vec![Pending {
                upload,
                started: at(state.now),
            }]
        } else {
            state.pending(read)
        };
        if !publishes(&state.listed(read), &pending, upload, base) {
            state.event = Some(if read.pending.contains(&upload) {
                Event::PublishBaseGone
            } else {
                Event::PublishAbandoned
            });
            return Uploader::Idle;
        }
        let mut catalog = read.clone();
        catalog.pending.retain(|held| *held != upload);
        catalog.listed.push(upload);
        self.write(state, catalog);
        state.ever_listed = true;
        Uploader::Idle
    }

    fn retire(state: &mut State, upload: usize) {
        if state.catalog.listed.contains(&upload) || !state.catalog.pending.contains(&upload) {
            return;
        }
        state.catalog.pending.retain(|held| *held != upload);
        state.event = Some(Event::Retired);
    }

    fn commit(self, state: &mut State, index: usize, read: &Catalog) -> Option<Phase> {
        let clock = state.now + state.pruners.get(index)?.clock_ahead;
        let listed = state.listed(read);
        let pending = state.pending(read);
        let pruned: Pruned<usize> = if self.has(Mutation::IgnoreDependents) {
            prune_ignoring_dependents(&SCHEDULE, &listed, &pending, at(clock))
        } else {
            prune(&SCHEDULE, &listed, &pending, at(clock))
        };
        if pruned.is_empty() {
            return Some(Phase::Deleting {
                read: read.clone(),
                swept: false,
            });
        }
        let gone: Vec<usize> = pruned
            .removed
            .iter()
            .chain(&pruned.abandoned)
            .copied()
            .collect();
        if self.has(Mutation::DeletesBeforeCatalog) {
            state.delete_objects(&gone);
        }
        if !self.lands(state, read) {
            state.event = Some(Event::Refused);
            return Some(Phase::Idle);
        }
        let over = listed
            .iter()
            .filter(|backup| backup.snapped + SCHEDULE.kept(backup.tier) <= at(clock))
            .count();
        state.event = Some(if over > pruned.removed.len() {
            Event::KeptForDependent
        } else if pruned.removed.is_empty() {
            Event::Abandoned
        } else {
            Event::Pruned
        });
        let mut catalog = read.clone();
        catalog.listed.retain(|backup| !gone.contains(backup));
        catalog.pending.retain(|upload| !gone.contains(upload));
        self.write(state, catalog.clone());
        state.pruners.get_mut(index)?.deletes = gone;
        Some(Phase::Deleting {
            read: catalog,
            swept: false,
        })
    }

    fn sweep(self, state: &State, read: &Catalog) -> Vec<usize> {
        let listed = state.listed(read);
        let pending = state.pending(read);
        state
            .uploads
            .iter()
            .enumerate()
            .filter(|(_, upload)| upload.objects)
            .map(|(upload, _)| upload)
            .filter(|&upload| {
                if self.has(Mutation::SweepByListing) {
                    swept_by_listing(upload, &listed, &pending)
                } else {
                    swept(upload, read.next, &listed, &pending)
                }
            })
            .collect()
    }
}

impl Model for BackupChain {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let pruner = |clock_ahead, runs| Pruner {
            clock_ahead,
            phase: Phase::Idle,
            deletes: Vec::new(),
            runs,
        };
        vec![State {
            now: 0,
            version: 0,
            catalog: Catalog::default(),
            uploads: Vec::new(),
            uploader: Uploader::Idle,
            stalls: self.stalls(),
            pruners: match self.scenario {
                Scenario::Busy => vec![pruner(1, 2)],
                Scenario::Move => vec![pruner(0, 1), pruner(1, 1)],
                Scenario::Late => vec![pruner(1, 1)],
                Scenario::Quiet => vec![pruner(1, 3)],
            },
            crashes: u8::from(self.busy()),
            skipped_at: None,
            ever_listed: false,
            repeated: false,
            held: Vec::new(),
            lost_base: false,
            event: None,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let idle = state.uploader == Uploader::Idle;
        let due_now = state.skipped_at != Some(state.now)
            && due(&SCHEDULE, &state.newest(&state.catalog), at(state.now)).is_some();
        let waits = if idle { !due_now } else { state.stalls > 0 };
        if state.now < self.until && waits {
            actions.push(Action::Tick);
        }
        if state.version < self.writes() {
            actions.push(Action::Write);
        }
        match state.uploader {
            Uploader::Idle => {
                if due_now {
                    actions.push(Action::Reserve);
                }
            }
            Uploader::Reserved(_) => actions.push(Action::Put),
            Uploader::Put(_) => actions.push(Action::ReadToPublish),
            Uploader::Publishing(..) => actions.push(Action::Publish),
            Uploader::CrashedWithReservation(_) => actions.push(Action::Retire),
        }
        if !idle
            && !matches!(state.uploader, Uploader::CrashedWithReservation(_))
            && state.crashes > 0
        {
            actions.push(Action::CrashUploader);
            actions.push(Action::CrashKeepingReservation);
        }
        for (index, pruner) in state.pruners.iter().enumerate() {
            match &pruner.phase {
                Phase::Idle => {
                    if pruner.runs > 0 {
                        actions.push(Action::Read(index));
                    }
                }
                Phase::Read(_) => actions.push(Action::Commit(index)),
                Phase::Deleting { swept, .. } => {
                    if pruner.deletes.is_empty() {
                        if !swept {
                            actions.push(Action::Sweep(index));
                        }
                    } else {
                        actions.push(Action::Step(index));
                    }
                }
            }
            if pruner.phase != Phase::Idle && state.crashes > 0 {
                actions.push(Action::CrashPruner(index));
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.event = None;
        match action {
            Action::Tick => {
                if state.uploader != Uploader::Idle {
                    state.stalls -= 1;
                }
                state.now += 1;
            }
            Action::Write => state.version += 1,
            Action::Reserve => {
                let read = state.catalog.clone();
                state.uploader = self.reserve(&mut state, &read);
            }
            Action::Put => {
                let Uploader::Reserved(upload) = state.uploader else {
                    return None;
                };
                state.uploads.get_mut(upload)?.objects = true;
                state.uploader = Uploader::Put(upload);
            }
            Action::ReadToPublish => {
                let Uploader::Put(upload) = state.uploader else {
                    return None;
                };
                state.uploader = Uploader::Publishing(upload, state.catalog.clone());
            }
            Action::Publish => {
                let Uploader::Publishing(upload, read) = state.uploader.clone() else {
                    return None;
                };
                state.uploader = self.publish(&mut state, upload, &read);
            }
            Action::CrashUploader => {
                state.uploader = Uploader::Idle;
                state.crashes -= 1;
            }
            Action::CrashKeepingReservation => {
                state.uploader = match state.uploader {
                    Uploader::Reserved(upload)
                    | Uploader::Put(upload)
                    | Uploader::Publishing(upload, _) => Uploader::CrashedWithReservation(upload),
                    Uploader::Idle | Uploader::CrashedWithReservation(_) => return None,
                };
                state.crashes -= 1;
            }
            Action::Retire => {
                let Uploader::CrashedWithReservation(upload) = state.uploader else {
                    return None;
                };
                Self::retire(&mut state, upload);
                state.uploader = Uploader::Idle;
            }
            Action::Read(index) => {
                let read = state.catalog.clone();
                let pruner = state.pruners.get_mut(index)?;
                pruner.runs -= 1;
                pruner.phase = Phase::Read(read);
            }
            Action::Commit(index) => {
                let Phase::Read(read) = state.pruners.get(index)?.phase.clone() else {
                    return None;
                };
                let phase = self.commit(&mut state, index, &read)?;
                state.pruners.get_mut(index)?.phase = phase;
            }
            Action::Sweep(index) => {
                let Phase::Deleting { read, .. } = state.pruners.get(index)?.phase.clone() else {
                    return None;
                };
                let deletes = self.sweep(&state, &read);
                if !deletes.is_empty() {
                    state.event = Some(Event::Swept);
                }
                let pruner = state.pruners.get_mut(index)?;
                pruner.phase = if deletes.is_empty() {
                    Phase::Idle
                } else {
                    Phase::Deleting { read, swept: true }
                };
                pruner.deletes = deletes;
            }
            Action::Step(index) => {
                let pruner = state.pruners.get_mut(index)?;
                let upload = pruner.deletes.remove(0);
                if pruner.deletes.is_empty()
                    && matches!(pruner.phase, Phase::Deleting { swept: true, .. })
                {
                    pruner.phase = Phase::Idle;
                }
                state.delete_objects(&[upload]);
            }
            Action::CrashPruner(index) => {
                let pruner = state.pruners.get_mut(index)?;
                pruner.phase = Phase::Idle;
                pruner.deletes.clear();
                state.crashes -= 1;
            }
        }
        if matches!(
            state.uploader,
            Uploader::Idle | Uploader::CrashedWithReservation(_)
        ) {
            self.refresh_holds(&mut state);
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(LISTED_WHOLE, |_, state: &State| listed_whole(state)),
            Property::always(NO_REPEAT, |_, state: &State| !state.repeated),
            Property::always(BASE_HELD, |_, state: &State| !state.lost_base),
        ];
        if self.scenario == Scenario::Quiet {
            properties.push(Property::always(RESTORABLE, |_, state: &State| {
                !state.ever_listed || !state.catalog.listed.is_empty()
            }));
        }
        properties.extend(crate::harness::sometimes(COVERAGE, self));
        properties
    }
}

fn listed_whole(state: &State) -> bool {
    state.catalog.listed.iter().all(|&backup| {
        state.chain(backup).into_iter().all(|link| {
            state.catalog.listed.contains(&link)
                && state.uploads.get(link).is_some_and(|upload| upload.objects)
        })
    })
}

const LISTED_WHOLE: &str =
    "every backup the catalog lists has its objects in the bucket, its chain's included";
const NO_REPEAT: &str = "an hourly never uploads again what a listed backup already holds";
const BASE_HELD: &str =
    "the snapshots still held plan each upload as every listed backup's snapshot would";
const RESTORABLE: &str = "a Volume nobody writes always has a restorable chain: each replacement full publishes before the last one expires";

fn busy(model: &BackupChain) -> bool {
    model.variant.is_shipped() && model.scenario == Scenario::Busy
}

fn late(model: &BackupChain) -> bool {
    model.variant.is_shipped() && model.scenario == Scenario::Late
}

fn moving(model: &BackupChain) -> bool {
    model.variant.is_shipped() && model.scenario == Scenario::Move
}

fn quiet(model: &BackupChain) -> bool {
    model.variant.is_shipped() && model.scenario == Scenario::Quiet
}

const COVERAGE: &[Coverage<BackupChain>] = &[
    Coverage {
        name: "an hourly or daily goes up as a diff against its base",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Diff),
    },
    Coverage {
        name: "a catalog write refused because another landed first",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Refused),
    },
    Coverage {
        name: "an upload's publish refused after a prune abandoned it and deleted its objects",
        on: late,
        omit: None,
        reached: |_, state| {
            state.event == Some(Event::PublishAbandoned)
                && state.uploads.iter().all(|upload| !upload.objects)
        },
    },
    Coverage {
        name: "a prune removes a backup past its time",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Pruned),
    },
    Coverage {
        name: "a backup past its time is kept while a kept diff depends on it",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::KeptForDependent),
    },
    Coverage {
        name: "a prune abandons an upload pending too long",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Abandoned),
    },
    Coverage {
        name: "the next pass retires an upload a crash left pending",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Retired),
    },
    Coverage {
        name: "a sweep deletes objects the catalog no longer names",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::Swept),
    },
    Coverage {
        name: "two Servers prune at once and one's catalog write is refused",
        on: moving,
        omit: None,
        reached: |_, state| {
            state.event == Some(Event::Refused)
                && state.pruners.iter().all(|pruner| pruner.runs == 0)
                && state.uploader == Uploader::Idle
        },
    },
    Coverage {
        name: "a diff with nothing written since its base is skipped",
        on: quiet,
        omit: None,
        reached: |_, state| state.event == Some(Event::QuietSkip),
    },
    Coverage {
        name: "an hourly skipped because a listed hourly newer than its base holds the data",
        on: busy,
        omit: None,
        reached: |_, state| state.event == Some(Event::HeldByHourly),
    },
    Coverage {
        name: "a weekly a month after the last monthly goes up as a monthly",
        on: quiet,
        omit: None,
        reached: |_, state| state.event == Some(Event::Monthly),
    },
    Coverage {
        name: "a prune removes a backup a Volume nobody writes outgrew",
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
            "{n:2}. {what} now={} version={} event={:?} catalog={:?} uploader={:?}",
            state.now, state.version, state.event, state.catalog, state.uploader
        );
        for (index, upload) in state.uploads.iter().enumerate() {
            let _ = writeln!(
                story,
                "    #{index} {:?} snapped {} base {:?} objects {}",
                upload.tier, upload.snapped, upload.base, upload.objects
            );
        }
        for (index, pruner) in state.pruners.iter().enumerate() {
            if pruner.phase != Phase::Idle {
                let _ = writeln!(
                    story,
                    "    pruner {index} {:?} deletes {:?}",
                    pruner.phase, pruner.deletes
                );
            }
        }
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check, reaches};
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
    fn nothing_a_listed_backup_depends_on_is_deleted() {
        let checker = check(BUSY);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn two_servers_pruning_one_volume_delete_nothing_listed() {
        let checker = check(MOVE);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn a_publisher_held_past_abandonment_finds_its_reservation_gone() {
        let checker = check(LATE);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
        assert!(reaches(LATE, |state| {
            matches!(&state.uploader, Uploader::Publishing(upload, read)
                if !read.pending.contains(upload)
                    && state.uploads.get(*upload).is_some_and(|upload| !upload.objects))
        }));
    }

    #[test]
    fn a_volume_nobody_writes_keeps_a_restorable_chain() {
        let checker = check(QUIET);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn a_publish_lands_only_while_its_upload_is_pending() {
        breaks(changed(LATE, Mutation::PublishIgnoresPending), LISTED_WHOLE);
    }

    #[test]
    fn a_sweep_spares_uploads_reserved_after_its_read() {
        breaks(changed(BUSY, Mutation::SweepByListing), LISTED_WHOLE);
    }

    #[test]
    fn every_catalog_write_is_conditional() {
        breaks(changed(BUSY, Mutation::BlindCatalogWrite), LISTED_WHOLE);
    }

    #[test]
    fn objects_go_only_after_the_catalog_lets_them_go() {
        breaks(changed(BUSY, Mutation::DeletesBeforeCatalog), LISTED_WHOLE);
    }

    #[test]
    fn a_base_stays_while_a_listed_diff_depends_on_it() {
        breaks(changed(BUSY, Mutation::IgnoreDependents), LISTED_WHOLE);
    }

    #[test]
    fn an_hourly_skips_against_the_newest_listed_backup_not_only_its_base() {
        breaks(changed(BUSY, Mutation::SkipAgainstBaseOnly), NO_REPEAT);
    }

    #[test]
    fn a_hold_stays_on_each_snapshot_a_later_upload_builds_on() {
        breaks(changed(BUSY, Mutation::HoldNewestOnly), BASE_HELD);
    }

    #[test]
    fn a_weekly_full_is_never_skipped() {
        breaks(changed(QUIET, Mutation::SkipQuietWeekly), RESTORABLE);
    }
}
