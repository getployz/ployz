//! One Service with two signed copies: Local, on the Machine whose proxy routes, and Remote,
//! on one other Machine. Local's private path is always healthy, and its copy is withdrawn and
//! returns, so Remote's carried copy can be the last route. Remote's control
//! link, its daemon's answer and each direction of the service path go up and down on their
//! own, so a one-way failure leaves control answering while the service path drops.
//!
//! Each pass calls the same owner decision and routing code as the daemon. Rebuild
//! the carried routes from the two bits in the state and their previous assignment.
//!
//! A probe is sent on the service path and its result arrives later, or never. A scan needs
//! control and the daemon, and may read whole or partial. A control link or daemon that
//! stops leaves the last scan held until the feed marks it unread. A binding change
//! (removal or key replacement reusing Remote's ID) discards the path
//! result, the scan and Remote's copies, both seen and carried, and a late probe or scan for
//! the old binding is dropped. A lost result leaves Remote with no measurement under the same
//! binding. The proxy acks a pass's routes only when `Route::confirms` allows it, and any new
//! observation makes that ack obsolete, as `Serving::run` does.
//!
//! A second instance adds deploys of Local's Service, over a Local that stays and one
//! binding. A deploy starts a version only when the proxy could confirm it now, and else
//! is refused. One that started finishes on an ack, or fails while no pass could give one
//! and leaves its version serving. A deploy may be tried again at any point.
//!
//! Out of scope: more than one remote Machine or copy; Held, Pending or stopped copies; DNS
//! publication and the proxy's own load; timing of probes and timeouts (a missing reply is a
//! result of `Some(false)`).

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    net::Ipv4Addr,
};

use ployz_core::{
    Admission, ContainerAddress, ContainerId, ContainerKind, ContainerObservation,
    ContainerObservationParts, ContainerRuntimeObservation, CopyRotation, HealthObservation,
    MachineId, MachineSubnet, Namespace, ProxyRoutes, ResolvedServiceSpec, ServiceContainer,
    WaypostPublicKey, WireGuardPublicKey, authority::Member, reach::Reach, service_containers,
    serving_containers,
};
use ployz_decide::owner::{Route, route};
use stateright::{Model, Property};

use crate::harness::{Coverage, Narrated, Variant, everywhere, sometimes};

/// Remote's binding changes at most this many times.
const BINDINGS: u8 = 2;

pub(crate) const NO_UNPROVEN_ROUTE: &str =
    "Remote starts a route only from a complete scan and a service path round trip";
pub(crate) const CARRIED_STAYS: &str =
    "a carried route to Remote stays while its binding holds and its path did not fail";
pub(crate) const UNREACHABLE_OUT: &str = "while Local serves, a Remote sent on the service path with no reply is routed and dialed nowhere";
pub(crate) const CURRENT_ROUTED: &str = "a pass that reads Remote Current routes it";
pub(crate) const LOCAL_SERVES: &str = "every pass routes and dials Local's copy while it serves";
pub(crate) const UNMEASURED_YIELDS: &str =
    "while Local serves, a Remote with no path result is dialed nowhere";
pub(crate) const LAST_ROUTE_STAYS: &str =
    "with Local withdrawn, a carried Remote whose path did not fail is still dialed";
pub(crate) const NO_STALE_ACK: &str = "an ack stands only for routes read from a complete scan and a round trip since, or without a Remote that gives no reply";
pub(crate) const RETRY_ADDS_NONE: &str = "while a Remote that answers pings isn't read whole, retried deploys leave no second version serving";

/// A change to the code the controls propose. Each must break a property.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Mutation {
    /// A control link that answers stands in for a path that has no result.
    ControlAsPath,
    /// A Remote that is not Current is Down.
    UnknownAsDown,
    /// A round trip routes Remote whatever its scan.
    FreshOnStale,
    /// A binding change leaves Remote's carried copy in the route.
    CarryAcrossBinding,
    /// A Remote with no path result is dialed like a measured one.
    UnmeasuredServes,
    /// The proxy acks a pass however it read Remote.
    AcksUnproven,
    /// A deploy starts its version whether or not the proxy could confirm it.
    StartsUnconfirmable,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct ServicePath {
    pub(crate) variant: Variant<Mutation>,
    /// Deploys run, over a Local that stays and one binding.
    pub(crate) deploys: bool,
}

