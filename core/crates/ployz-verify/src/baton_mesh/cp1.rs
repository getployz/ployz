//! One fresh Service, one handoff, one crash and one peer forgotten before boot.
//! C never holds data. L keeps its original bytes even when its Baton number advances.
//! Assume atomic durable records, a signed move with its point landed on R, governed
//! Docker restarts off, and no other source of authority. Forget only hides a peer.
//! LocalMachine::baton_hand refuses Confirm in CP1. The mutation admits one while L
//! is down, so L never sees a listing or records a mark before R disappears.

use super::{Dlc, Mesh, Run, Server, Svc, WARM};
use crate::harness::{Narrated, Variant, breaks, check};
use ployz_core::baton::{
    Confirmation, Fresh, Kind, Mount, Number, Pass, Proof, Receipt, Record, Skipped, To,
};
use ployz_decide::baton::{
    Begin, Start, Starter, Steps, Take, admit_start, begin_pass, end_pass, failed_steps, take,
};
use stateright::{Checker, Model, Property};
use std::fmt::Write as _;

use Server::{A as L, B as R, C};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mutation {
    EarlyReceipt,
    OfflineConfirmation,
}

#[derive(Clone, Copy, Debug)]
struct Cp1(Variant<Mutation>);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Boot {
    Up,
    Down,
    Rebooted,
    Refused,
    Resumed,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct State {
    left: Record<Mesh>,
    right: Option<Record<Mesh>>,
    receipt: Option<Receipt<Mesh>>,
    left_running: bool,
    right_wrote: bool,
    forgotten: Option<Server>,
    boot: Boot,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    StopAndFixPoint,
    BeginHand,
    PersistPassed,
    SendReceipt,
    CrashL,
    ConfirmOffline,
    TakeOnR,
    WriteOnR,
    Forget(Server),
    RebootL,
    RestartL,
    RetryRunOnL,
}

fn start(server: Server, by: Starter<Mesh>) -> Start<Mesh> {
    Start {
        by,
        service: Svc::S,
        container: server,
        kind: Kind::Service,
        volumes: vec![(server, Some(WARM))],
        beside: None,
    }
}

fn successor() -> Mount<Mesh> {
    Mount {
        volume: R,
        point: Some(WARM),
    }
}

const SAFE: &str = "L cannot resume its old data after R writes";
const AVAILABLE: &str = "L restarts after forgetting unrelated C";
const MOVED: &str = "R writes, disappears from view and L tries to restart";

impl Model for Cp1 {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let fresh = take(
            None,
            &Take::<Mesh> {
                proof: Proof::Genesis(vec![(L, Fresh::Unnamed)]),
                run: Run::R0,
                me: L,
                service: Some(Svc::S),
            },
        )
        .expect("fresh L");
        let by = Starter::Run {
            number: fresh.number,
            run: fresh.owner,
        };
        let held = admit_start(Some(&Record::Held(fresh)), &start(L, by)).expect("initial writer");
        vec![State {
            left: Record::Held(held),
            right: None,
            receipt: None,
            left_running: true,
            right_wrote: false,
            forgotten: None,
            boot: Boot::Up,
        }]
    }

