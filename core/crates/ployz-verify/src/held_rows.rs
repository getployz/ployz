//! The rows a Machine publishes for two Containers, while its scans inspect only the
//! Containers Docker's events named and hold the rest (`watch_docker_events` and
//! `sync_observations` in ployzd-core's docker/observe.rs).
//!
//! A row is kept as whether it still matches Docker and the spec store, so any number of
//! changes fits in a finite model and nothing here is bounded but the Containers.

use stateright::{Model, Property};

use crate::harness::Narrated;

const CONTAINERS: [usize; 2] = [0, 1];

/// One safeguard taken out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// Events that landed during a scan count as read by it.
    DrainAfterScan,
    /// A scan that failed to inspect a Container still holds its rows.
    HoldIncomplete,
    /// A new event stream starts from the rows the lost one held.
    HoldAcrossReconnect,
    /// A spec-store write wakes no scan.
    SilentWrite,
    /// The 30-second scan inspects only what events named.
    RescanNamed,
}

#[derive(Clone, Copy, Debug, Default)]
struct HeldRows {
    fault: Option<Fault>,
}

/// Whether each Container's row matches Docker and the spec store.
type Rows = [bool; 2];

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Read {
    Due { held: Option<bool> },
    Done(bool),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Scan {
    rows: [Read; 2],
    failed: bool,
    full: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    published: Option<Rows>,
    held: Option<Rows>,
    scan: Option<Scan>,
    /// Docker changed and has not sent the event yet.
    unsent: [bool; 2],
    /// Sent, and not read from the stream.
    sent: [bool; 2],
    /// Read, and waiting out the debounce.
    scope: [bool; 2],
    /// The store changed and has not woken the observer yet.
    unwoken: bool,
    woken: bool,
    /// Changed with no event since the last full scan began.
    missed: [bool; 2],
    corrected_missed: bool,
    published_named: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Change(usize),
    ChangeUnannounced(usize),
    Send(usize),
    Write(usize),
    Wake,
    ReadEvent(usize),
    ScanNamed,
    ScanWoken,
    Rescan,
    Inspect(usize),
    FailInspect(usize),
    Publish,
    Reconnect,
}

impl State {
    fn stale(&mut self, id: usize) {
        for rows in [&mut self.published, &mut self.held].into_iter().flatten() {
            rows[id] = false;
        }
        if let Some(scan) = &mut self.scan {
            match &mut scan.rows[id] {
                Read::Due { held: Some(row) } | Read::Done(row) => *row = false,
                Read::Due { held: None } => {}
            }
        }
    }

    /// `sync_observations` up to its first inspect. `None` inspects every Container.
    fn begin(&mut self, named: Option<[bool; 2]>) {
        let full = named.is_none();
        let held = self.held.take().filter(|_| !full);
        let named = named.unwrap_or_default();
        self.scan = Some(Scan {
            rows: CONTAINERS.map(|id| match held {
                Some(held) if !named[id] => Read::Done(held[id]),
                held => Read::Due {
                    held: held.map(|held| held[id]),
                },
            }),
            failed: false,
            full,
        });
    }

    /// Something still to come reads `id` again.
    fn coming(&self, id: usize) -> bool {
        self.scan.is_some()
            || self.unsent[id]
            || self.sent[id]
            || self.scope[id]
            || self.unwoken
            || self.woken
            || self.missed[id]
    }
}

impl Model for HeldRows {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let mut start = State::default();
        start.begin(None);
        vec![start]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for id in CONTAINERS {
            actions.extend([
                Action::Change(id),
                Action::ChangeUnannounced(id),
                Action::Write(id),
            ]);
            if state.unsent[id] {
                actions.push(Action::Send(id));
            }
        }
        if state.unwoken {
            actions.push(Action::Wake);
        }
        actions.push(Action::Reconnect);
        let Some(scan) = state.scan else {
            actions.push(Action::Rescan);
            for id in CONTAINERS {
                if state.sent[id] {
                    actions.push(Action::ReadEvent(id));
                }
            }
            if state.scope != [false; 2] {
                actions.push(Action::ScanNamed);
            }
            if state.woken {
                actions.push(Action::ScanWoken);
            }
            return;
        };
        let due = CONTAINERS.map(|id| matches!(scan.rows[id], Read::Due { .. }));
        for id in CONTAINERS {
            if due[id] {
                actions.extend([Action::Inspect(id), Action::FailInspect(id)]);
            }
        }
        if due == [false; 2] {
            actions.push(Action::Publish);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Change(id) => {
                next.stale(id);
                next.unsent[id] = true;
            }
            Action::ChangeUnannounced(id) => {
                next.stale(id);
                next.missed[id] = true;
            }
            Action::Send(id) => {
                next.unsent[id] = false;
                next.sent[id] = true;
            }
            Action::Write(id) => {
                next.stale(id);
                next.unwoken = self.fault != Some(Fault::SilentWrite);
            }
            Action::Wake => {
                next.unwoken = false;
                next.woken = true;
            }
            Action::ReadEvent(id) => {
                next.sent[id] = false;
                next.scope[id] = true;
            }
            Action::ScanNamed => {
                let scope = std::mem::take(&mut next.scope);
                next.begin(Some(scope));
            }
            Action::ScanWoken => {
                next.woken = false;
                next.missed = [false; 2];
                next.begin(None);
            }
            Action::Rescan => {
                next.missed = [false; 2];
                let named = self.fault == Some(Fault::RescanNamed);
                next.begin(named.then_some(state.scope));
            }
            Action::Inspect(id) => next.scan.as_mut()?.rows[id] = Read::Done(true),
            Action::FailInspect(id) => {
                let scan = next.scan.as_mut()?;
                let Read::Due { held } = scan.rows[id] else {
                    return None;
                };
                scan.rows[id] = Read::Done(held.unwrap_or_default());
                scan.failed = true;
            }
            Action::Publish => {
                let scan = next.scan.take()?;
                let rows = scan.rows.map(|row| row == Read::Done(true));
                let hold = !scan.failed || self.fault == Some(Fault::HoldIncomplete);
                next.held = hold.then_some(rows);
                next.published = (!scan.failed).then_some(rows);
                next.published_named |= !scan.full && !scan.failed;
                next.corrected_missed |=
                    scan.full && state.published.is_some_and(|rows| rows != [true; 2]);
                if self.fault == Some(Fault::DrainAfterScan) {
                    next.sent = [false; 2];
                }
            }
            Action::Reconnect => {
                next.published = None;
                next.sent = [false; 2];
                next.scope = [false; 2];
                next.woken = false;
                next.missed = [false; 2];
                next.scan = None;
                let keep = self.fault == Some(Fault::HoldAcrossReconnect);
                next.begin(keep.then_some([false; 2]));
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(READ_AGAIN, |_, state: &State| {
                state.published.is_none_or(|rows| {
                    CONTAINERS
                        .into_iter()
                        .all(|id| rows[id] || state.coming(id))
                })
            }),
            Property::sometimes("a named scan publishes", |_, state: &State| {
                state.published_named
            }),
            Property::sometimes("a full scan replaces a stale row", |_, state: &State| {
                state.corrected_missed
            }),
        ]
    }
}

const READ_AGAIN: &str =
    "a published row that no longer matches is read again by a scan its change or the clock brings";

impl Narrated for HeldRows {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .map(|(state, action)| {
                format!(
                    "published {:?}, held {:?}, scan {:?}: {action:?}",
                    state.published, state.held, state.scan
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{breaks, check};

    #[test]
    fn every_row_that_stopped_matching_is_read_again() {
        check(HeldRows::default()).assert_properties();
    }

    #[test]
    fn each_safeguard_taken_out_leaves_a_stale_row() {
        for fault in [
            Fault::DrainAfterScan,
            Fault::HoldIncomplete,
            Fault::HoldAcrossReconnect,
            Fault::SilentWrite,
            Fault::RescanNamed,
        ] {
            breaks(HeldRows { fault: Some(fault) }, READ_AGAIN);
        }
    }
}