/// Which of the two copies a route lists.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Copies {
    local: bool,
    remote: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Probe {
    binding: u8,
    reply: bool,
}

/// What the last pass read and gave.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Pass {
    /// Local's copy was in view, serving.
    local: bool,
    complete: bool,
    path: Option<bool>,
    control: bool,
    daemon: bool,
    /// Remote was routed under the binding this pass read.
    carried: bool,
    routes: Copies,
    reachable: Copies,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    /// Local's copy serves; otherwise it is withdrawn from view.
    local: bool,
    // What is true of Remote.
    control: bool,
    daemon: bool,
    forward: bool,
    back: bool,
    binding: u8,
    // What the Machine holds for Remote's current binding.
    rows: bool,
    complete: bool,
    path: Option<bool>,
    probe: Option<Probe>,
    // The proxy's carried route, the binding it was last decided under, and its ack.
    routed: Copies,
    routed_binding: u8,
    ack: Option<Copies>,
    last: Option<Pass>,
    // Branches taken, for coverage.
    excluded: bool,
    late: bool,
    lost: bool,
    deploy: Deploy,
}

/// What deploys did, all at rest unless the instance runs them.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Deploy {
    /// One started its version and waits for the proxy's ack.
    waiting: bool,
    /// Versions failed deploys left serving since the proxy could last confirm one.
    left: u8,
    // Branches taken, for coverage.
    failed: bool,
    refused: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Fault {
    Local,
    Control,
    Daemon,
    Forward,
    Back,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Toggle(Fault),
    Scan {
        complete: bool,
    },
    /// The feed marks Remote's scan unread after its control link or daemon stopped.
    Unread,
    Send,
    Deliver,
    Lose,
    Rebind,
    Pass,
    /// A deploy is tried: it starts its version, or is refused before that.
    Deploy,
    /// The started deploy's version is acked.
    Finish,
    /// The started deploy gives up on its ack, and its version stays serving.
    GiveUp,
}

const LOCAL: u8 = 1;
const REMOTE: u8 = 2;

fn machine(at: u8) -> MachineId {
    MachineId::parse(format!("{at:032x}")).expect("a Machine id")
}

fn spec() -> ResolvedServiceSpec {
    serde_json::from_value(serde_json::json!({
        "service_id": format!("{:032x}", 0xa),
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 2 },
        "container": { "image": "api", "pull_policy": "missing" },
        "ports": [],
    }))
    .expect("a resolved spec")
}

/// The one copy on `at`: In, running healthy, addressed and admitted signed.
fn copy(at: u8) -> ContainerObservation {
    ContainerObservation::try_from(ContainerObservationParts {
        rotation: Some(CopyRotation::In),
        r#gen: None,
        container_id: ContainerId::parse(format!("{at:064x}")).expect("a Container id"),
        display_name: format!("api-{at}"),
        created_at_unix_nanos: 0,
        machine_id: machine(at),
        namespace: Namespace::parse("app").expect("a Namespace"),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec: spec(),
        address: Some(ContainerAddress(Ipv4Addr::new(10, 0, 0, at))),
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: Some(Admission::Signed),
        replaced_by: None,
        handed_off: None,
    })
    .expect("a Container observation")
}

fn containers(copies: Copies) -> Vec<ServiceContainer> {
    let mut rows = Vec::new();
    if copies.local {
        rows.push(copy(LOCAL));
    }
    if copies.remote {
        rows.push(copy(REMOTE));
    }
    service_containers(rows)
}

