//! The final joint check in `Serving::run`: after a pass applied, it reads the DNS
//! helper and the proxy together, and answers the pass's routes only when
//! `decided::confirmed` holds over `decided::proxy_proof`.
//!
//! The property: an answer is true when it is given. A full answer for a projection means
//! the inputs still derive it, the DNS helper serves its table, and the config Caddy runs
//! routes it; what its Caddyfile holds then is the `caddy_load` model's, whose evidence
//! widens for it. A DNS-only answer means the inputs turned
//! the role off, the helper serves the table, and neither a running Caddy nor the Caddyfile
//! routes HTTP.
//! The harm when it breaks: an owner stops a copy the proxy still dials, or a Deploy reads
//! reachable through a proxy or a DNS helper that serves something else (DESIGN.md bet 8).
//!
//! Bounds: one Machine, two projections, inputs that move P0, P1, the role off, the role
//! back on, one daemon restart, one DNS helper outage, one Caddy restart, two Caddy starts,
//! one Caddy removal, one earlier DNS reply arriving late, and one Caddyfile the pass did
//! not leave, such as an earlier write landing late or one an older daemon wrote. The hot config path (`CaddyLoad`) is the `caddy_load` model's: here a pass
//! that loaded through the admin leaves Caddy on its marker, and a failed Caddyfile write
//! fails the pass. Out of scope: a restart or a late write between a read and the answer it
//! justifies, which no read can see, and a DNS publication that fails.

use std::fmt::Write as _;

use ployz_decide::caddy_load::{self as decided, ProxyProof, ProxySeen};
use stateright::{Model, Property};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Projection {
    P0,
    P1,
}

/// A Caddy config: the role's routes, or the disabled config a pass with the role off
/// renders.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Config {
    Disabled,
    Routes(Projection),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Inputs {
    role: bool,
    projection: Projection,
}

impl Inputs {
    const fn config(self) -> Config {
        if self.role {
            Config::Routes(self.projection)
        } else {
            Config::Disabled
        }
    }
}

/// The inputs the record, view and scans derive, in order: a second projection, a
/// retirement and a reclaim.
const INPUTS: [Inputs; 4] = [
    Inputs {
        role: true,
        projection: Projection::P0,
    },
    Inputs {
        role: true,
        projection: Projection::P1,
    },
    Inputs {
        role: false,
        projection: Projection::P1,
    },
    Inputs {
        role: true,
        projection: Projection::P1,
    },
];

fn inputs(at: u8) -> Inputs {
    *INPUTS
        .get(usize::from(at))
        .expect("an index the script holds")
}