    fn actions(&self, s: &State, actions: &mut Vec<Action>) {
        use Action::*;
        match s.boot {
            Boot::Up => actions.extend([
                StopAndFixPoint,
                BeginHand,
                PersistPassed,
                SendReceipt,
                CrashL,
            ]),
            Boot::Down if s.forgotten.is_some() => actions.push(RebootL),
            Boot::Down if self.0.proposal() == Some(Mutation::OfflineConfirmation) => {
                actions.push(ConfirmOffline)
            }
            Boot::Rebooted => actions.extend([RestartL, RetryRunOnL]),
            Boot::Down | Boot::Refused | Boot::Resumed => {}
        }
        if s.forgotten.is_none() {
            actions.push(Forget(C));
            if s.right_wrote {
                actions.push(Forget(R));
            }
        }
        actions.extend([TakeOnR, WriteOnR]);
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        use Action::*;
        let mut s = state.clone();
        let done = Steps::Done {
            newest: vec![(L, WARM)],
        };
        match action {
            StopAndFixPoint | BeginHand => {
                let local = action == StopAndFixPoint;
                if local != s.left_running {
                    return None;
                }
                let pass = Pass {
                    number: s.left.held()?.number,
                    run: Run::R1,
                    signed: !local,
                    to: if local { To::Itself } else { To::Machine(R) },
                    volumes: vec![if local {
                        Mount {
                            volume: L,
                            point: None,
                        }
                    } else {
                        successor()
                    }],
                };
                let Begin::Passing(passing) = begin_pass(Some(&s.left), &pass).ok()? else {
                    return None;
                };
                s.left_running = false;
                s.left = if local {
                    end_pass(&passing, &done)
                } else {
                    Record::Passing(passing)
                };
            }
            PersistPassed => {
                let Record::Passing(passing) = &s.left else {
                    return None;
                };
                s.left = end_pass(passing, &done);
            }
            // LocalMachine::hand_pass calls keep_baton before passed signs the receipt.
            SendReceipt if s.receipt.is_none() && s.right.is_none() => {
                let ended = match &s.left {
                    Record::Passing(p) if self.0.proposal() == Some(Mutation::EarlyReceipt) => {
                        end_pass(p, &done)
                    }
                    Record::Passed(_) => s.left.clone(),
                    Record::Held(_) | Record::Passing(_) => return None,
                };
                let Record::Passed(passed) = ended else {
                    return None;
                };
                s.receipt = Some(passed.receipt()?);
            }
            CrashL => {
                s.left_running = false;
                s.boot = Boot::Down;
            }
            TakeOnR | ConfirmOffline if s.right.is_none() => {
                let proof = if action == ConfirmOffline {
                    let held = s.left.held()?;
                    Proof::Confirmation(Confirmation {
                        branch: Dlc,
                        target: R,
                        before: vec![],
                        handing_to: None,
                        skipped: Skipped {
                            machine: L,
                            number: held.number,
                        },
                        volumes: vec![successor()],
                    })
                } else {
                    Proof::Receipt(s.receipt.take()?)
                };
                s.right = Some(Record::Held(
                    take(
                        None,
                        &Take {
                            proof,
                            me: R,
                            run: Run::R1,
                            service: Some(Svc::S),
                        },
                    )
                    .ok()?,
                ));
            }
            WriteOnR if !s.right_wrote => {
                let by = Starter::Run {
                    number: s.right.as_ref()?.held()?.number,
                    run: Run::R1,
                };
                s.right = Some(Record::Held(
                    admit_start(s.right.as_ref(), &start(R, by)).ok()?,
                ));
                s.right_wrote = true;
            }
            Forget(peer) => s.forgotten = Some(peer),
            RebootL => {
                // LocalMachine::reconcile_batons closes interrupted passes before admission.
                if let Record::Passing(p) = &s.left {
                    s.left = end_pass(p, &failed_steps(p, true));
                }
                s.boot = Boot::Rebooted;
            }
            RestartL | RetryRunOnL => {
                // Recovery clears the named Container. A run can still ask to
                // start on the same bytes under the recovered Baton number.
                let by = if action == RestartL {
                    Starter::Supervisor
                } else {
                    Starter::Run {
                        number: s.left.number(),
                        run: Run::R1,
                    }
                };
                if let Ok(held) = admit_start(Some(&s.left), &start(L, by)) {
                    s.left = Record::Held(held);
                    s.left_running = true;
                    s.boot = Boot::Resumed;
                } else {
                    s.boot = Boot::Refused;
                }
            }
            SendReceipt | ConfirmOffline | TakeOnR | WriteOnR => return None,
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(SAFE, |_, s: &State| !(s.left_running && s.right_wrote)),
            Property::sometimes(AVAILABLE, |_, s: &State| {
                s.forgotten == Some(C)
                    && s.boot == Boot::Resumed
                    && s.left.held().is_some_and(|h| h.number == Number::FIRST)
            }),
            Property::sometimes(MOVED, |_, s: &State| {
                matches!(s.left, Record::Passed(_))
                    && s.right_wrote
                    && s.forgotten == Some(R)
                    && s.boot == Boot::Refused
            }),
        ]
    }
}

impl Narrated for Cp1 {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        let mut story = String::new();
        for (s, action) in path {
            let record = match s.left {
                Record::Held(_) => "Held",
                Record::Passing(_) => "Passing",
                Record::Passed(_) => "Passed",
            };
            let _ = writeln!(
                story,
                "L {record} {} {:?} running={} R wrote={} forgotten={:?} -> {action:?}",
                s.left.number().0,
                s.boot,
                s.left_running,
                s.right_wrote,
                s.forgotten
            );
        }
        story
    }
}

#[test]
fn forget_only_changes_visibility() {
    let model = Cp1(Variant::Shipped);
    let checker = check(model);
    println!("CP1: {} states", checker.unique_state_count());
    checker.assert_properties();
    for goal in [AVAILABLE, MOVED] {
        breaks(model, goal);
    }
}

#[test]
fn forgetting_the_new_writer_exposes_both_failures() {
    for mutation in [Mutation::EarlyReceipt, Mutation::OfflineConfirmation] {
        let model = Cp1(Variant::Proposed(mutation));
        println!("{mutation:?}: {} states", check(model).unique_state_count());
        crate::harness::breaks_where(model, SAFE, |path| {
            crate::harness::last(path).forgotten == Some(R)
                && path.iter().any(|(s, a)| {
                    s.boot == Boot::Down
                        && matches!(a, Some(Action::TakeOnR | Action::ConfirmOffline))
                })
        });
    }
}