fn routes_of(copies: Copies) -> ProxyRoutes {
    let containers = containers(copies);
    let Some(first) = containers.first() else {
        return ProxyRoutes::new();
    };
    let service = first.as_observation().identity();
    ProxyRoutes::from([(service, serving_containers(&containers))])
}

fn copies_of(routes: &ProxyRoutes) -> Copies {
    let on = |at: u8| {
        routes
            .values()
            .flatten()
            .any(|routed| routed.as_observation().machine_id == machine(at))
    };
    Copies {
        local: on(LOCAL),
        remote: on(REMOTE),
    }
}

fn assignments(binding: u8) -> [Member; 2] {
    [LOCAL, REMOTE].map(|at| Member {
        id: machine(at),
        public_key: WireGuardPublicKey([at; 32]),
        waypost_key: WaypostPublicKey([if at == LOCAL { at } else { at + binding }; 32]),
        subnet: MachineSubnet::parse(format!("10.210.{at}.0/24")).expect("a Machine subnet"),
    })
}

impl State {
    /// Whether the evidence held lets a pass give an ack, in the words of the rule.
    fn confirmable(&self) -> bool {
        self.path == Some(false) || (self.path == Some(true) && self.complete)
    }
}

impl ServicePath {
    fn proposes(&self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn decide(&self, state: &State) -> Route {
        let path = if self.proposes(Mutation::ControlAsPath) {
            state.path.or(state.control.then_some(true))
        } else {
            state.path
        };
        let complete = state.complete || (self.proposes(Mutation::FreshOnStale) && state.rows);
        let decided = route(complete, path);
        if decided == Route::Stale && self.proposes(Mutation::UnknownAsDown) {
            Route::Unreachable
        } else {
            decided
        }
    }

    fn pass(&self, state: &mut State) {
        let decided = self.decide(state);
        let carried = state.routed.remote && state.routed_binding == state.binding;
        let seen = Copies {
            local: state.local,
            remote: state.rows,
        };
        let mut reach = Reach::new(machine(LOCAL));
        reach.bind(assignments(state.routed_binding));
        reach.keep(routes_of(state.routed));
        if !self.proposes(Mutation::CarryAcrossBinding) {
            reach.bind(assignments(state.binding));
        }
        let remote = |rule| {
            (decided == rule)
                .then(|| machine(REMOTE))
                .into_iter()
                .collect()
        };
        reach.update_down(remote(Route::Unreachable));
        if !self.proposes(Mutation::UnmeasuredServes) {
            reach.update_unmeasured(remote(Route::Unmeasured));
        }
        let stale = remote(Route::Stale)
            .into_iter()
            .chain(remote(Route::Unmeasured))
            .collect();
        let pass = reach.pass(&containers(seen), &BTreeSet::new(), &stale);
        let routes = copies_of(&pass.routes);
        let reachable = copies_of(&pass.reachable);
        state.last = Some(Pass {
            local: state.local,
            complete: state.complete,
            path: state.path,
            control: state.control,
            daemon: state.daemon,
            carried,
            routes,
            reachable,
        });
        state.excluded |= decided == Route::Unreachable;
        state.routed = routes;
        state.routed_binding = state.binding;
        let confirms = decided.confirms() || self.proposes(Mutation::AcksUnproven);
        state.ack = confirms.then_some(routes);
    }
}

impl Model for ServicePath {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            local: true,
            control: true,
            daemon: true,
            forward: true,
            back: true,
            binding: 0,
            rows: false,
            complete: false,
            path: None,
            probe: None,
            routed: Copies::default(),
            routed_binding: 0,
            ack: None,
            last: None,
            excluded: false,
            late: false,
            lost: false,
            deploy: Deploy::default(),
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if !self.deploys {
            actions.push(Action::Toggle(Fault::Local));
        }
        actions.extend(
            [Fault::Control, Fault::Daemon, Fault::Forward, Fault::Back].map(Action::Toggle),
        );
        if state.control && state.daemon {
            actions.extend([
                Action::Scan { complete: true },
                Action::Scan { complete: false },
            ]);
        }
        if state.complete && !(state.control && state.daemon) {
            actions.push(Action::Unread);
        }
        match state.probe {
            None => actions.push(Action::Send),
            Some(_) => actions.extend([Action::Deliver, Action::Lose]),
        }
        if !self.deploys && state.binding + 1 < BINDINGS {
            actions.push(Action::Rebind);
        }
        if self.deploys && !state.deploy.waiting && state.deploy.left < 2 {
            actions.push(Action::Deploy);
        }
        if state.deploy.waiting && state.ack.is_some() {
            actions.push(Action::Finish);
        }
        if state.deploy.waiting && !state.confirmable() {
            actions.push(Action::GiveUp);
        }
        actions.push(Action::Pass);
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Toggle(fault) => {
                if fault == Fault::Local {
                    state.ack = None;
                }
                let up = match fault {
                    Fault::Local => &mut state.local,
                    Fault::Control => &mut state.control,
                    Fault::Daemon => &mut state.daemon,
                    Fault::Forward => &mut state.forward,
                    Fault::Back => &mut state.back,
                };
                *up = !*up;
            }
            Action::Scan { complete } => {
                state.rows = true;
                state.complete = complete;
                state.ack = None;
            }
            Action::Unread => {
                state.complete = false;
                state.ack = None;
            }
            Action::Send => {
                state.probe = Some(Probe {
                    binding: state.binding,
                    reply: state.forward && state.back,
                });
            }
            Action::Deliver => {
                let probe = state.probe.take()?;
                if probe.binding == state.binding {
                    state.late |= probe.reply != (state.forward && state.back);
                    state.path = Some(probe.reply);
                    state.ack = None;
                }
            }
            Action::Lose => {
                let probe = state.probe.take()?;
                if probe.binding == state.binding {
                    state.path = None;
                    state.ack = None;
                }
                state.lost = true;
            }
            Action::Rebind => {
                state.binding += 1;
                state.rows = false;
                state.complete = false;
                state.path = None;
                state.ack = None;
            }
            Action::Pass => self.pass(&mut state),
            Action::Deploy => {
                if self.decide(&state).confirms() || self.proposes(Mutation::StartsUnconfirmable) {
                    state.deploy.waiting = true;
                    state.ack = None;
                } else {
                    state.deploy.refused = true;
                }
            }
            Action::Finish => state.deploy.waiting = false,
            Action::GiveUp => {
                state.deploy.waiting = false;
                state.deploy.left += 1;
                state.deploy.failed = true;
            }
        }
        if state.confirmable() {
            state.deploy.left = 0;
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(NO_UNPROVEN_ROUTE, |_, state: &State| {
                state.last.is_none_or(|pass| {
                    !pass.routes.remote
                        || pass.carried
                        || (pass.complete && pass.path == Some(true))
                })
            }),
            Property::always(CARRIED_STAYS, |_, state: &State| {
                state.last.is_none_or(|pass| {
                    !pass.carried || pass.path == Some(false) || pass.routes.remote
                })
            }),
            Property::always(UNREACHABLE_OUT, |_, state: &State| {
                state.last.is_none_or(|pass| {
                    !pass.local
                        || pass.path != Some(false)
                        || !(pass.routes.remote || pass.reachable.remote)
                })
            }),
            Property::always(CURRENT_ROUTED, |_, state: &State| {
                state.last.is_none_or(|pass| {
                    !(pass.complete && pass.path == Some(true))
                        || (pass.routes.remote && pass.reachable.remote)
                })
            }),
            Property::always(LOCAL_SERVES, |_, state: &State| {
                state
                    .last
                    .is_none_or(|pass| !pass.local || (pass.routes.local && pass.reachable.local))
            }),
            Property::always(UNMEASURED_YIELDS, |_, state: &State| {
                state.last.is_none_or(|pass| {
                    !(pass.local && pass.path.is_none()) || !pass.reachable.remote
                })
            }),
            Property::always(LAST_ROUTE_STAYS, |_, state: &State| {
                state.last.is_none_or(|pass| {
                    !(pass.carried && !pass.local && pass.path != Some(false))
                        || pass.reachable.remote
                })
            }),
            Property::always(NO_STALE_ACK, |_, state: &State| {
                state.ack.is_none_or(|acked| {
                    acked.local == state.local
                        && match state.path {
                            Some(true) => state.complete && acked.remote,
                            Some(false) => !(acked.local && acked.remote),
                            None => false,
                        }
                })
            }),
            Property::always(RETRY_ADDS_NONE, |_, state: &State| state.deploy.left < 2),
        ];
        properties.extend(sometimes(COVERAGE, self));
        properties
    }
}

