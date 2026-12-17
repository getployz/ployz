//! One Cluster setting kept as signed changes (`ployz_decide::settings`, which
//! waypost/setting.rs calls to admit and read them) on Servers A and B, which write, and C,
//! which only reads. Any change ever signed may reach any live Server at any moment, alone
//! or in a batch, any number of times or never, so delivery loses, reorders, delays and
//! repeats. B may leave, and each Server learns it when B's withdrawal arrives, alone or
//! beside changes. A Server keeps only the changes it admitted, so a restart drops what
//! waited, and a later offer is the retry. The batch walk mirrors `accept_settings` in
//! local_machine/directory.rs, and a write `write_setting` in store.rs.

use std::collections::BTreeSet;

use ployz_decide::settings::{self, Admission, Change};
use stateright::{Model, Property};

use crate::harness::Narrated;

const A: usize = 0;
const B: usize = 1;
const C: usize = 2;
const NAMES: [&str; 3] = ["A", "B", "C"];

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Value {
    Set(u8),
    Clear,
}

const VALUES: [Value; 3] = [Value::Set(1), Value::Set(2), Value::Clear];

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Fact {
    author: usize,
    generation: u64,
    after: BTreeSet<usize>,
    value: Value,
}

impl Change for Fact {
    type Id = usize;
    type Value = Value;

    fn after(&self) -> &BTreeSet<usize> {
        &self.after
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn value(&self) -> &Value {
        &self.value
    }

    fn same_subject(&self, _: &Self) -> bool {
        true
    }

    fn clears(&self) -> bool {
        self.value == Value::Clear
    }
}

/// A rule changed to show the properties catch it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Control {
    #[default]
    Shipped,
    /// A change is taken before the changes it replaces arrive.
    NoWait,
    /// A clear delivered again reads again, over what replaced it.
    StaleClear,
    /// Different heads settle on the highest generation, then author, as the name does.
    LatestWins,
    /// A departed author may still supply a widening change.
    DepartedWidens,
    /// A departed author may supply nothing, not even a clear.
    DepartedSilenced,
}

#[derive(Clone, Copy, Debug)]
struct Settings {
    /// How many changes may be signed.
    changes: usize,
    control: Control,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            changes: 3,
            control: Control::Shipped,
        }
    }
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    /// Every change signed so far. Its index is its ID.
    signed: Vec<Fact>,
    held: [BTreeSet<usize>; 3],
    /// B has left and writes and receives nothing more.
    departed: bool,
    /// The Server holds B's withdrawal.
    knows: [bool; 3],
    /// Changes that waited at the Server for a change they replace.
    waited: [BTreeSet<usize>; 3],
    /// A clear `StaleClear` reads again.
    stale: [bool; 3],
    late_widening: bool,
    refused_supplied: bool,
    widening_refused: bool,
    departed_clear: bool,
    delayed_clear: bool,
    retried: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Write(usize, Value),
    Depart,
    /// The changes in the mask, and B's withdrawal with them when set.
    Offer {
        to: usize,
        changes: u8,
        withdrawal: bool,
    },
}

type Read = Result<Option<Value>, settings::Conflict>;

impl State {
    fn live(&self, server: usize) -> bool {
        server != B || !self.departed
    }

    fn heads(&self, server: usize) -> Vec<(&usize, &Fact)> {
        settings::heads(
            self.held[server].iter().map(|id| (id, &self.signed[*id])),
            |_| true,
        )
    }

    /// Every change `id` replaces, directly or through others.
    fn ancestors(&self, id: usize) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        let mut next: Vec<usize> = self.signed[id].after.iter().copied().collect();
        while let Some(prior) = next.pop() {
            if found.insert(prior) {
                next.extend(self.signed[prior].after.iter().copied());
            }
        }
        found
    }

    /// The held changes no held change replaces, by every change ever signed.
    fn frontier(&self, server: usize) -> BTreeSet<usize> {
        let held = &self.held[server];
        let replaced: BTreeSet<usize> = held.iter().flat_map(|id| self.ancestors(*id)).collect();
        held.difference(&replaced).copied().collect()
    }
}

impl Settings {
    fn read(self, state: &State, server: usize) -> Read {
        let heads = state.heads(server);
        match self.control {
            Control::StaleClear if state.stale[server] => Ok(Some(Value::Clear)),
            Control::LatestWins => Ok(heads
                .iter()
                .max_by_key(|(id, f)| (f.generation, f.author, **id))
                .map(|(_, f)| f.value)),
            _ => settings::settled(&heads).map(|value| value.copied()),
        }
    }