/// A DNS publication: its generation and table.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Publication {
    generation: u8,
    table: Projection,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Caddy {
    config: Config,
    /// Its admin answers with the marker of the daemon's last confirmed load.
    marked: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Answer {
    Nothing,
    Full(Projection),
    DnsOnly(Projection),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Check {
    /// The input index when the check began.
    began: u8,
    /// The helper answers the daemon's publication, and whether this check asked.
    dns: Option<(bool, bool)>,
    proxy: Option<(ProxySeen, bool)>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct State {
    inputs: u8,
    caddy: Option<Caddy>,
    caddyfile: Config,
    /// An earlier Caddyfile write still in flight.
    late_write: Option<Config>,
    helper: Option<Publication>,
    kept: Option<Publication>,
    published: Option<Publication>,
    floor: u8,
    /// `DnsService`'s `previous`: the kept publication's sources, read back by a restarted
    /// daemon while it is the highest generation, until a publication replaces them.
    kept_sources_read_back: bool,
    /// The input index the last applied pass derived from.
    loaded: Option<u8>,
    dirty: bool,
    check: Option<Check>,
    /// An earlier check's DNS reply still in flight.
    late_reply: Option<bool>,
    answer: Answer,
    budget: Budget,
    /// Ghosts: an answer was false when given, and the history the witnesses name.
    wrong: bool,
    restarted: bool,
    helper_restarted: bool,
    stale_read: bool,
    retired: Option<Config>,
    reclaimed: bool,
    stale_refused: bool,
    waited: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Budget {
    daemon_restarts: u8,
    helper_downs: u8,
    caddy_restarts: u8,
    caddy_starts: u8,
    caddy_removals: u8,
    late_writes: u8,
    late_replies: u8,
}

impl State {
    /// `DnsService::floor`.
    fn read_floor(&self) -> (u8, bool) {
        let floor = [self.helper, self.kept]
            .into_iter()
            .flatten()
            .map(|publication| publication.generation)
            .max()
            .unwrap_or(0);
        (
            floor,
            self.kept.is_some_and(|kept| kept.generation == floor),
        )
    }

    fn current(&self) -> Inputs {
        inputs(self.inputs)
    }

    /// The answer is what the world serves right now.
    fn true_answer(&self, answer: Answer) -> bool {
        let inputs = self.current();
        let serves_table = |table| {
            self.published
                .is_some_and(|published| published.table == table && self.helper == Some(published))
        };
        match answer {
            Answer::Nothing => true,
            Answer::Full(projection) => {
                let config = Config::Routes(projection);
                inputs.config() == config
                    && serves_table(projection)
                    && self.caddy.is_some_and(|caddy| caddy.config == config)
            }
            Answer::DnsOnly(projection) => {
                !inputs.role
                    && inputs.projection == projection
                    && serves_table(projection)
                    && self
                        .caddy
                        .is_none_or(|caddy| caddy.config == Config::Disabled)
                    && self.caddyfile == Config::Disabled
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    ChangeInputs,
    RestartDaemon,
    HelperDown,
    /// The helper reads the kept publication, starting if it was down.
    HelperReload,
    RestartCaddy,
    StartCaddy,
    RemoveCaddy,
    LateWriteLands,
    /// The pass publishes DNS and loads Caddy; a failed Caddyfile write fails it. A Caddy
    /// may start from the old Caddyfile while a pass that saw none writes the new one.
    Apply {
        written: bool,
        caddy_started: bool,
    },
    /// `DnsService::publish` answers `Publish::WaitingForOwner`: an owner the kept sources
    /// name is still pending, so the pass publishes nothing, loads nothing and answers
    /// nothing (`Serving::apply` returns `Ok(None)`).
    WaitForOwner,
    BeginCheck,
    ReadDns {
        late: bool,
    },
    ReadProxy {
        docker: bool,
    },
    Answer,
}

/// One broken control, each taking out one fact the decision needs.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Broken {
    OmitsLoadedDns,
    TrustsTheRole,
    IgnoresChangedInputs,
    TakesALateReply,
    IgnoresTheCaddyfile,
    UnknownReadsAbsent,
}

#[derive(Clone, Copy, Debug, Default)]
struct ServingBound {
    broken: Option<Broken>,
}

impl ServingBound {
    fn breaks(self, broken: Broken) -> bool {
        self.broken == Some(broken)
    }

    fn apply(state: &mut State, written: bool, caddy_started: bool) {
        let at = state.inputs;
        let inputs = inputs(at);
        let before = state.caddyfile;
        if state
            .published
            .is_none_or(|published| published.table != inputs.projection)
        {
            state.floor += 1;
            let publication = Publication {
                generation: state.floor,
                table: inputs.projection,
            };
            state.kept = Some(publication);
            state.published = Some(publication);
            state.kept_sources_read_back = false;
        }
        let config = inputs.config();
        if let Some(caddy) = &mut state.caddy {
            *caddy = Caddy {
                config,
                marked: true,
            };
        }
        if written {
            if state.budget.late_writes > 0 && state.caddyfile != config {
                state.late_write = Some(state.caddyfile);
            }
            state.caddyfile = config;
        }
        let served = written && (state.caddy.is_some() || !inputs.role);
        state.loaded = served.then_some(at);
        state.dirty = !written;
        if caddy_started {
            state.budget.caddy_starts -= 1;
            state.caddy = Some(Caddy {
                config: before,
                marked: false,
            });
        }
    }

    fn answer(self, state: &mut State) {
        let Some(Check {
            began,
            dns: Some((dns_loaded, asked)),
            proxy: Some((seen, caddyfile_disabled)),
        }) = state.check.take()
        else {
            return;
        };
        let Some(at) = state.loaded else { return };
        let inputs = inputs(at);
        let (seen, caddyfile_disabled) = if self.breaks(Broken::TrustsTheRole) && !inputs.role {
            (ProxySeen::Absent, true)
        } else {
            (seen, caddyfile_disabled)
        };
        let caddyfile_disabled = caddyfile_disabled || self.breaks(Broken::IgnoresTheCaddyfile);
        let seen = if seen == ProxySeen::Unknown && self.breaks(Broken::UnknownReadsAbsent) {
            ProxySeen::Absent
        } else {
            seen
        };
        let proof = decided::proxy_proof(inputs.role, seen, caddyfile_disabled);
        let unchanged = began == state.inputs || self.breaks(Broken::IgnoresChangedInputs);
        let asked = asked || self.breaks(Broken::TakesALateReply);
        let dns_loaded = dns_loaded || self.breaks(Broken::OmitsLoadedDns);
        let confirmed = decided::confirmed(proof, dns_loaded, unchanged && asked);
        state.answer = match proof {
            _ if !confirmed => Answer::Nothing,
            ProxyProof::Serving => Answer::Full(inputs.projection),
            ProxyProof::Retired => Answer::DnsOnly(inputs.projection),
            ProxyProof::Unknown => Answer::Nothing,
        };
        state.wrong |= !state.true_answer(state.answer);
        state.stale_refused |= began != state.inputs && state.answer == Answer::Nothing;
        if state.budget.late_replies > 0 {
            state.late_reply = Some(dns_loaded);
        }
        match state.answer {
            Answer::DnsOnly(_) => state.retired = state.caddy.map(|caddy| caddy.config),
            Answer::Full(Projection::P1) if state.retired.is_some() && state.inputs == 3 => {
                state.reclaimed = true;
            }
            Answer::Full(_) | Answer::Nothing => {}
        }
        state.dirty |= began != state.inputs || !confirmed;
    }

    fn step(self, state: &mut State, action: Action) {
        let budget = &mut state.budget;
        match action {
            Action::ChangeInputs => {
                state.inputs += 1;
                state.dirty = true;
            }
            Action::RestartDaemon => {
                budget.daemon_restarts -= 1;
                state.restarted = true;
                state.published = None;
                state.loaded = None;
                state.check = None;
                state.late_reply = None;
                state.answer = Answer::Nothing;
                state.dirty = true;
                if let Some(caddy) = &mut state.caddy {
                    caddy.marked = false;
                }
                // `converge` reads the floor back from the helper and the kept file, and
                // the kept sources while the kept file holds the floor.
                (state.floor, state.kept_sources_read_back) = state.read_floor();
            }
            Action::HelperDown => {
                budget.helper_downs -= 1;
                state.helper = None;
                state.helper_restarted = true;
            }
            Action::HelperReload => state.helper = state.kept,
            Action::RestartCaddy => {
                budget.caddy_restarts -= 1;
                state.caddy = Some(Caddy {
                    config: state.caddyfile,
                    marked: false,
                });
            }
            Action::StartCaddy => {
                budget.caddy_starts -= 1;
                state.caddy = Some(Caddy {
                    config: state.caddyfile,
                    marked: false,
                });
                state.dirty = true;
            }
            Action::RemoveCaddy => {
                budget.caddy_removals -= 1;
                state.caddy = None;
                state.dirty = true;
            }
            Action::LateWriteLands => {
                budget.late_writes -= 1;
                if let Some(config) = state.late_write.take() {
                    state.caddyfile = config;
                }
            }
            Action::Apply {
                written,
                caddy_started,
            } => Self::apply(state, written, caddy_started),
            Action::WaitForOwner => {
                state.loaded = None;
                state.dirty = false;
                state.answer = Answer::Nothing;
                state.waited = true;
            }
            Action::BeginCheck => {
                state.check = Some(Check {
                    began: state.inputs,
                    dns: None,
                    proxy: None,
                });
            }
            Action::ReadDns { late } => {
                let read = if late {
                    budget.late_replies -= 1;
                    (state.late_reply.take().unwrap_or(false), false)
                } else {
                    let loaded = state.published.is_some() && state.helper == state.published;
                    state.stale_read |= state.helper.is_some() && !loaded;
                    (loaded, true)
                };
                if let Some(check) = &mut state.check {
                    check.dns = Some(read);
                }
            }
            Action::ReadProxy { docker } => {
                let seen = match state.caddy {
                    _ if !docker => ProxySeen::Unknown,
                    None => ProxySeen::Absent,
                    Some(Caddy { marked: true, .. }) => ProxySeen::Loaded,
                    Some(_) => ProxySeen::Unknown,
                };
                let disabled = state.caddyfile == Config::Disabled;
                if let Some(check) = &mut state.check {
                    check.proxy = Some((seen, disabled));
                }
            }
            Action::Answer => self.answer(state),
        }
    }
}

impl Model for ServingBound {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            inputs: 0,
            caddy: None,
            caddyfile: Config::Disabled,
            late_write: None,
            helper: None,
            kept: None,
            published: None,
            floor: 0,
            kept_sources_read_back: false,
            loaded: None,
            dirty: true,
            check: None,
            late_reply: None,
            answer: Answer::Nothing,
            budget: Budget {
                daemon_restarts: 1,
                helper_downs: 1,
                caddy_restarts: 1,
                caddy_starts: 2,
                caddy_removals: 1,
                late_writes: 1,
                late_replies: 1,
            },
            wrong: false,
            restarted: false,
            helper_restarted: false,
            stale_read: false,
            retired: None,
            reclaimed: false,
            stale_refused: false,
            waited: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let budget = state.budget;
        if usize::from(state.inputs) + 1 < INPUTS.len() {
            actions.push(Action::ChangeInputs);
        }
        if let Some(check) = state.check {
            match (check.dns, check.proxy) {
                (None, _) => {
                    actions.push(Action::ReadDns { late: false });
                    if state.late_reply.is_some() && budget.late_replies > 0 {
                        actions.push(Action::ReadDns { late: true });
                    }
                }
                (Some(_), None) => {
                    actions.extend([true, false].map(|docker| Action::ReadProxy { docker }));
                }
                (Some(_), Some(_)) => actions.push(Action::Answer),
            }
            return;
        }
        {
            let events = [
                (budget.daemon_restarts > 0, Action::RestartDaemon),
                (
                    budget.helper_downs > 0 && state.helper.is_some(),
                    Action::HelperDown,
                ),
                (state.helper != state.kept, Action::HelperReload),
                (
                    budget.caddy_restarts > 0 && state.caddy.is_some(),
                    Action::RestartCaddy,
                ),
                (
                    budget.caddy_starts > 0 && state.caddy.is_none(),
                    Action::StartCaddy,
                ),
                (
                    budget.caddy_removals > 0 && state.caddy.is_some(),
                    Action::RemoveCaddy,
                ),
                (
                    budget.late_writes > 0 && state.late_write.is_some(),
                    Action::LateWriteLands,
                ),
            ];
            actions.extend(
                events
                    .into_iter()
                    .filter_map(|(on, action)| on.then_some(action)),
            );
        }
        if state.dirty {
            actions.extend([true, false].map(|written| Action::Apply {
                written,
                caddy_started: false,
            }));
            if state.caddy.is_none() && budget.caddy_starts > 0 {
                actions.push(Action::Apply {
                    written: true,
                    caddy_started: true,
                });
            }
            if state.kept_sources_read_back {
                actions.push(Action::WaitForOwner);
            }
        } else if state.loaded.is_some() {
            actions.push(Action::BeginCheck);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = *last;
        self.step(&mut state, action);
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![Property::always(TRUE_WHEN_GIVEN, |_, state: &State| {
            !state.wrong
        })];
        properties.extend(
            WITNESSES
                .iter()
                .map(|(name, reached)| Property::sometimes(name, *reached)),
        );
        properties
    }
}

const TRUE_WHEN_GIVEN: &str = "every answer is true of DNS, Caddy and its Caddyfile when given";

type Witness = (&'static str, fn(&ServingBound, &State) -> bool);

const WITNESSES: [Witness; 8] = [
    ("P0 is answered in full", |_, state: &State| {
        state.answer == Answer::Full(Projection::P0)
    }),
    (
        "P1 is answered in full after the daemon and the helper restarted",
        |_, state: &State| {
            state.answer == Answer::Full(Projection::P1)
                && state.restarted
                && state.helper_restarted
        },
    ),
    (
        "a check reads the helper behind its publication",
        |_, state: &State| state.stale_read,
    ),
    (
        "a retired proxy with no Caddy answers DNS only",
        |_, state: &State| state.answer == Answer::DnsOnly(Projection::P1) && state.caddy.is_none(),
    ),
    (
        "a retired proxy with a disabled admin answers DNS only",
        |_, state: &State| {
            state.answer == Answer::DnsOnly(Projection::P1)
                && state
                    .caddy
                    .is_some_and(|caddy| caddy.config == Config::Disabled)
        },
    ),
    (
        "a reclaimed proxy answers P1 in full again",
        |_, state: &State| state.reclaimed,
    ),
    (
        "an input changed during the check answers nothing",
        |_, state: &State| state.stale_refused,
    ),
    (
        "a restarted daemon waits for an owner, then answers in full",
        |_, state: &State| state.waited && matches!(state.answer, Answer::Full(_)),
    ),
];

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    inputs={:?} answer={:?} caddy={:?} file={:?} helper={:?} published={:?} loaded={:?} check={:?}",
            state.current(),
            state.answer,
            state.caddy,
            state.caddyfile,
            state.helper,
            state.published,
            state.loaded,
            state.check,
        );
    }
    story
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{Narrated, breaks, check, last, took_action};

    impl Narrated for ServingBound {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn broken(broken: Broken) -> ServingBound {
        ServingBound {
            broken: Some(broken),
        }
    }

    #[test]
    fn serving_bound_answers_only_what_dns_and_the_proxy_serve() {
        let model = ServingBound::default();
        let checker = check(model);
        checker.assert_properties();
        println!("{} states", checker.unique_state_count());
        for (name, _) in WITNESSES {
            assert!(checker.discovery(name).is_some(), "{name} is never reached");
        }
    }

    #[test]
    fn serving_bound_needs_the_loaded_dns() {
        let path = breaks(broken(Broken::OmitsLoadedDns), TRUE_WHEN_GIVEN);
        let end = last(&path);
        assert!(matches!(end.answer, Answer::Full(_) | Answer::DnsOnly(_)));
        assert!(
            end.published
                .is_none_or(|published| end.helper != Some(published))
        );
    }

    #[test]
    fn serving_bound_does_not_trust_the_role_alone() {
        let path = breaks(broken(Broken::TrustsTheRole), TRUE_WHEN_GIVEN);
        let end = last(&path);
        assert!(matches!(end.answer, Answer::DnsOnly(_)));
        assert!(
            end.caddy
                .is_some_and(|caddy| caddy.config != Config::Disabled)
                || end.caddyfile != Config::Disabled
        );
    }

    #[test]
    fn serving_bound_needs_unchanged_inputs() {
        let path = breaks(broken(Broken::IgnoresChangedInputs), TRUE_WHEN_GIVEN);
        assert!(took_action(&path, Action::ChangeInputs));
        let end = last(&path);
        assert!(end.loaded.is_some_and(|at| at != end.inputs));
    }

    #[test]
    fn serving_bound_refuses_an_earlier_reply() {
        let path = breaks(broken(Broken::TakesALateReply), TRUE_WHEN_GIVEN);
        assert!(took_action(&path, Action::ReadDns { late: true }));
    }

    #[test]
    fn serving_bound_reads_back_the_caddyfile() {
        let path = breaks(broken(Broken::IgnoresTheCaddyfile), TRUE_WHEN_GIVEN);
        assert!(took_action(&path, Action::LateWriteLands));
        let end = last(&path);
        assert!(matches!(end.answer, Answer::DnsOnly(_)));
        assert_ne!(end.caddyfile, Config::Disabled);
    }

    #[test]
    fn serving_bound_does_not_read_an_unknown_proxy_as_absent() {
        let path = breaks(broken(Broken::UnknownReadsAbsent), TRUE_WHEN_GIVEN);
        let end = last(&path);
        assert!(matches!(end.answer, Answer::DnsOnly(_)));
        assert!(
            end.caddy
                .is_some_and(|caddy| caddy.config != Config::Disabled)
        );
    }

    /// Each broken control still makes progress, so its break is not a stuck model.
    #[test]
    fn serving_bound_broken_controls_keep_their_progress() {
        for control in [
            Broken::OmitsLoadedDns,
            Broken::TrustsTheRole,
            Broken::IgnoresChangedInputs,
            Broken::TakesALateReply,
            Broken::IgnoresTheCaddyfile,
            Broken::UnknownReadsAbsent,
        ] {
            let checker = check(broken(control));
            for (name, _) in WITNESSES {
                assert!(
                    checker.discovery(name).is_some(),
                    "{name} is never reached under {control:?}"
                );
            }
            assert!(
                checker.discovery(TRUE_WHEN_GIVEN).is_some(),
                "{control:?} breaks nothing"
            );
        }
    }
}
