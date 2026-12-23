//! A Volume's Move fences the old copy for its one destination before the final pull.
//!
//! Models `hand_over.rs` (`catch_up`, `replace`, `carry`), `fence_volume` in ployzd-core's
//! `mirror.rs`, `volume_fence`, `mirror_root`, `send_point` and `create_volume` in
//! ployzd-volplugin, and Docker's `unless-stopped` restart on boot:
//! - Each Server holds the Volume as its writer root `<pool>/ployz/<vol>` (`Root`), a fenced
//!   copy `<pool>/ployz-fenced/<vol>` (`Fenced`, read-only, never mounted, and carrying
//!   `ployz:fenced-for`), a Mirror `<pool>/ployz-mirror/<vol>/fs`, or nothing.
//! - A Move to B: stop A's Container, `Fence { to: B }` on A, the final pull from A's fenced
//!   copy, `Land` on B, start B. A's fence refuses while a Container runs on A (`Busy`, and
//!   the Move ends), answers a resend for B, and refuses a copy fenced for another Server or
//!   for none. Stamping the mark and the rename run under the plugin's mutation lock, so
//!   they interleave with power cuts only.
//! - Two Moves of the Volume from A, to B and to C, run at once. Each may die at any step
//!   and be retried from the start. Another deploy may start or stop A's Container while A
//!   is the writer root, the hourly Mirror loop pulls into B and C from A's root or fenced
//!   copy, clients write on whichever Server runs the Volume, and any Server may lose power
//!   and boot again.
//! - A Deploy may start A's Container, or mount the Volume on C as if it were new, while
//!   another Server is off. `needs_every_answer` in ployz-decide, which `admit_plain_mounts`
//!   calls, says which of the two waits for that Server.
//!
//! `TwoWriters` is two Servers running the Volume at once; `LostAckedWrite` is a running
//! Server missing a write a client was told was kept. Neither ever happens without an
//! operator's hand. Each switch in [`Unsafe`] is one way around the fence, and the checker
//! finds the shortest run that breaks the Volume through it.

use ployz_decide::volume_admit::{InitialRoot, needs_every_answer};
use stateright::{Checker, Model, Property};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Server {
    A,
    B,
    C,
}

/// The two Moves of the Volume from A.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Move {
    ToB,
    ToC,
}

impl Move {
    const ALL: [Self; 2] = [Self::ToB, Self::ToC];

    const fn to(self) -> Server {
        match self {
            Self::ToB => Server::B,
            Self::ToC => Server::C,
        }
    }
}

/// Writes as bits: the first, kept everywhere at the start, then one per Server.
const FIRST: u8 = 0b0001;