    fn admit(self, state: &State, server: usize, fact: &Fact) -> Admission {
        let active =
            fact.author != B || !state.knows[server] || self.control == Control::DepartedWidens;
        let departed = || state.knows[server] && self.control != Control::DepartedSilenced;
        if self.control == Control::NoWait {
            let priors = fact.after.iter().map(|id| Some(&state.signed[*id]));
            return settings::admit(fact, active, departed, priors);
        }
        let priors = fact
            .after
            .iter()
            .map(|id| state.held[server].contains(id).then(|| &state.signed[*id]));
        settings::admit(fact, active, departed, priors)
    }

    fn offer(self, state: &mut State, to: usize, changes: u8, withdrawal: bool) {
        state.knows[to] |= withdrawal;
        let mut pending: Vec<usize> = (0..state.signed.len())
            .filter(|id| changes & (1 << id) != 0)
            .collect();
        loop {
            let mut progressed = false;
            let mut waiting = Vec::new();
            for id in pending {
                if state.held[to].contains(&id) {
                    state.stale[to] |=
                        self.control == Control::StaleClear && state.signed[id].clears();
                    continue;
                }
                let fact = state.signed[id].clone();
                let gone = fact.author == B && state.knows[to];
                match self.admit(state, to, &fact) {
                    Admission::Wait => {
                        state.waited[to].insert(id);
                        waiting.push(id);
                    }
                    Admission::Refuse if gone && !fact.clears() => state.widening_refused = true,
                    Admission::Refuse => state.refused_supplied = true,
                    Admission::Accept => {
                        progressed = true;
                        state.held[to].insert(id);
                        state.stale[to] = false;
                        state.late_widening |= gone && !fact.clears();
                        state.departed_clear |= gone && fact.clears();
                        state.delayed_clear |= fact.clears()
                            && state.signed.iter().any(|later| later.after.contains(&id));
                        state.retried |= state.waited[to].contains(&id);
                    }
                }
            }
            pending = waiting;
            if !progressed || pending.is_empty() {
                return;
            }
        }
    }
}

impl Model for Settings {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.signed.len() < self.changes {
            for server in [A, B] {
                if state.live(server) {
                    actions.extend(VALUES.map(|value| Action::Write(server, value)));
                }
            }
        }
        if !state.departed {
            actions.push(Action::Depart);
        }
        let all = (1u8 << state.signed.len()) - 1;
        for to in [A, B, C] {
            if !state.live(to) {
                continue;
            }
            let withdrawals: &[bool] = if state.departed && !state.knows[to] {
                &[false, true]
            } else {
                &[false]
            };
            for &withdrawal in withdrawals {
                for changes in u8::from(!withdrawal)..=all {
                    actions.push(Action::Offer {
                        to,
                        changes,
                        withdrawal,
                    });
                }
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Write(server, value) => {
                let (generation, after) = settings::next(&state.heads(server), &value)?;
                let fact = Fact {
                    author: server,
                    generation,
                    after,
                    value,
                };
                // write_setting signs only what its own Server admits.
                if self.admit(state, server, &fact) != Admission::Accept {
                    return None;
                }
                let id = next.signed.len();
                next.signed.push(fact);
                next.held[server].insert(id);
                next.stale[server] = false;
            }
            Action::Depart => next.departed = true,
            Action::Offer {
                to,
                changes,
                withdrawal,
            } => self.offer(&mut next, to, changes, withdrawal),
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(
                "a Server holds every change a held change replaces",
                |_, state: &State| {
                    (0..3).all(|server| {
                        state.held[server]
                            .iter()
                            .all(|id| state.signed[*id].after.is_subset(&state.held[server]))
                    })
                },
            ),
            Property::always(
                "a Server reads only changes nothing it holds replaces",
                |model: &Self, state: &State| {
                    (0..3).filter(|s| state.live(*s)).all(|server| {
                        let frontier = state.frontier(server);
                        match model.read(state, server) {
                            Ok(None) => frontier.is_empty(),
                            Ok(Some(value)) => {
                                !frontier.is_empty()
                                    && frontier.iter().all(|id| state.signed[*id].value == value)
                            }
                            Err(settings::Conflict) => true,
                        }
                    })
                },
            ),
            Property::always(
                "different concurrent heads block until a write names them all",
                |model: &Self, state: &State| {
                    (0..3).filter(|s| state.live(*s)).all(|server| {
                        let values: BTreeSet<_> = state
                            .frontier(server)
                            .iter()
                            .map(|id| state.signed[*id].value)
                            .collect();
                        values.len() < 2 || model.read(state, server).is_err()
                    })
                },
            ),
            Property::always(
                "a Server takes no widening change from an author it saw leave",
                |_, state: &State| !state.late_widening,
            ),
            Property::always(
                "a Server refuses no change its author may still supply",
                |_, state: &State| !state.refused_supplied,
            ),
            Property::sometimes("a change waits for one it replaces", |_, state: &State| {
                state.waited.iter().any(|waited| !waited.is_empty())
            }),
            Property::sometimes(
                "a change that waited is taken on a later offer",
                |_, state: &State| state.retried,
            ),
            Property::sometimes(
                "a clear arrives after a change replacing it was signed",
                |_, state: &State| state.delayed_clear,
            ),
            Property::sometimes(
                "a held clear defeats an older offer",
                |model: &Self, state: &State| {
                    (0..3).any(|server| {
                        model.read(state, server) == Ok(Some(Value::Clear))
                            && state.held[server]
                                .iter()
                                .any(|id| state.signed[*id].value != Value::Clear)
                    })
                },
            ),
            Property::sometimes("different heads block", |model: &Self, state: &State| {
                (0..3).any(|server| state.live(server) && model.read(state, server).is_err())
            }),
            Property::sometimes(
                "a write naming different heads settles them",
                |model: &Self, state: &State| {
                    (0..3).any(|server| {
                        state.live(server)
                            && model.read(state, server).is_ok()
                            && state.held[server].iter().any(|id| {
                                let after = &state.signed[*id].after;
                                after.len() > 1 && {
                                    let values: BTreeSet<_> =
                                        after.iter().map(|p| state.signed[*p].value).collect();
                                    values.len() > 1
                                }
                            })
                    })
                },
            ),
            Property::sometimes(
                "a departed author's held setting still reads",
                |model: &Self, state: &State| {
                    (0..3).any(|server| {
                        state.knows[server]
                            && matches!(model.read(state, server), Ok(Some(Value::Set(_))))
                            && state.heads(server).iter().all(|(_, f)| f.author == B)
                    })
                },
            ),
            Property::sometimes(
                "a departed author's unseen clear is taken on its withdrawal",
                |_, state: &State| state.departed_clear,
            ),
            Property::sometimes(
                "a departed author's unseen widening is refused",
                |_, state: &State| state.widening_refused,
            ),
        ]
    }
}

