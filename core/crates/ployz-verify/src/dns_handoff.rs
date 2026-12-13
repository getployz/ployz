//! One graceful DNS replacement, two datagrams, and a retained UDP socket.
//! Assume both requests fit the kernel buffer, send succeeds, and upstreams
//! finish within the drain budget. Shutting down the transport can take
//! longer than a client's entire deadline. Check that a query can still be
//! taken during that interval. SIGKILL can still lose an accepted request.
use crate::harness;
use stateright::{Checker, Model, Property};

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Listener {
    #[default]
    Serving,
    MeshClosing,
    Draining,
    Flushed,
    Parked,
    Successor,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    listener: Listener,
    arrivals: u8,
    queued: u8,
    serving: u8,
    sent: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Arrive,
    Receive,
    Reply,
    Stop,
    MeshClosed,
    Flush,
    Exit,
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    DrainAfterMesh,
    BlockedByMesh,
    AcceptUntilExit,
    DiscardSocket,
}

const AVAILABLE: &str = "transport shutdown alone cannot block a queued query";
const RETAINED: &str = "every datagram stays queued, being served, or answered";

impl Model for Policy {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, _: &State, out: &mut Vec<Action>) {
        use Action::{Arrive, Exit, Flush, MeshClosed, Receive, Reply, Restart, Stop};
        out.extend([
            Arrive, Receive, Reply, Stop, MeshClosed, Flush, Exit, Restart,
        ]);
    }

    fn next_state(&self, s: &State, action: Action) -> Option<State> {
        use Listener::{Draining, Flushed, MeshClosing, Parked, Serving, Successor};
        let mut next = *s;
        match action {
            Action::Arrive if s.arrivals < 2 => {
                next.arrivals += 1;
                next.queued += 1;
            }
            Action::Receive
                if s.queued > 0
                    && (matches!(s.listener, Serving | Successor)
                        || (s.listener == MeshClosing && *self != Self::BlockedByMesh)
                        || (*self == Self::AcceptUntilExit && s.listener != Parked)) =>
            {
                next.queued -= 1;
                next.serving += 1;
            }
            Action::Reply if s.serving > 0 => {
                next.serving -= 1;
                next.sent += 1;
            }
            Action::Stop if s.listener == Serving => next.listener = MeshClosing,
            Action::MeshClosed if s.listener == MeshClosing => next.listener = Draining,
            Action::Flush if s.listener == Draining && s.serving == 0 => next.listener = Flushed,
            Action::Exit if s.listener == Flushed => {
                next.listener = Parked;
                next.serving = 0;
                if *self == Self::DiscardSocket {
                    next.queued = 0;
                }
            }
            Action::Restart if s.listener == Parked => next.listener = Successor,
            Action::Arrive
            | Action::Receive
            | Action::Reply
            | Action::Stop
            | Action::MeshClosed
            | Action::Flush
            | Action::Exit
            | Action::Restart => return None,
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(AVAILABLE, |policy, s: &State| {
                s.listener != Listener::MeshClosing
                    || s.queued == 0
                    || policy.next_state(s, Action::Receive).is_some()
            }),
            Property::always(RETAINED, |_, s: &State| {
                s.queued + s.serving + s.sent == s.arrivals
            }),
            Property::sometimes(
                "one answer sent and one queued during replacement",
                |_, s: &State| s.listener == Listener::Parked && s.sent == 1 && s.queued == 1,
            ),
        ]
    }
}

#[test]
fn shutting_down_does_not_drop_a_datagram_behind_the_last_flush() {
    let checked = harness::check(Policy::DrainAfterMesh);
    checked.assert_properties();
    println!("{} restart states", checked.unique_state_count());
    assert!(
        harness::check(Policy::BlockedByMesh)
            .discovery(AVAILABLE)
            .is_some()
    );
    for broken in [Policy::AcceptUntilExit, Policy::DiscardSocket] {
        assert!(harness::check(broken).discovery(RETAINED).is_some());
    }
}