pub(crate) const COVERAGE: &[Coverage<ServicePath>] = &[
    Coverage {
        name: "a one-way failure takes Remote out while its control link answers",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.last.is_some_and(|pass| {
                pass.path == Some(false) && pass.control && state.forward != state.back
            })
        },
    },
    Coverage {
        name: "a stopped daemon keeps the carried route to Remote",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.last.is_some_and(|pass| {
                pass.carried && !pass.daemon && !pass.complete && pass.routes.remote
            })
        },
    },
    Coverage {
        name: "a partial scan keeps the carried route to Remote",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.last.is_some_and(|pass| {
                pass.carried && pass.daemon && pass.control && !pass.complete && pass.routes.remote
            })
        },
    },
    Coverage {
        name: "a lost result keeps Remote carried but undialed while Local serves",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.lost
                && state.binding == 0
                && state.last.is_some_and(|pass| {
                    pass.carried
                        && pass.local
                        && pass.path.is_none()
                        && pass.routes.remote
                        && !pass.reachable.remote
                })
        },
    },
    Coverage {
        name: "with Local withdrawn, an unmeasured Remote is the last route",
        on: |model| !model.deploys,
        omit: None,
        reached: |_, state| {
            state.last.is_some_and(|pass| {
                pass.carried && !pass.local && pass.path.is_none() && pass.reachable.remote
            })
        },
    },
    Coverage {
        name: "a stale scan over a working path keeps Remote dialed",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.last.is_some_and(|pass| {
                pass.carried
                    && pass.local
                    && !pass.complete
                    && pass.path == Some(true)
                    && pass.reachable.remote
            })
        },
    },
    Coverage {
        name: "Remote is routed again after it was taken out",
        on: everywhere,
        omit: None,
        reached: |_, state| state.excluded && state.last.is_some_and(|pass| pass.routes.remote),
    },
    Coverage {
        name: "a late result lands after the path changed",
        on: everywhere,
        omit: None,
        reached: |_, state| state.late,
    },
    Coverage {
        name: "a result is lost",
        on: everywhere,
        omit: None,
        reached: |_, state| state.lost,
    },
    Coverage {
        name: "Remote is routed again under a new binding",
        on: |model| !model.deploys,
        omit: None,
        reached: |_, state| state.binding > 0 && state.routed.remote,
    },
    Coverage {
        name: "the proxy acks both copies",
        on: everywhere,
        omit: None,
        reached: |_, state| state.ack.is_some_and(|acked| acked.local && acked.remote),
    },
    Coverage {
        name: "the proxy acks Local while Remote gives no reply",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.path == Some(false) && state.ack.is_some_and(|acked| acked.local && !acked.remote)
        },
    },
    Coverage {
        name: "a deploy is refused after one failed over a silent daemon that answers pings",
        on: |model| model.deploys,
        omit: None,
        reached: |_, state| {
            state.deploy.left == 1
                && state.deploy.refused
                && !state.daemon
                && state.path == Some(true)
        },
    },
    Coverage {
        name: "a deploy that follows a failed one finishes once Remote gives no reply",
        on: |model| model.deploys,
        omit: None,
        reached: |_, state| {
            state.deploy.failed
                && state.deploy.waiting
                && state.path == Some(false)
                && state.ack.is_some()
        },
    },
];