impl Narrated for Settings {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.windows(2)
            .filter_map(|step| {
                let [(_, Some(action)), (after, _)] = step else {
                    return None;
                };
                let reads: Vec<String> = (0..3)
                    .filter(|s| after.live(*s))
                    .map(|s| format!("{} {:?}", NAMES[s], self.read(after, s)))
                    .collect();
                let what = match *action {
                    Action::Write(server, value) => {
                        let fact = after.signed.last().expect("a write signs a change");
                        format!(
                            "{} writes #{} {value:?} gen {} after {:?}",
                            NAMES[server],
                            after.signed.len() - 1,
                            fact.generation,
                            fact.after
                        )
                    }
                    Action::Depart => "B leaves".to_owned(),
                    Action::Offer {
                        to,
                        changes,
                        withdrawal,
                    } => {
                        let ids: Vec<usize> =
                            (0..8).filter(|id| changes & (1 << id) != 0).collect();
                        let with = if withdrawal {
                            " with B's withdrawal"
                        } else {
                            ""
                        };
                        format!(
                            "{} is offered {ids:?}{with}, holds {:?}",
                            NAMES[to], after.held[to]
                        )
                    }
                };
                Some(format!("{what}; reads {}", reads.join(", ")))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{breaks, breaks_where, check, last};

    #[test]
    fn retained_changes_hold_across_loss_reordering_and_departure() {
        let checker = check(Settings::default());
        println!(
            "settings: {} states, depth {}",
            checker.unique_state_count(),
            checker.max_depth()
        );
        checker.assert_properties();
    }

    fn control(control: Control) -> Settings {
        Settings {
            control,
            ..Settings::default()
        }
    }

    #[test]
    fn a_change_taken_before_what_it_replaces_leaves_a_gap() {
        breaks(
            control(Control::NoWait),
            "a Server holds every change a held change replaces",
        );
    }

    #[test]
    fn a_repeated_old_clear_erases_its_successor_when_reads_follow_delivery() {
        breaks_where(
            control(Control::StaleClear),
            "a Server reads only changes nothing it holds replaces",
            |path| {
                let state = last(path);
                (0..3).any(|server| {
                    let held = &state.held[server];
                    state.stale[server]
                        && held.iter().any(|id| {
                            state.signed[*id].clears()
                                && held
                                    .iter()
                                    .any(|later| state.signed[*later].after.contains(id))
                        })
                })
            },
        );
    }

    #[test]
    fn latest_wins_lets_concurrent_heads_through() {
        breaks(
            control(Control::LatestWins),
            "different concurrent heads block until a write names them all",
        );
    }

    #[test]
    fn a_departed_author_that_may_widen_is_caught() {
        breaks(
            control(Control::DepartedWidens),
            "a Server takes no widening change from an author it saw leave",
        );
    }

    #[test]
    fn a_departed_author_silenced_keeps_its_old_offer() {
        breaks(
            control(Control::DepartedSilenced),
            "a Server refuses no change its author may still supply",
        );
    }
}