const fn written_on(server: Server) -> u8 {
    match server {
        Server::A => 0b0010,
        Server::B => 0b0100,
        Server::C => 0b1000,
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Dataset {
    /// `<pool>/ployz/<vol>`: writable, mounted for a Container.
    Root {
        writes: u8,
    },
    /// `<pool>/ployz-fenced/<vol>`: read-only and never mounted; `fenced_for` is its
    /// `ployz:fenced-for` mark, `None` for a copy fenced some other way.
    Fenced {
        writes: u8,
        fenced_for: Option<Server>,
    },
    /// `<pool>/ployz-mirror/<vol>/fs`: read-only, the last point pulled.
    Mirror {
        writes: u8,
    },
    Nothing,
}

impl Dataset {
    const fn writes(self) -> u8 {
        match self {
            Self::Root { writes } | Self::Fenced { writes, .. } | Self::Mirror { writes } => writes,
            Self::Nothing => 0,
        }
    }

    /// What the Mirror loop and a Move's final pull can read: the root or the fenced copy.
    const fn sends(self) -> Option<u8> {
        match self {
            Self::Root { writes } | Self::Fenced { writes, .. } => Some(writes),
            Self::Mirror { .. } | Self::Nothing => None,
        }
    }

    /// What `admit_plain_mounts` finds on the Server a Deploy mounts the Volume on.
    const fn initial_root(self) -> InitialRoot {
        match self {
            Self::Root { .. } => InitialRoot::Matching,
            Self::Fenced { .. } | Self::Mirror { .. } | Self::Nothing => InitialRoot::Missing,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Container {
    Running,
    Stopped,
    /// Running when the power went; `unless-stopped` starts it on boot when its Volume is
    /// still a root Docker can mount.
    RestartOnBoot,
    Absent,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Node {
    dataset: Dataset,
    container: Container,
    powered_off: bool,
}

impl Node {
    const fn serves(self) -> bool {
        !self.powered_off && matches!(self.container, Container::Running)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Phase {
    /// Catching up while A still serves.
    Start,
    /// A's Container is stopped.
    Stopped,
    /// A stamped `ployz:fenced-for` on its root and holds the mutation lock for the rename.
    Stamped,
    /// A's copy is fenced for this Move's destination.
    Fenced,
    /// The final point, pulled from A's fenced copy, sits in the destination's Mirror.
    Pulled {
        point: u8,
    },
    /// The destination writes the Volume.
    Landed,
    Done,
    /// A refused the fence or the run lost a step; the Deploy failed.
    Failed,
    /// The Deploy's process died mid-Move.
    Died,
}

#[derive(Clone, Copy, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each switch is one independent way around the fence"
)]
struct Unsafe {
    lands_without_fence: bool,
    fence_names_no_destination: bool,
    /// An operator `zfs rename`s B's Mirror into a root and starts it while A is off and
    /// still its root.
    promotes_mirror_while_a_off: bool,
    /// An operator `zfs rename`s A's fenced copy back into a root and starts it.
    unfences_a: bool,
    /// A never boots again after losing power.
    a_lost_for_good: bool,
    /// A first copy counts a Server that doesn't answer as holding none.
    first_copy_past_silence: bool,
}

/// What the world may do besides the Move to B. The proof runs with all of it; each
/// counterexample keeps only what it needs, so the checker's path stays short enough to read.
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each switch is one independent actor"
)]
struct World {
    /// A second Move, to C.
    move_to_c: bool,
    /// Deploys die mid-Move and are run again.
    retries: bool,
    /// The hourly Mirror loop pulls into B and C.
    mirror_loop: bool,
    /// Another deploy starts and stops A's Container.
    other_deploy: bool,
    /// Clients write on whichever Server runs the Volume.
    writes: bool,
    /// Servers lose power and boot again.
    power_cuts: bool,
    /// Only A holds the Volume at the start, and a Deploy mounts it on C as if it were new.
    first_copy: bool,
}

impl World {
    const ALL: Self = Self {
        move_to_c: true,
        retries: true,
        mirror_loop: true,
        other_deploy: true,
        writes: true,
        power_cuts: true,
        first_copy: false,
    };

    const NONE: Self = Self {
        move_to_c: false,
        retries: false,
        mirror_loop: false,
        other_deploy: false,
        writes: false,
        power_cuts: false,
        first_copy: false,
    };
}

#[derive(Clone, Copy, Debug)]
struct VolumeFence {
    world: World,
    unsafe_: Unsafe,
}

/// One Move's progress.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Run {
    phase: Phase,
    /// The Move was run again after A was fenced for its destination.
    retried_after_fence: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    a: Node,
    b: Node,
    c: Node,
    to_b: Run,
    to_c: Run,
    /// The Move holding A's plugin mutation lock between the stamp and the rename.
    fencing: Option<Move>,
    /// Every write a client was told was kept.
    acked: u8,
    two_writers: bool,
    lost_acked_write: bool,
    /// A fence for one Server was refused because A is fenced for the other.
    other_refused: bool,
    /// A Deploy started A's Container while another Server was off.
    started_past_silence: bool,
    /// A Deploy's first copy on C was refused while another Server was off.
    first_copy_refused: bool,
}

impl State {
    const fn node(&self, server: Server) -> Node {
        match server {
            Server::A => self.a,
            Server::B => self.b,
            Server::C => self.c,
        }
    }

    fn node_mut(&mut self, server: Server) -> &mut Node {
        match server {
            Server::A => &mut self.a,
            Server::B => &mut self.b,
            Server::C => &mut self.c,
        }
    }

    fn another_is_off(&self, server: Server) -> bool {
        [Server::A, Server::B, Server::C]
            .into_iter()
            .any(|other| other != server && self.node(other).powered_off)
    }

    const fn run(&self, run: Move) -> Run {
        match run {
            Move::ToB => self.to_b,
            Move::ToC => self.to_c,
        }
    }

    fn run_mut(&mut self, run: Move) -> &mut Run {
        match run {
            Move::ToB => &mut self.to_b,
            Move::ToC => &mut self.to_c,
        }
    }

    const fn phase(&self, run: Move) -> Phase {
        self.run(run).phase
    }

    fn set_phase(&mut self, run: Move, phase: Phase) {
        self.run_mut(run).phase = phase;
    }

    fn judge(&mut self) {
        let serving = [self.a, self.b, self.c]
            .into_iter()
            .filter(|node| node.serves());
        let mut count = 0;
        for node in serving {
            count += 1;
            if node.dataset.writes() & self.acked != self.acked {
                self.lost_acked_write = true;
            }
        }
        if count > 1 {
            self.two_writers = true;
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// A client writes on `server` and is told the write is kept.
    Write(Server),
    /// The Mirror loop pulls into `server`'s Mirror from A.
    MirrorPull(Server),
    StopA(Move),
    /// `Fence { to }` reaches A: refused, answered from the fence already made, or stamped.
    Fence(Move),
    /// A renames the root it stamped for the Move into `<pool>/ployz-fenced/`, whether or
    /// not the Move is still there to hear it.
    Rename(Move),
    /// The Move hears its fence call fail: A lost power or dropped the request before the
    /// rename, so A is still the root.
    FenceLost(Move),
    /// A drops a fence whose caller went away before the rename.
    Abandon(Move),
    /// The final pull from A's fenced copy into the destination's Mirror.
    FinalPull(Move),
    Land(Move),
    StartDestination(Move),
    Die(Move),
    Retry(Move),
    /// Another deploy starts A's Container, as a restart does.
    OtherStartsA,
    /// A Deploy mounts the Volume on C, which holds nothing.
    FirstCopyOnC,
    OtherStopsA,
    PowerCut(Server),
    Boot(Server),
    /// An operator renames B's Mirror into a root and starts it.
    OperatorPromotes,
    /// An operator renames A's fenced copy back into a root and starts it.
    OperatorUnfencesA,
}

impl VolumeFence {
    /// `admit_plain_mounts` on `server`: whether a Server that is off refuses the mount.
    fn waits_for_silent(&self, state: &State, server: Server) -> bool {
        needs_every_answer(state.node(server).dataset.initial_root())
            && !self.unsafe_.first_copy_past_silence
            && state.another_is_off(server)
    }

    fn move_actions(&self, state: &State, run: Move, actions: &mut Vec<Action>) {
        let a = state.a;
        let to = state.node(run.to());
        let phase = state.phase(run);
        match phase {
            Phase::Start if !a.powered_off => actions.push(Action::StopA(run)),
            Phase::Stopped if self.unsafe_.lands_without_fence => {
                if !a.powered_off && !to.powered_off {
                    actions.push(Action::FinalPull(run));
                }
            }
            Phase::Stopped if !a.powered_off && state.fencing.is_none() => {
                actions.push(Action::Fence(run));
            }
            Phase::Stamped if state.fencing != Some(run) => actions.push(Action::FenceLost(run)),
            Phase::Fenced if !a.powered_off && !to.powered_off => {
                actions.push(Action::FinalPull(run));
            }
            Phase::Pulled { .. } if !to.powered_off => actions.push(Action::Land(run)),
            Phase::Landed if !to.powered_off => actions.push(Action::StartDestination(run)),
            Phase::Died | Phase::Failed if self.world.retries => actions.push(Action::Retry(run)),
            Phase::Start
            | Phase::Stopped
            | Phase::Stamped
            | Phase::Fenced
            | Phase::Pulled { .. }
            | Phase::Landed
            | Phase::Done
            | Phase::Died
            | Phase::Failed => {}
        }
        if self.world.retries && !matches!(phase, Phase::Done | Phase::Died | Phase::Failed) {
            actions.push(Action::Die(run));
        }
        if state.fencing == Some(run) && !a.powered_off {
            actions.push(Action::Rename(run));
            if phase != Phase::Stamped {
                actions.push(Action::Abandon(run));
            }
        }
    }

    fn fence(&self, next: &mut State, run: Move) {
        let to = run.to();
        match next.a.dataset {
            Dataset::Root { .. } if next.a.container == Container::Running => {
                // The plugin refuses under its lock while a Container runs (`Busy`): A is
                // still the root, and the Move's compensation leaves A serving.
                next.set_phase(run, Phase::Failed);
            }
            Dataset::Root { .. } => {
                next.fencing = Some(run);
                next.set_phase(run, Phase::Stamped);
            }
            Dataset::Fenced { fenced_for, .. }
                if fenced_for == Some(to) || self.unsafe_.fence_names_no_destination =>
            {
                next.set_phase(run, Phase::Fenced);
            }
            Dataset::Fenced { .. } => {
                next.other_refused = true;
                next.set_phase(run, Phase::Failed);
            }
            Dataset::Mirror { .. } | Dataset::Nothing => next.set_phase(run, Phase::Failed),
        }
    }
}

impl Model for VolumeFence {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let elsewhere = Node {
            dataset: if self.world.first_copy {
                Dataset::Nothing
            } else {
                Dataset::Mirror { writes: FIRST }
            },
            container: Container::Absent,
            powered_off: false,
        };
        let start = Run {
            phase: Phase::Start,
            retried_after_fence: false,
        };
        vec![State {
            a: Node {
                dataset: Dataset::Root { writes: FIRST },
                container: Container::Running,
                powered_off: false,
            },
            b: elsewhere,
            c: elsewhere,
            to_b: start,
            to_c: start,
            fencing: None,
            acked: FIRST,
            two_writers: false,
            lost_acked_write: false,
            other_refused: false,
            started_past_silence: false,
            first_copy_refused: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.two_writers || state.lost_acked_write {
            return;
        }
        for server in [Server::A, Server::B, Server::C] {
            let node = state.node(server);
            if self.world.writes
                && node.serves()
                && matches!(node.dataset, Dataset::Root { .. })
                && state.acked & written_on(server) == 0
            {
                actions.push(Action::Write(server));
            }
            if self.world.mirror_loop
                && server != Server::A
                && !node.powered_off
                && !state.a.powered_off
                && matches!(node.dataset, Dataset::Mirror { .. })
                && state.a.dataset.sends().is_some()
            {
                actions.push(Action::MirrorPull(server));
            }
            if node.powered_off {
                if server != Server::A || !self.unsafe_.a_lost_for_good {
                    actions.push(Action::Boot(server));
                }
            } else if self.world.power_cuts {
                actions.push(Action::PowerCut(server));
            }
        }
        for run in Move::ALL {
            if run == Move::ToB || self.world.move_to_c {
                self.move_actions(state, run, actions);
            }
        }
        let a = state.a;
        // Docker mounts through the plugin under the lock a fence holds, so no start lands
        // between the fence's check for a running Container and its rename.
        if self.world.other_deploy
            && !a.powered_off
            && matches!(a.dataset, Dataset::Root { .. })
            && state.fencing.is_none()
        {
            match a.container {
                Container::Stopped if !self.waits_for_silent(state, Server::A) => {
                    actions.push(Action::OtherStartsA);
                }
                Container::Stopped => {}
                Container::Running => actions.push(Action::OtherStopsA),
                Container::RestartOnBoot | Container::Absent => {}
            }
        }
        if self.world.first_copy && !state.c.powered_off && state.c.dataset == Dataset::Nothing {
            actions.push(Action::FirstCopyOnC);
        }
        if self.unsafe_.promotes_mirror_while_a_off
            && a.powered_off
            && matches!(a.dataset, Dataset::Root { .. })
        {
            let b = state.b;
            if !b.powered_off && matches!(b.dataset, Dataset::Mirror { .. }) {
                actions.push(Action::OperatorPromotes);
            }
        }
        if self.unsafe_.unfences_a && !a.powered_off && matches!(a.dataset, Dataset::Fenced { .. })
        {
            actions.push(Action::OperatorUnfencesA);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Write(server) => {
                let node = next.node_mut(server);
                if let Dataset::Root { writes } = &mut node.dataset {
                    *writes |= written_on(server);
                    next.acked |= written_on(server);
                }
            }
            Action::MirrorPull(server) => {
                let writes = next.a.dataset.sends()?;
                next.node_mut(server).dataset = Dataset::Mirror { writes };
            }
            Action::StopA(run) => {
                if matches!(next.a.container, Container::Running) {
                    next.a.container = Container::Stopped;
                }
                next.set_phase(run, Phase::Stopped);
            }
            Action::Fence(run) => self.fence(&mut next, run),
            Action::Rename(run) => {
                let Dataset::Root { writes } = next.a.dataset else {
                    return None;
                };
                next.a.dataset = Dataset::Fenced {
                    writes,
                    fenced_for: Some(run.to()),
                };
                next.fencing = None;
                if next.phase(run) == Phase::Stamped {
                    next.set_phase(run, Phase::Fenced);
                }
            }
            // The Move ends without restarting A: it can't tell whether the rename ran.
            Action::FenceLost(run) => next.set_phase(run, Phase::Failed),
            Action::Abandon(_) => next.fencing = None,
            Action::FinalPull(run) => {
                let to = run.to();
                match next.node(to).dataset {
                    // A retry after the landing: `catch_up` sees the destination writing.
                    Dataset::Root { .. } => next.set_phase(run, Phase::Landed),
                    Dataset::Mirror { .. } => {
                        let Some(point) = next.a.dataset.sends() else {
                            next.set_phase(run, Phase::Failed);
                            return Some(next);
                        };
                        next.node_mut(to).dataset = Dataset::Mirror { writes: point };
                        next.set_phase(run, Phase::Pulled { point });
                    }
                    Dataset::Fenced { .. } | Dataset::Nothing => {
                        next.set_phase(run, Phase::Failed);
                    }
                }
            }
            Action::Land(run) => {
                let Phase::Pulled { point } = next.phase(run) else {
                    return None;
                };
                let node = next.node_mut(run.to());
                match node.dataset {
                    Dataset::Mirror { writes } if writes == point => {
                        node.dataset = Dataset::Root { writes };
                        next.set_phase(run, Phase::Landed);
                    }
                    Dataset::Root { .. } => next.set_phase(run, Phase::Landed),
                    Dataset::Mirror { .. } | Dataset::Fenced { .. } | Dataset::Nothing => {
                        next.set_phase(run, Phase::Failed);
                    }
                }
            }
            Action::StartDestination(run) => {
                let node = next.node_mut(run.to());
                if matches!(node.dataset, Dataset::Root { .. }) {
                    node.container = Container::Running;
                    next.set_phase(run, Phase::Done);
                } else {
                    next.set_phase(run, Phase::Failed);
                }
            }
            Action::Die(run) => next.set_phase(run, Phase::Died),
            Action::Retry(run) => {
                if matches!(next.a.dataset, Dataset::Fenced { fenced_for, .. } if fenced_for == Some(run.to()))
                {
                    next.run_mut(run).retried_after_fence = true;
                }
                next.set_phase(run, Phase::Start);
            }
            Action::OtherStartsA => {
                if matches!(next.a.dataset, Dataset::Root { .. }) {
                    next.a.container = Container::Running;
                    next.started_past_silence |= state.another_is_off(Server::A);
                }
            }
            Action::FirstCopyOnC => {
                let a_answers_that_it_holds_the_volume = !state.a.powered_off;
                if a_answers_that_it_holds_the_volume {
                    return None;
                }
                if self.waits_for_silent(state, Server::C) {
                    next.first_copy_refused = true;
                    return Some(next);
                }
                next.c.dataset = Dataset::Root { writes: 0 };
                next.c.container = Container::Running;
            }
            Action::OtherStopsA => next.a.container = Container::Stopped,
            Action::PowerCut(server) => {
                if server == Server::A {
                    next.fencing = None;
                }
                let node = next.node_mut(server);
                node.powered_off = true;
                if node.container == Container::Running {
                    node.container = Container::RestartOnBoot;
                }
            }
            Action::Boot(server) => {
                let node = next.node_mut(server);
                node.powered_off = false;
                if node.container == Container::RestartOnBoot {
                    if matches!(node.dataset, Dataset::Root { .. }) {
                        node.container = Container::Running;
                    } else {
                        // A fenced copy has no mountpoint, and the plugin refuses to make a
                        // fresh root under its name.
                        node.container = Container::Stopped;
                    }
                }
            }
            Action::OperatorPromotes => {
                let Dataset::Mirror { writes } = next.b.dataset else {
                    return None;
                };
                next.b.dataset = Dataset::Root { writes };
                next.b.container = Container::Running;
            }
            Action::OperatorUnfencesA => {
                let Dataset::Fenced { writes, .. } = next.a.dataset else {
                    return None;
                };
                next.a.dataset = Dataset::Root { writes };
                next.a.container = Container::Running;
            }
        }
        next.judge();
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always("no TwoWriters", |_, state: &State| !state.two_writers),
            Property::always("no LostAckedWrite", |_, state: &State| {
                !state.lost_acked_write
            }),
            Property::sometimes(
                "a Deploy starts the writer while another Server is off",
                |_, state: &State| state.started_past_silence,
            ),
        ];
        if self.world.first_copy {
            properties.push(Property::sometimes(
                "a first copy is refused while another Server is off",
                |_, state: &State| state.first_copy_refused,
            ));
            return properties;
        }
        properties.extend([
            Property::sometimes(
                "a Move finishes and its destination takes a write",
                |_, state: &State| {
                    [Server::B, Server::C].into_iter().any(|server| {
                        let node = state.node(server);
                        node.serves() && state.acked & written_on(server) != 0
                    })
                },
            ),
            Property::sometimes(
                "a fence for the other Server is refused",
                |_, state: &State| state.other_refused,
            ),
            Property::sometimes(
                "a retry after the fence finishes the Move",
                |_, state: &State| {
                    Move::ALL.into_iter().any(|run| {
                        state.run(run).retried_after_fence && state.phase(run) == Phase::Done
                    })
                },
            ),
        ]);
        properties
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortest(world: World, unsafe_: Unsafe, property: &'static str) -> String {
        let checker = VolumeFence { world, unsafe_ }
            .checker()
            .threads(1)
            .spawn_bfs()
            .join();
        let path = checker
            .discovery(property)
            .unwrap_or_else(|| panic!("{unsafe_:?} must break {property}"));
        let steps = path
            .into_actions()
            .iter()
            .enumerate()
            .map(|(index, action)| format!("  {}. {action:?}", index + 1))
            .collect::<Vec<_>>()
            .join("\n");
        println!("{property} broken through {unsafe_:?} in {world:?}:\n{steps}");
        steps
    }

    #[test]
    fn two_moves_retries_restarts_and_power_cuts_never_make_two_writers_or_lose_a_write() {
        let checker = VolumeFence {
            world: World::ALL,
            unsafe_: Unsafe::default(),
        }
        .checker()
        .threads(1)
        .spawn_bfs()
        .join();
        checker.assert_properties();
        println!(
            "volume_fence: {} unique states, no TwoWriters, no LostAckedWrite, every witness reached",
            checker.unique_state_count()
        );
    }

    const FIRST_COPY: World = World {
        other_deploy: true,
        writes: true,
        power_cuts: true,
        first_copy: true,
        ..World::NONE
    };

    #[test]
    fn a_first_copy_waits_for_a_server_that_is_off_and_the_writer_does_not() {
        VolumeFence {
            world: FIRST_COPY,
            unsafe_: Unsafe::default(),
        }
        .checker()
        .threads(1)
        .spawn_bfs()
        .join()
        .assert_properties();
    }

    #[test]
    fn a_first_copy_made_past_a_silent_server_runs_without_the_writes() {
        let steps = shortest(
            FIRST_COPY,
            Unsafe {
                first_copy_past_silence: true,
                ..Unsafe::default()
            },
            "no LostAckedWrite",
        );
        assert!(
            steps.contains("PowerCut(A)") && steps.contains("FirstCopyOnC"),
            "{steps}"
        );
    }

    #[test]
    fn a_landing_without_a_fence_makes_two_writers() {
        let steps = shortest(
            World {
                other_deploy: true,
                ..World::NONE
            },
            Unsafe {
                lands_without_fence: true,
                ..Unsafe::default()
            },
            "no TwoWriters",
        );
        assert!(!steps.contains("Fence"), "{steps}");
    }

    #[test]
    fn a_fence_that_answers_any_move_makes_two_writers() {
        shortest(
            World {
                move_to_c: true,
                ..World::NONE
            },
            Unsafe {
                fence_names_no_destination: true,
                ..Unsafe::default()
            },
            "no TwoWriters",
        );
    }

    #[test]
    fn promoting_a_mirror_by_hand_while_unfenced_a_is_off_makes_two_writers_once_a_boots() {
        let steps = shortest(
            World {
                power_cuts: true,
                ..World::NONE
            },
            Unsafe {
                promotes_mirror_while_a_off: true,
                ..Unsafe::default()
            },
            "no TwoWriters",
        );
        assert!(steps.contains("Boot(A)"), "{steps}");
    }

    #[test]
    fn unfencing_a_by_hand_after_the_landing_makes_two_writers() {
        let steps = shortest(
            World::NONE,
            Unsafe {
                unfences_a: true,
                ..Unsafe::default()
            },
            "no TwoWriters",
        );
        assert!(steps.contains("OperatorUnfencesA"), "{steps}");
    }

    #[test]
    fn promoting_a_stale_mirror_by_hand_after_a_is_lost_for_good_loses_a_write() {
        let steps = shortest(
            World {
                writes: true,
                power_cuts: true,
                ..World::NONE
            },
            Unsafe {
                promotes_mirror_while_a_off: true,
                a_lost_for_good: true,
                ..Unsafe::default()
            },
            "no LostAckedWrite",
        );
        assert!(steps.contains("Write(A)"), "{steps}");
    }
}
