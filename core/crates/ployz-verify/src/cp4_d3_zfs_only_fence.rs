//! Checkpoint 4 prototype D3: "A ZFS property or rename is the only fence."
//!
//! Models D3's exact move protocol (`hand_over.rs`, `ployzd-core/mirror.rs`,
//! `ployzd-volplugin/mirror.rs`, and `docker_restarts = true` in `docker/create.rs`):
//! - Each server holds its dataset in `Volumes` (`<pool>/ployz/<vol>`, rw, mountable),
//!   `Fenced` (`<pool>/ployz-fenced/<vol>`, ro, `canmount=off`, `mountpoint=none`),
//!   `Mirror(writes)` (`<pool>/ployz-mirror/<vol>/fs`, ro), or `Absent`.
//! - Each server's Docker container is `Running`, `Stopped`, `RestartOnBoot` (was `Running`
//!   when `PowerCut` hit, so `RestartPolicy::UnlessStopped` restarts it on `Reboot` iff its
//!   dataset is in `Volumes`), or `Absent`.
//! - Explores 1 or 2 callers, `PowerCut`/`Reboot`, and operator manual `zfs rename` recovery
//!   to find shortest counterexamples for every distinct `TwoWriters` and `LostAckedWrite`
//!   failure, and proves both invariants hold under D3's one-sentence user rule.

use stateright::{Checker, Model, Property};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Server {
    A,
    B,
    C,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum CallerId {
    First,
    Second,
}

/// ZFS dataset state for the volume on one server.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Dataset {
    /// `<pool>/ployz/<vol>`: `readonly=off`, mountable by Docker.
    Volumes {
        writes: u8,
    },
    /// `<pool>/ployz-fenced/<vol>`: `readonly=on`, `canmount=off`, `mountpoint=none`.
    /// Unmountable by Docker even across reboots.
    Fenced {
        writes: u8,
    },
    /// `<pool>/ployz-mirror/<vol>/fs`: `readonly=on`, holds last pulled snapshot bitmask.
    Mirror {
        writes: u8,
    },
    Absent,
}

impl Dataset {
    const fn is_volumes(self) -> bool {
        matches!(self, Self::Volumes { .. })
    }

    const fn is_fenced(self) -> bool {
        matches!(self, Self::Fenced { .. })
    }

    const fn writes(self) -> u8 {
        match self {
            Self::Volumes { writes } | Self::Fenced { writes } | Self::Mirror { writes } => writes,
            Self::Absent => 0,
        }
    }
}

/// Docker container state on one server (`docker_restarts = true`, `unless-stopped`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Container {
    Running,
    Stopped,
    /// Was running when a power cut hit; Docker `unless-stopped` auto-restarts it on reboot
    /// if and only if the dataset is still in `Volumes` (not `Fenced`).
    RestartOnBoot,
    Absent,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Node {
    dataset: Dataset,
    container: Container,
    powered_off: bool,
}

/// Progress of one move caller (`hand_over.rs`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum CallerPhase {
    Init,
    /// Step 2 done: source A container stopped.
    StoppedA,
    /// Step 3 done: quiesced snapshot `point` pulled to target's mirror.
    Pulled {
        point: u8,
    },
    /// Step 4 done: source A confirmed fenced (`ployz-fenced/`).
    FencedA {
        point: u8,
    },
    /// Step 5 done: target's mirror renamed into `ployz/`.
    Landed,
    /// Step 6 done: signed container started on target.
    Done,
    /// Caller crashed mid-move (e.g. CLI killed or network lost).
    Crashed,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Caller {
    target: Server,
    phase: CallerPhase,
}