impl Narrated for ServicePath {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        let mut story = String::new();
        for (step, (state, action)) in path.iter().enumerate() {
            let truth = format!(
                "local {} control {} daemon {} path {}{}",
                up(state.local),
                up(state.control),
                up(state.daemon),
                if state.forward { "->" } else { "-x" },
                if state.back { "<-" } else { "x-" },
            );
            let held = format!(
                "binding {} scan {} path {:?} routed {:?}",
                state.binding,
                match (state.rows, state.complete) {
                    (false, _) => "unread",
                    (true, true) => "complete",
                    (true, false) => "partial",
                },
                state.path,
                state.routed,
            );
            let _ = writeln!(story, "  {step:>2}. {truth} | {held} | ack {:?}", state.ack);
            if self.deploys {
                let _ = writeln!(story, "      {:?}", state.deploy);
            }
            if let Some(action) = action {
                let _ = writeln!(story, "      -> {action:?}");
            }
        }
        story
    }
}

const fn up(on: bool) -> &'static str {
    if on { "up" } else { "down" }
}

#[cfg(test)]
mod tests {
    use stateright::{Checker, Model};

    use super::*;
    use crate::harness::{assert_reached, breaks, check, last, took};

    fn broken(mutation: Mutation) -> ServicePath {
        ServicePath {
            variant: Variant::Proposed(mutation),
            deploys: false,
        }
    }