#[derive(Clone, Copy, Debug)]
struct D3Model {
    /// Enable a second concurrent caller moving A -> C alongside Caller 1 moving A -> B.
    two_callers: bool,
    /// Allow Caller 2 to perform a concurrent deploy/restart+stop on A while Caller 1 moves.
    concurrent_restart_a: bool,
    /// Allow power cuts and reboots on A and B.
    power_cuts: bool,
    /// Allow A to reboot after a power cut (`false` models permanent loss of A).
    allow_reboot_a: bool,
    /// Allow Caller 1 to crash after fencing A (to test safe manual recovery).
    caller_crash_after_fence: bool,
    /// Allow operator to manually `zfs rename` B's mirror into `Volumes` while A is powered off
    /// (assumed dead) but still unfenced (`Volumes` + `RestartOnBoot`).
    allow_unsafe_manual_promote_b_while_a_off: bool,
    /// Allow operator to manually unfence A (`Fenced` -> `Volumes`) while B holds the volume.
    allow_unsafe_manual_unfence_a: bool,
    /// Allow operator to manually promote B's mirror after A powers off with newer writes.
    allow_stale_failover_b: bool,
    /// Allow safe operator recovery: if Caller 1 crashed with A confirmed `Fenced` and B's mirror
    /// holds all writes from A, operator manually finishes `zfs rename` on B and starts B.
    allow_safe_recovery_after_fence: bool,
    /// Allow an extra client write `w2` on A (bit 1) before move completes.
    allow_write_w2_on_a: bool,
    /// Allow a client write `w3` on B (bit 2) after B starts.
    allow_write_w3_on_b: bool,
}

impl D3Model {
    /// Model obeying D3's one-sentence user rule:
    /// 1 caller, arbitrary power cuts/reboots (with `docker_restarts = true`), caller crashes
    /// with safe operator recovery only after A is confirmed fenced.
    const fn under_user_rule() -> Self {
        Self {
            two_callers: false,
            concurrent_restart_a: false,
            power_cuts: true,
            allow_reboot_a: true,
            caller_crash_after_fence: true,
            allow_unsafe_manual_promote_b_while_a_off: false,
            allow_unsafe_manual_unfence_a: false,
            allow_stale_failover_b: false,
            allow_safe_recovery_after_fence: true,
            allow_write_w2_on_a: true,
            allow_write_w3_on_b: true,
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    a: Node,
    b: Node,
    c: Node,
    first: Caller,
    second: Caller,
    /// Bitmask of all client writes acknowledged to callers (bit 0 = initial w1, bit 1 = w2, bit 2 = w3).
    acked_writes: u8,
    /// True if two servers ever ran concurrently.
    two_writers: bool,
    /// True if any running writer ever lacked an acknowledged write.
    lost_acked_write: bool,
    /// Witness flag: reboot on fenced A blocked Docker auto-restart.
    fenced_reboot_blocked_start: bool,
    /// Witness flag: safe operator recovery finished move on B.
    safe_recovery_done: bool,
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

    const fn caller(&self, id: CallerId) -> Caller {
        match id {
            CallerId::First => self.first,
            CallerId::Second => self.second,
        }
    }

    fn caller_mut(&mut self, id: CallerId) -> &mut Caller {
        match id {
            CallerId::First => &mut self.first,
            CallerId::Second => &mut self.second,
        }
    }

    fn running_count(&self) -> usize {
        [self.a, self.b, self.c]
            .into_iter()
            .filter(|node| !node.powered_off && node.container == Container::Running)
            .count()
    }

    fn update_violations(&mut self) {
        if self.running_count() > 1 {
            self.two_writers = true;
        }
        for node in [self.a, self.b, self.c] {
            if !node.powered_off && node.container == Container::Running {
                let writes = node.dataset.writes();
                if (writes & self.acked_writes) != self.acked_writes {
                    self.lost_acked_write = true;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// Client writes and receives ack on `server` (must be Running on `Volumes`).
    ClientWrite { server: Server, bit: u8 },
    /// Caller: Step 2 - stop container on A.
    CallerStopA(CallerId),
    /// Caller: Step 3 - final pull from A into caller's target mirror.
    CallerFinalPull(CallerId),
    /// Caller: Step 4 - `MirrorAsk::Fence` on A (`zfs rename ployz -> ployz-fenced`, idempotent).
    CallerFenceA(CallerId),
    /// Caller: Step 5 - `MirrorAsk::Land` on target (`zfs rename ployz-mirror -> ployz`).
    CallerLandTarget(CallerId),
    /// Caller: Step 6 - start signed container on target.
    CallerStartTarget(CallerId),
    /// First caller crashes after fencing A.
    CallerCrashAfterFence,
    /// Second caller restarts A's container (still in `Volumes`) while Caller 1 is mid-move.
    Caller2StartA,
    /// Second caller stops A's container.
    Caller2StopA,
    /// Sudden power cut on `server`.
    PowerCut(Server),
    /// Server boots back up; Docker `unless-stopped` restarts container iff dataset is in `Volumes`.
    Reboot(Server),
    /// Operator manually runs `zfs rename <pool>/ployz-mirror/<old>/fs <pool>/ployz/<new>` on B and starts B.
    OperatorManualPromoteB,
    /// Operator manually unfences A (`zfs rename <pool>/ployz-fenced/<old> <pool>/ployz/<old>`) and starts A.
    OperatorManualUnfenceA,
    /// Operator safely finishes a crashed move on B after confirming A is `Fenced` and B has A's data.
    OperatorSafeFinishB,
}

impl Model for D3Model {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let initial_w1 = 0b001;
        vec![State {
            a: Node {
                dataset: Dataset::Volumes { writes: initial_w1 },
                container: Container::Running,
                powered_off: false,
            },
            b: Node {
                dataset: Dataset::Mirror { writes: initial_w1 },
                container: Container::Absent,
                powered_off: false,
            },
            c: Node {
                dataset: if self.two_callers {
                    Dataset::Mirror { writes: initial_w1 }
                } else {
                    Dataset::Absent
                },
                container: Container::Absent,
                powered_off: false,
            },
            first: Caller {
                target: Server::B,
                phase: CallerPhase::Init,
            },
            second: Caller {
                target: Server::C,
                phase: CallerPhase::Init,
            },
            acked_writes: initial_w1,
            two_writers: false,
            lost_acked_write: false,
            fenced_reboot_blocked_start: false,
            safe_recovery_done: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        // Stop expanding once a safety violation is witnessed so BFS stays minimal.
        if state.two_writers || state.lost_acked_write {
            return;
        }

        let a = state.a;
        let b = state.b;

        // Client acked writes on A (bit 1) or B (bit 2).
        if self.allow_write_w2_on_a
            && !a.powered_off
            && a.container == Container::Running
            && a.dataset.is_volumes()
            && (state.acked_writes & 0b010) == 0
        {
            actions.push(Action::ClientWrite {
                server: Server::A,
                bit: 0b010,
            });
        }
        if self.allow_write_w3_on_b
            && !b.powered_off
            && b.container == Container::Running
            && b.dataset.is_volumes()
            && (state.acked_writes & 0b100) == 0
        {
            actions.push(Action::ClientWrite {
                server: Server::B,
                bit: 0b100,
            });
        }

        // Caller steps (1 caller, or 2 concurrent callers moving A -> B and A -> C).
        let caller_ids: &[CallerId] = if self.two_callers {
            &[CallerId::First, CallerId::Second]
        } else {
            &[CallerId::First]
        };
        for &id in caller_ids {
            let caller = state.caller(id);
            let target = state.node(caller.target);
            match caller.phase {
                CallerPhase::Init => {
                    if !a.powered_off
                        && matches!(a.container, Container::Running | Container::Stopped)
                    {
                        actions.push(Action::CallerStopA(id));
                    }
                }
                CallerPhase::StoppedA => {
                    if !a.powered_off
                        && !target.powered_off
                        && a.dataset.is_volumes()
                        && matches!(target.dataset, Dataset::Mirror { .. })
                    {
                        actions.push(Action::CallerFinalPull(id));
                    }
                }
                CallerPhase::Pulled { .. } => {
                    // `MirrorAsk::Fence` on A: requires A up, no active container on A, and A
                    // is either `Volumes` (performs `zfs rename`) or ALREADY `Fenced` (idempotent!).
                    if !a.powered_off
                        && a.container != Container::Running
                        && (a.dataset.is_volumes() || a.dataset.is_fenced())
                    {
                        actions.push(Action::CallerFenceA(id));
                    }
                }
                CallerPhase::FencedA { point } => {
                    if !target.powered_off
                        && matches!(target.dataset, Dataset::Mirror { writes } if writes == point)
                    {
                        actions.push(Action::CallerLandTarget(id));
                    }
                    if id == CallerId::First && self.caller_crash_after_fence {
                        actions.push(Action::CallerCrashAfterFence);
                    }
                }
                CallerPhase::Landed => {
                    if !target.powered_off && target.dataset.is_volumes() {
                        actions.push(Action::CallerStartTarget(id));
                    }
                }
                CallerPhase::Done | CallerPhase::Crashed => {}
            }
        }

        // Second caller concurrently starting/stopping A while A is still in `Volumes`.
        if self.concurrent_restart_a && !a.powered_off && a.dataset.is_volumes() {
            if a.container == Container::Stopped {
                actions.push(Action::Caller2StartA);
            } else if a.container == Container::Running {
                actions.push(Action::Caller2StopA);
            }
        }

        // Power cuts and reboots on A and B.
        if self.power_cuts {
            for server in [Server::A, Server::B] {
                let node = state.node(server);
                if !node.powered_off {
                    actions.push(Action::PowerCut(server));
                } else if server != Server::A || self.allow_reboot_a {
                    actions.push(Action::Reboot(server));
                }
            }
        }

        // Operator manual `zfs rename` actions.
        if self.allow_unsafe_manual_promote_b_while_a_off
            && a.powered_off
            && !a.dataset.is_fenced()
            && !b.powered_off
            && matches!(b.dataset, Dataset::Mirror { .. })
        {
            actions.push(Action::OperatorManualPromoteB);
        }

        if self.allow_stale_failover_b
            && a.powered_off
            && !b.powered_off
            && matches!(b.dataset, Dataset::Mirror { .. })
        {
            actions.push(Action::OperatorManualPromoteB);
        }

        if self.allow_unsafe_manual_unfence_a && !a.powered_off && a.dataset.is_fenced() {
            actions.push(Action::OperatorManualUnfenceA);
        }

        if self.allow_safe_recovery_after_fence
            && state.first.phase == CallerPhase::Crashed
            && a.dataset.is_fenced()
            && !b.powered_off
            && matches!(b.dataset, Dataset::Mirror { writes } if writes == a.dataset.writes())
        {
            actions.push(Action::OperatorSafeFinishB);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::ClientWrite { server, bit } => {
                let node = next.node_mut(server);
                if let Dataset::Volumes { writes } = &mut node.dataset {
                    *writes |= bit;
                    next.acked_writes |= bit;
                }
            }
            Action::CallerStopA(id) => {
                next.a.container = Container::Stopped;
                next.caller_mut(id).phase = CallerPhase::StoppedA;
            }
            Action::CallerFinalPull(id) => {
                let writes = next.a.dataset.writes();
                let target = next.caller(id).target;
                next.node_mut(target).dataset = Dataset::Mirror { writes };
                next.caller_mut(id).phase = CallerPhase::Pulled { point: writes };
            }
            Action::CallerFenceA(id) => {
                if let Dataset::Volumes { writes } = next.a.dataset {
                    next.a.dataset = Dataset::Fenced { writes };
                }
                if let CallerPhase::Pulled { point } = next.caller(id).phase {
                    next.caller_mut(id).phase = CallerPhase::FencedA { point };
                }
            }
            Action::CallerLandTarget(id) => {
                let target = next.caller(id).target;
                let node = next.node_mut(target);
                if let Dataset::Mirror { writes } = node.dataset {
                    node.dataset = Dataset::Volumes { writes };
                    next.caller_mut(id).phase = CallerPhase::Landed;
                }
            }
            Action::CallerStartTarget(id) => {
                let target = next.caller(id).target;
                next.node_mut(target).container = Container::Running;
                next.caller_mut(id).phase = CallerPhase::Done;
            }
            Action::CallerCrashAfterFence => {
                next.first.phase = CallerPhase::Crashed;
            }
            Action::Caller2StartA => {
                next.a.container = Container::Running;
            }
            Action::Caller2StopA => {
                next.a.container = Container::Stopped;
            }
            Action::PowerCut(server) => {
                let node = next.node_mut(server);
                node.powered_off = true;
                if node.container == Container::Running {
                    // `docker_restarts = true` (`unless-stopped`): Docker remembers the container
                    // was running and will try to restart it on boot.
                    node.container = Container::RestartOnBoot;
                }
            }
            Action::Reboot(server) => {
                let node = next.node_mut(server);
                node.powered_off = false;
                if server == Server::A && node.dataset.is_fenced() {
                    // `<pool>/ployz-fenced/<vol>` has `readonly=on, canmount=off, mountpoint=none`
                    // so Docker cannot mount or restart A on boot even with `docker_restarts = true`.
                    node.container = Container::Stopped;
                    next.fenced_reboot_blocked_start = true;
                } else if node.container == Container::RestartOnBoot {
                    if node.dataset.is_volumes() {
                        node.container = Container::Running;
                    } else {
                        node.container = Container::Stopped;
                    }
                }
            }
            Action::OperatorManualPromoteB => {
                if let Dataset::Mirror { writes } = next.b.dataset {
                    next.b.dataset = Dataset::Volumes { writes };
                    next.b.container = Container::Running;
                }
            }
            Action::OperatorManualUnfenceA => {
                if let Dataset::Fenced { writes } = next.a.dataset {
                    next.a.dataset = Dataset::Volumes { writes };
                    next.a.container = Container::Running;
                }
            }
            Action::OperatorSafeFinishB => {
                if let Dataset::Mirror { writes } = next.b.dataset {
                    next.b.dataset = Dataset::Volumes { writes };
                    next.b.container = Container::Running;
                    next.safe_recovery_done = true;
                }
            }
        }
        next.update_violations();
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut props = vec![
            Property::always("no TwoWriters", |_, state: &State| !state.two_writers),
            Property::always("no LostAckedWrite", |_, state: &State| {
                !state.lost_acked_write
            }),
        ];
        if self.allow_safe_recovery_after_fence {
            props.push(Property::sometimes(
                "move completes on B and commits w3",
                |_, state: &State| {
                    state.b.dataset.is_volumes()
                        && state.b.container == Container::Running
                        && (state.acked_writes & 0b100) != 0
                },
            ));
            props.push(Property::sometimes(
                "reboot on fenced A cannot restart container",
                |_, state: &State| state.fenced_reboot_blocked_start,
            ));
            props.push(Property::sometimes(
                "safe operator recovery finishes move after caller crash",
                |_, state: &State| state.safe_recovery_done,
            ));
        }
        props
    }
}

fn format_path(path: stateright::Path<State, Action>) -> String {
    let actions = path.into_actions();
    actions
        .iter()
        .enumerate()
        .map(|(i, action)| format!("  {}. {action:?}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cp4_d3_holds_under_one_sentence_rule() {
        let model = D3Model::under_user_rule();
        let checker = model.checker().threads(1).spawn_bfs().join();
        checker.assert_properties();
        println!(
            "PASS cp4_d3_holds_under_one_sentence_rule: explored {} unique states; no TwoWriters, no LostAckedWrite; all 3 liveness/recovery witnesses reached.",
            checker.unique_state_count()
        );
    }

    #[test]
    fn cp4_d3_counterexample_1_two_callers_idempotent_fence_two_writers() {
        let model = D3Model {
            two_callers: true,
            concurrent_restart_a: false,
            power_cuts: false,
            allow_reboot_a: false,
            caller_crash_after_fence: false,
            allow_unsafe_manual_promote_b_while_a_off: false,
            allow_unsafe_manual_unfence_a: false,
            allow_stale_failover_b: false,
            allow_safe_recovery_after_fence: false,
            allow_write_w2_on_a: false,
            allow_write_w3_on_b: false,
        };
        let checker = model.checker().threads(1).spawn_bfs().join();
        let path = checker
            .discovery("no TwoWriters")
            .expect("CE1: two callers moving A->B and A->C must break TwoWriters");
        println!(
            "CE1 (TwoWriters, 2 callers, 0 power cuts, 0 manual renames - idempotent Fence A allows both B and C to land and start):\n{}",
            format_path(path)
        );
    }

    #[test]
    fn cp4_d3_counterexample_2_two_callers_write_between_final_pull_and_fence_lost_acked_write() {
        let model = D3Model {
            two_callers: false,
            concurrent_restart_a: true,
            power_cuts: false,
            allow_reboot_a: false,
            caller_crash_after_fence: false,
            allow_unsafe_manual_promote_b_while_a_off: false,
            allow_unsafe_manual_unfence_a: false,
            allow_stale_failover_b: false,
            allow_safe_recovery_after_fence: false,
            allow_write_w2_on_a: true,
            allow_write_w3_on_b: false,
        };
        let checker = model.checker().threads(1).spawn_bfs().join();
        let path = checker
            .discovery("no LostAckedWrite")
            .expect("CE2: Caller 2 start+write+stop on A between FinalPull and Fence A must break LostAckedWrite");
        println!(
            "CE2 (LostAckedWrite, 2 callers, 0 power cuts, 0 manual renames - A restarted, wrote w2, stopped between FinalPull and Fence A):\n{}",
            format_path(path)
        );
    }

    #[test]
    fn cp4_d3_counterexample_3_power_cut_and_manual_promote_b_while_a_unfenced_two_writers() {
        let model = D3Model {
            two_callers: false,
            concurrent_restart_a: false,
            power_cuts: true,
            allow_reboot_a: true,
            caller_crash_after_fence: false,
            allow_unsafe_manual_promote_b_while_a_off: true,
            allow_unsafe_manual_unfence_a: false,
            allow_stale_failover_b: false,
            allow_safe_recovery_after_fence: false,
            allow_write_w2_on_a: false,
            allow_write_w3_on_b: false,
        };
        let checker = model.checker().threads(1).spawn_bfs().join();
        let path = checker.discovery("no TwoWriters").expect(
            "CE3: manual promote of B while A is off/unfenced then A reboots must break TwoWriters",
        );
        println!(
            "CE3 (TwoWriters, 1 caller + PowerCut/Reboot + Operator manual zfs rename of B while A unfenced):\n{}",
            format_path(path)
        );
    }

    #[test]
    fn cp4_d3_counterexample_4_manual_unfence_a_after_b_lands_two_writers() {
        let model = D3Model {
            two_callers: false,
            concurrent_restart_a: false,
            power_cuts: false,
            allow_reboot_a: false,
            caller_crash_after_fence: false,
            allow_unsafe_manual_promote_b_while_a_off: false,
            allow_unsafe_manual_unfence_a: true,
            allow_stale_failover_b: false,
            allow_safe_recovery_after_fence: false,
            allow_write_w2_on_a: false,
            allow_write_w3_on_b: false,
        };
        let checker = model.checker().threads(1).spawn_bfs().join();
        let path = checker
            .discovery("no TwoWriters")
            .expect("CE4: manual unfence of A after B landed must break TwoWriters");
        println!(
            "CE4 (TwoWriters, 1 caller + Operator manual unfence zfs rename on A after B landed):\n{}",
            format_path(path)
        );
    }

    #[test]
    fn cp4_d3_counterexample_5_stale_mirror_manual_failover_lost_acked_write() {
        let model = D3Model {
            two_callers: false,
            concurrent_restart_a: false,
            power_cuts: true,
            allow_reboot_a: false,
            caller_crash_after_fence: false,
            allow_unsafe_manual_promote_b_while_a_off: false,
            allow_unsafe_manual_unfence_a: false,
            allow_stale_failover_b: true,
            allow_safe_recovery_after_fence: false,
            allow_write_w2_on_a: true,
            allow_write_w3_on_b: false,
        };
        let checker = model.checker().threads(1).spawn_bfs().join();
        let path = checker.discovery("no LostAckedWrite").expect(
            "CE5: manual failover to stale mirror on B after A power-cut must break LostAckedWrite",
        );
        println!(
            "CE5 (LostAckedWrite, 1 caller + PowerCut on A after w2 + Operator manual failover to stale mirror on B):\n{}",
            format_path(path)
        );
    }
}