    #[test]
    fn shipped_holds_every_property() {
        holds(ServicePath::default());
    }

    #[test]
    fn deploys_hold_every_property() {
        holds(ServicePath {
            deploys: true,
            ..ServicePath::default()
        });
    }

    fn holds(model: ServicePath) {
        let checker = check(model.clone());
        println!(
            "service_path: {} states, depth {}",
            checker.unique_state_count(),
            checker.max_depth()
        );
        for property in model.properties() {
            if matches!(property.expectation, stateright::Expectation::Always) {
                assert!(
                    checker.discovery(property.name).is_none(),
                    "{} fails",
                    property.name
                );
            }
        }
        assert_reached(COVERAGE, &model, &checker);
    }

    /// The shortest path that breaks `property` under `mutation` ends on a pass.
    fn breaks_on_pass(mutation: Mutation, property: &'static str) {
        let path = breaks(broken(mutation), property);
        let taken = path.iter().rev().nth(1).and_then(|(_, action)| *action);
        assert!(took(taken, Action::Pass));
        assert!(last(&path).last.is_some());
    }

    #[test]
    fn control_never_stands_in_for_the_path() {
        breaks_on_pass(Mutation::ControlAsPath, NO_UNPROVEN_ROUTE);
    }

    #[test]
    fn unknown_is_never_down() {
        breaks_on_pass(Mutation::UnknownAsDown, CARRIED_STAYS);
    }

    #[test]
    fn a_stale_scan_starts_no_route() {
        breaks_on_pass(Mutation::FreshOnStale, NO_UNPROVEN_ROUTE);
        breaks_on_pass(Mutation::FreshOnStale, NO_STALE_ACK);
    }

    #[test]
    fn an_unproven_pass_is_never_acked() {
        breaks_on_pass(Mutation::AcksUnproven, NO_STALE_ACK);
    }

    #[test]
    fn a_retry_starts_nothing_the_proxy_cannot_confirm() {
        let model = ServicePath {
            deploys: true,
            ..broken(Mutation::StartsUnconfirmable)
        };
        let path = breaks(model, RETRY_ADDS_NONE);
        let taken = path.iter().rev().nth(1).and_then(|(_, action)| *action);
        assert!(took(taken, Action::GiveUp));
    }

    #[test]
    fn a_binding_change_withdraws_the_carried_copy() {
        breaks_on_pass(Mutation::CarryAcrossBinding, NO_UNPROVEN_ROUTE);
    }

    #[test]
    fn an_unmeasured_remote_yields_to_local() {
        breaks_on_pass(Mutation::UnmeasuredServes, UNMEASURED_YIELDS);
    }
}
