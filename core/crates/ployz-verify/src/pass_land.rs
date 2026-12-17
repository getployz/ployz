//! A Service Move's Baton and the ZFS handoff of the copies it leaves behind, on Servers B, C
//! and D. B holds the Baton on Volume V with a writable root at point P. C holds a Mirror of
//! P that a Mirror start this Cluster stamped made. Cloud's Move run passes the Baton from B
//! to C (`hand_pass`, baton/hand.rs) naming V2, the Volume the move mints, at P. C takes it
//! with the receipt and lands its Mirror as V2's root (`hand_take`, then the plugin's
//! `mirror_land`), which Docker hides until a Create registers it (`ployz:promote`). Cloud
//! may instead go back: C passes number 2 back to B naming V at P, and B takes it with that
//! receipt, unfencing its root. Each request may be sent again at any time, its answer
//! lost. A Server can crash between the steps of a request, and its boot ends a Passing
//! record with `failed_steps`. Apart from the Baton, a Server's roots depart (`freeze_root`,
//! departure.rs), a reset seals them and loses the daemon's Baton records, D pulls any
//! Server's copy, and a Writer want on any Server goes through the daemon's Baton fence
//! (`baton_promote_turn`) and then the plugin's `promote_gate`, asking the source's
//! `handoff` when the slot was pulled.
//!
//! The model is the code at d204455054, where `departure_owns` takes only `readonly`:
//!
//! - a pass fences every root of the Volumes it gives that `roots_of` finds, a landed root
//!   Docker never registered included;
//! - `hand_take` holds the records lock through its landing, so no pass ends between its
//!   Held record and the landing;
//! - a pass begins only when `unfenced` finds a copy it can leave read-only for each Volume
//!   it gives, read from what is here as `slots_in` reads it;
//! - `freeze_root` claims a departure point only for a writable root.
//!
//! The decisions are the real ones: `begin_pass`, `end_pass`, `failed_steps`, `leaving`,
//! `take` and `unfenced` in ployz-decide's baton.rs, and `handoff`, `promote_gate` and
//! `departure_owns` in its volume_handoff.rs. The daemon's `naming` (docker/baton_gate.rs)
//! is restated here, since ployz-verify cannot depend on ployzd-core.
//!
//! The properties: at most one Server holds a writable root of the data; no root a Server's
//! Baton passed on is writable there; and no Server grants a point its Baton passed on, or
//! promotes it on its own word.
//!
//! Out of scope: Containers starting on C, so a landed root stays unregistered (a pass back
//! of a started holder is in `baton_mesh`), writes that move a root past P, a second take in
//! flight beside a landing, a crash between a take's unfence and its Held record, a cut
//! (`ployz:cut`) or a promote that crashed before `make_writable`, busy and unreadable
//! answers, Mirrors at another point or with no stamp, and Cloud passing anything but this
//! Move's two passes.
//!
//! `unfenced`'s `Here::Parked` clause is never the deciding check here, and production
//! never reaches it either. A parked slot of V2 on C needs V2's root, which only
//! `mirror_land` makes, and it makes it from the one stamped Mirror of V at P, which it
//! renames into that root, marks with V2's origin and whose slot it destroys. Any later
//! Mirror of V that B pulls to C, however Cloud asks for it, gets a new point
//! from `mirror_point`, which snapshots B's root again, so its stamp never names P.

use std::{fmt::Write as _, net::Ipv6Addr};

use ployz_core::{
    MachineId, ManagementAddress, SnapshotGuid,
    baton::{Held, Ids, Mount, Number, Pass, Proof, Receipt, Record, To},
};
use ployz_decide::{
    baton::{
        Begin, Here, Steps, Take, TakeRefused, begin_pass, end_pass, failed_steps, leaving, take,
        unfenced,
    },
    volume_handoff::{
        Handed, HandoffAnswer, HandoffFacts, HandoffRefusal, PromoteGate, departure_owns, handoff,
        promote_gate,
    },
};
use serde::{Deserialize, Serialize};
use stateright::{Model, Property};

use crate::harness::{Coverage, Variant, everywhere, sometimes};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Server {
    B,
    C,
    D,
}

const SERVERS: [Server; 3] = [Server::B, Server::C, Server::D];

impl Server {
    const fn index(self) -> usize {
        self as usize
    }
}

/// V is B's Volume; V2 the one the Move mints on C, continuing it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Vol {
    V,
    V2,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Run {
    R0,
    Move,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Ployz {}

impl Ids for Ployz {
    type Machine = Server;
    type Volume = Vol;
    type Point = u8;
    type Container = ();
    type Run = Run;
    type Branch = ();
    type Service = ();
}

/// The point B's root holds when the Move passes it.
const P: u8 = 1;

/// One Server's copy of the data, as its plugin holds it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Copy {
    None,
    /// A whole slot a pull filled from `from`, holding `at`, with `ployz:mirror-home`. C's
    /// is the Mirror start's, stamped by this Cluster at `at`. D's are plain pulls, and D
    /// never passes, so no pass reads them.
    Mirror {
        at: u8,
        from: Server,
    },
    Root {
        at: u8,
        writable: bool,
        /// `ployz:promote` is set: a landing or promote made it, and no Create registered it.
        unregistered: bool,
        pulled_from: Option<Server>,
    },
    /// A slot a departure parked: `own` when its marks name `newest` as this Server's.
    Parked {
        newest: u8,
        own: bool,
        handed: Option<(u8, Server)>,
        pulled_from: Option<Server>,
    },
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Host {
    record: Option<Record<Ployz>>,
    copy: Copy,
    /// `hand_pass` wrote Passing and has yet to fence and end it, holding the records
    /// lock: `Some(true)` when it found this Server's root to fence.
    passing: Option<bool>,
    /// `hand_take` wrote Held and has yet to land its Mirror.
    landing: bool,
    /// History: this Server's Baton passed its copy's data on, and no take brought it back.
    released: bool,
}

/// Branches the run took, for the coverage rows.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
struct Seen {
    stale_take: bool,
    own_recovery: bool,
    third_granted: bool,
    third_refused_passed: bool,
    self_refused_passed: bool,
    pass_ended_on_boot: bool,
    landed_unclaimed: bool,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct State {
    hosts: [Host; 3],
    /// The receipts Cloud got, for C (number 1) and for B (number 2). A lost answer is
    /// had again by sending the pass again, which answers from disk.
    to_c: Option<Receipt<Ployz>>,
    to_b: Option<Receipt<Ployz>>,
    next_point: u8,
    crashes: u8,
    departures: u8,
    resets: u8,
    /// History: a Server granted, or promoted on its own word, a point its Baton passed on.
    breach: Option<Server>,
    seen: Seen,
}

impl State {
    fn host(&self, server: Server) -> &Host {
        self.hosts.get(server.index()).expect("a Server")
    }

    fn host_mut(&mut self, server: Server) -> &mut Host {
        self.hosts.get_mut(server.index()).expect("a Server")
    }

    fn writable(&self) -> impl Iterator<Item = Server> + '_ {
        SERVERS
            .into_iter()
            .filter(|server| matches!(self.host(*server).copy, Copy::Root { writable: true, .. }))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Action {
    /// Cloud's pass arrives: B's forward pass of number 1, or C's pass back of number 2.
    Pass(Server),
    /// The pass fences the roots it found and ends.
    PassEnd(Server),
    /// Cloud's take arrives with the receipt for this Server.
    Take(Server),
    /// The take lands its Mirror.
    Land(Server),
    Crash(Server),
    Demote(Server),
    /// The Server seals its roots, installs afresh and loses its Baton records.
    Reset(Server),
    /// D pulls this Server's copy.
    Pull(Server),
    /// A Writer want: a Deploy or a person's restore makes this Server's copy the writer.
    Writer(Server),
}

/// One seam put back as it was, each a red control.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    /// `hand_take` drops the records lock before its landing.
    LandAfterLock,
    /// A pass ends without asking `unfenced`.
    NoUnfenced,
    /// `departure_owns` at 7bfb6d7dce: a read-only root still owns its point while
    /// `ployz:promote` is set.
    UnregisteredOwns,
    /// Every departure claims its point, read-only or not.
    ClaimsEvery,
}

/// What `assert_omissions` takes out to show a row is reached no other way.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Cut {
    Landing,
    PassBack,
    Departure,
    Pull,
    Crash,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct PassLand {
    variant: Variant<Mutation>,
    max_crashes: u8,
    max_departures: u8,
    max_resets: u8,
    cut: Option<Cut>,
}

const ONE_WRITER: &str = "at most one Server holds a writable root of the data";
const PASSED_STAYS_FENCED: &str = "no root a Server's Baton passed on is writable on that Server";
const PASSED_NEVER_HANDED: &str =
    "no Server grants a point its Baton passed on, or promotes it on its own word";

const BACK_BEFORE_LANDING: &str =
    "a pass back before the landing returns the Baton and B writes again";
const BACK_AFTER_LANDING: &str =
    "a pass back after the landing returns the Baton with C's landed root read-only";
const RESENT_TAKE_STALE: &str = "a take sent again after the pass back is refused as stale";
const OWN_RECOVERY: &str = "a writer that departed is promoted again on its own word";
const THIRD_GRANTED: &str = "a third Server takes over a departed writer's point";
const THIRD_REFUSED: &str = "a third Server's ask for a point a Baton passed on is refused";
const SELF_REFUSED: &str = "a former holder's Writer want on the data it passed on is refused";
const PASS_ENDED_ON_BOOT: &str = "a boot ends a pass a crash cut, and the Server keeps the Baton";
const LANDED_UNCLAIMED: &str =
    "a landed root Docker never registered departs after the pass back claiming no point";

const COVERAGE: &[Coverage<PassLand, Cut>] = &[
    Coverage {
        name: BACK_BEFORE_LANDING,
        on: everywhere,
        omit: Some(Cut::PassBack),
        reached: |_, state| {
            matches!(state.host(Server::B).record, Some(Record::Held(ref held)) if held.number == Number(3))
                && matches!(
                    state.host(Server::B).copy,
                    Copy::Root { writable: true, .. }
                )
                && matches!(state.host(Server::C).copy, Copy::Mirror { .. })
                && matches!(state.host(Server::C).record, Some(Record::Passed(_)))
        },
    },
    Coverage {
        name: BACK_AFTER_LANDING,
        on: everywhere,
        omit: Some(Cut::Landing),
        reached: |_, state| {
            matches!(state.host(Server::B).record, Some(Record::Held(ref held)) if held.number == Number(3))
                && matches!(
                    state.host(Server::B).copy,
                    Copy::Root { writable: true, .. }
                )
                && matches!(
                    state.host(Server::C).copy,
                    Copy::Root {
                        writable: false,
                        ..
                    }
                )
        },
    },
    Coverage {
        name: RESENT_TAKE_STALE,
        on: everywhere,
        omit: Some(Cut::PassBack),
        reached: |_, state| state.seen.stale_take,
    },
    Coverage {
        name: OWN_RECOVERY,
        on: everywhere,
        omit: Some(Cut::Departure),
        reached: |_, state| state.seen.own_recovery,
    },
    Coverage {
        name: THIRD_GRANTED,
        on: everywhere,
        omit: Some(Cut::Pull),
        reached: |_, state| state.seen.third_granted,
    },
    Coverage {
        name: THIRD_REFUSED,
        on: everywhere,
        omit: Some(Cut::Departure),
        reached: |_, state| state.seen.third_refused_passed,
    },
    Coverage {
        name: SELF_REFUSED,
        on: everywhere,
        omit: None,
        reached: |_, state| state.seen.self_refused_passed,
    },
    Coverage {
        name: PASS_ENDED_ON_BOOT,
        on: everywhere,
        omit: Some(Cut::Crash),
        reached: |_, state| state.seen.pass_ended_on_boot,
    },
    Coverage {
        name: LANDED_UNCLAIMED,
        on: everywhere,
        omit: Some(Cut::Landing),
        reached: |_, state| state.seen.landed_unclaimed,
    },
];

impl PassLand {
    const fn new(variant: Variant<Mutation>) -> Self {
        Self {
            variant,
            max_crashes: 1,
            max_departures: 2,
            max_resets: 1,
            cut: None,
        }
    }

    fn has(&self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn cuts(&self, cut: Cut) -> bool {
        self.cut == Some(cut)
    }

    const fn volume(server: Server) -> Vol {
        match server {
            Server::B => Vol::V,
            Server::C | Server::D => Vol::V2,
        }
    }

    /// The pass Cloud's Move run sends to `server`, and whether it is the way back.
    fn pass_of(server: Server) -> Option<(Pass<Ployz>, bool)> {
        let (number, to, volume, back) = match server {
            Server::B => (Number(1), Server::C, Vol::V2, false),
            Server::C => (Number(2), Server::B, Vol::V, true),
            Server::D => return None,
        };
        Some((
            Pass {
                number,
                to: To::Machine(to),
                run: Run::Move,
                volumes: vec![Mount {
                    volume,
                    point: Some(P),
                }],
                signed: false,
            },
            back,
        ))
    }

    /// `roots_of` in baton.rs, which reads every root here, Docker hidden or not: whether it
    /// finds this Server's root of a Volume in `volumes`.
    fn finds(host: &Host, server: Server, volumes: &[Mount<Ployz>]) -> bool {
        matches!(host.copy, Copy::Root { .. })
            && volumes
                .iter()
                .any(|mount| mount.volume == Self::volume(server))
    }

    /// What `hand_pass` reads here: the roots `roots_of` finds, then `slots_in`'s slots.
    fn here(host: &Host, server: Server, volumes: &[Mount<Ployz>]) -> Vec<Here<Ployz>> {
        if Self::finds(host, server, volumes) {
            return vec![Here::Root(Self::volume(server))];
        }
        match host.copy {
            Copy::Mirror { at, from } => vec![Here::Mirror {
                volume: Self::volume(from),
                point: at,
            }],
            Copy::Parked { .. } => vec![Here::Parked(Self::volume(server))],
            Copy::None | Copy::Root { .. } => Vec::new(),
        }
    }

    /// Whether a request may begin while another runs: a pass holds the records lock to its
    /// end, and a take holds it through its landing.
    fn may_begin(&self, host: &Host) -> bool {
        host.passing.is_none() && (!host.landing || self.has(Mutation::LandAfterLock))
    }

    fn pass(&self, state: &mut State, server: Server) {
        let Some((pass, back)) = Self::pass_of(server) else {
            return;
        };
        let host = state.host(server);
        let Ok(Begin::Passing(mut passing)) = begin_pass(host.record.as_ref(), &pass) else {
            return;
        };
        let found = Self::finds(host, server, &passing.held.volumes);
        if !back {
            // The point check: the root this pass leaves holds P, unwritten since.
            let at_p = matches!(host.copy, Copy::Root { at: P, .. });
            if !passing.held.started.is_empty() || !found || !at_p {
                return;
            }
            passing.pass.signed = true;
        }
        let here = Self::here(host, server, &passing.held.volumes);
        if !self.has(Mutation::NoUnfenced) && unfenced(&passing, &here).is_some() {
            return;
        }
        let fence = found && leaving(&passing).contains(&Self::volume(server));
        let host = state.host_mut(server);
        host.record = Some(Record::Passing(passing));
        host.passing = Some(fence);
    }

    fn pass_end(state: &mut State, server: Server) {
        let host = state.host_mut(server);
        let fence = host.passing.take() == Some(true);
        let Some(Record::Passing(passing)) = host.record.clone() else {
            return;
        };
        // `set_readonly` on the name the pass found fails once a departure took that root.
        let steps = match &mut host.copy {
            Copy::Root { writable, .. } if fence => {
                *writable = false;
                Steps::Done { newest: Vec::new() }
            }
            Copy::None | Copy::Mirror { .. } | Copy::Parked { .. } if fence => {
                Steps::Failed { stopped: true }
            }
            Copy::None | Copy::Mirror { .. } | Copy::Root { .. } | Copy::Parked { .. } => {
                Steps::Done { newest: Vec::new() }
            }
        };
        let ended = end_pass(&passing, &steps);
        if let Record::Passed(passed) = &ended {
            host.released = true;
            let receipt = passed.receipt();
            match server {
                Server::B => state.to_c = receipt,
                Server::C => state.to_b = receipt,
                Server::D => {}
            }
        }
        state.host_mut(server).record = Some(ended);
    }

    fn take(&self, state: &mut State, server: Server) {
        let receipt = match server {
            Server::B => state.to_b.clone(),
            Server::C => state.to_c.clone(),
            Server::D => None,
        };
        let Some(receipt) = receipt else { return };
        let lands = receipt.signed && server == Server::C;
        let here: Vec<Mount<Ployz>> = if lands {
            Vec::new()
        } else {
            receipt.volumes.clone()
        };
        let host = state.host(server);
        let asked = Take {
            proof: Proof::Receipt(receipt.clone()),
            run: receipt.run,
            me: server,
            service: None,
        };
        match take(host.record.as_ref(), &asked) {
            Ok(held) => {
                let unfence = Self::finds(host, server, &here);
                let host = state.host_mut(server);
                if unfence && let Copy::Root { writable, .. } = &mut host.copy {
                    *writable = true;
                }
                host.record = Some(Record::Held(held));
                host.released = false;
            }
            Err(TakeRefused::Holds { .. })
                if host
                    .record
                    .as_ref()
                    .and_then(Record::held)
                    .is_some_and(|held| {
                        held.number == receipt.number.next() && held.owner == receipt.run
                    }) => {}
            Err(TakeRefused::Stale) => {
                state.seen.stale_take = true;
                return;
            }
            Err(_) => return,
        }
        if lands && !self.cuts(Cut::Landing) {
            state.host_mut(server).landing = true;
        }
    }

    /// `mirror_land`: an existing root of the point is made writable again; a Mirror slot
    /// of it is renamed to the root, writable, with `ployz:promote` set by `land`.
    fn land(state: &mut State, server: Server) {
        let host = state.host_mut(server);
        host.landing = false;
        host.copy = match host.copy {
            Copy::Root {
                at: P,
                unregistered,
                pulled_from,
                ..
            } => Copy::Root {
                at: P,
                writable: true,
                unregistered,
                pulled_from,
            },
            Copy::Mirror { at: P, from } => Copy::Root {
                at: P,
                writable: true,
                unregistered: true,
                pulled_from: Some(from),
            },
            other
            @ (Copy::None | Copy::Mirror { .. } | Copy::Root { .. } | Copy::Parked { .. }) => other,
        };
    }

    fn crash(state: &mut State, server: Server) {
        state.crashes += 1;
        let host = state.host_mut(server);
        host.passing = None;
        host.landing = false;
        if let Some(Record::Passing(passing)) = &host.record {
            host.record = Some(end_pass(passing, &failed_steps(passing, true)));
            state.seen.pass_ended_on_boot = true;
        }
    }

    /// `freeze_root`: the root's departure snapshot becomes the slot's newest point.
    fn depart(&self, state: &mut State, server: Server) {
        let Copy::Root {
            writable,
            unregistered,
            pulled_from,
            ..
        } = state.host(server).copy
        else {
            return;
        };
        let own = if self.has(Mutation::ClaimsEvery) {
            true
        } else if self.has(Mutation::UnregisteredOwns) {
            writable || unregistered
        } else {
            departure_owns(!writable)
        };
        if unregistered && !own && state.host(server).released {
            state.seen.landed_unclaimed = true;
        }
        let newest = state.next_point;
        state.next_point += 1;
        state.departures += 1;
        state.host_mut(server).copy = Copy::Parked {
            newest,
            own,
            handed: None,
            pulled_from,
        };
    }

    /// `naming` in docker/baton_gate.rs, then `baton_promote_turn`'s refusal.
    fn fenced_by_record(host: &Host, server: Server) -> bool {
        let volume = Self::volume(server);
        let Some(record) = &host.record else {
            return false;
        };
        let (named, gave): (&[Mount<Ployz>], &[Vol]) = match record {
            Record::Held(held) => (&held.volumes, &[]),
            Record::Passing(passing) => (&passing.held.volumes, &[]),
            Record::Passed(passed) => (&passed.volumes, &passed.gave),
        };
        let names = named.iter().any(|mount| mount.volume == volume) || gave.contains(&volume);
        names && record.held().is_none()
    }

    fn writer(state: &mut State, server: Server) {
        let host = state.host(server).clone();
        if Self::fenced_by_record(&host, server) {
            if host.released {
                state.seen.self_refused_passed = true;
            }
            return;
        }
        let (at, gate, pulled_from) = match host.copy {
            Copy::None | Copy::Root { writable: true, .. } => return,
            Copy::Root {
                writable: false, ..
            } => {
                if host.released {
                    state.breach.get_or_insert(server);
                }
                if let Copy::Root { writable, .. } = &mut state.host_mut(server).copy {
                    *writable = true;
                }
                return;
            }
            Copy::Mirror { at, from } => (
                at,
                promote_gate(guid(at), false, None, Some(address(from))),
                Some(from),
            ),
            Copy::Parked {
                newest,
                own,
                handed,
                pulled_from,
            } => (
                newest,
                promote_gate(
                    guid(newest),
                    own,
                    handed.map(handed_mark).as_ref(),
                    pulled_from.map(address),
                ),
                pulled_from,
            ),
        };
        // `promote_slot` sets `ployz:promote` on the root it makes.
        let promoted = Copy::Root {
            at,
            writable: true,
            unregistered: true,
            pulled_from,
        };
        match gate {
            PromoteGate::Own => {
                if host.released {
                    state.breach.get_or_insert(server);
                } else {
                    state.seen.own_recovery = true;
                }
                state.host_mut(server).copy = promoted;
            }
            PromoteGate::Ask { from } => {
                let source = machine_at(from);
                let released = state.host(source).released;
                match handoff(&facts(state.host(source)), guid(at), machine_id(server)) {
                    HandoffAnswer::Record(_) | HandoffAnswer::Granted => {
                        if released {
                            state.breach.get_or_insert(source);
                        } else if server == Server::D {
                            state.seen.third_granted = true;
                        }
                        if let Copy::Parked { handed, .. } = &mut state.host_mut(source).copy {
                            *handed = Some((at, server));
                        }
                        state.host_mut(server).copy = promoted;
                    }
                    HandoffAnswer::Refuse(refusal) => {
                        if released && matches!(refusal, HandoffRefusal::NotOwn) {
                            if server == Server::D {
                                state.seen.third_refused_passed = true;
                            } else {
                                state.seen.self_refused_passed = true;
                            }
                        }
                    }
                }
            }
            PromoteGate::Refuse(_) => {
                if host.released {
                    state.seen.self_refused_passed = true;
                }
            }
        }
    }
}

fn facts(host: &Host) -> HandoffFacts {
    let (root, foreign, newest, own, handed) = match host.copy {
        Copy::None => (false, false, None, false, None),
        Copy::Root { .. } => (true, false, None, false, None),
        Copy::Mirror { at, .. } => (false, true, Some(guid(at)), false, None),
        Copy::Parked {
            newest,
            own,
            handed,
            ..
        } => (
            false,
            false,
            Some(guid(newest)),
            own,
            handed.map(handed_mark),
        ),
    };
    HandoffFacts {
        root,
        receiving: false,
        foreign,
        newest,
        own,
        handed,
    }
}

fn guid(point: u8) -> SnapshotGuid {
    SnapshotGuid::new(u64::from(point))
}

fn address(server: Server) -> ManagementAddress {
    ManagementAddress(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, server as u16))
}

fn machine_at(address: ManagementAddress) -> Server {
    let [.., last] = address.0.segments();
    SERVERS
        .into_iter()
        .find(|server| *server as u16 == last)
        .expect("a modelled address")
}

fn machine_id(server: Server) -> MachineId {
    let byte = match server {
        Server::B => "b",
        Server::C => "c",
        Server::D => "d",
    };
    MachineId::parse(byte.repeat(32)).expect("a valid Machine ID")
}

fn handed_mark((at, to): (u8, Server)) -> Handed {
    Handed {
        at: guid(at),
        to: machine_id(to),
    }
}

impl Model for PassLand {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let held = Held {
            number: Number(1),
            branch: None,
            owner: Run::R0,
            volumes: vec![Mount {
                volume: Vol::V,
                point: None,
            }],
            started: Vec::new(),
            skipped: Vec::new(),
            fault: None,
            served: false,
            service: None,
            moved: false,
            never_started: false,
        };
        let host = |record, copy| Host {
            record,
            copy,
            passing: None,
            landing: false,
            released: false,
        };
        vec![State {
            hosts: [
                host(
                    Some(Record::Held(held)),
                    Copy::Root {
                        at: P,
                        writable: true,
                        unregistered: false,
                        pulled_from: None,
                    },
                ),
                host(
                    None,
                    Copy::Mirror {
                        at: P,
                        from: Server::B,
                    },
                ),
                host(None, Copy::None),
            ],
            to_c: None,
            to_b: None,
            next_point: P + 1,
            crashes: 0,
            departures: 0,
            resets: 0,
            breach: None,
            seen: Seen::default(),
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for server in SERVERS {
            let host = state.host(server);
            if server != Server::D && self.may_begin(host) {
                if !(server == Server::C && self.cuts(Cut::PassBack)) {
                    actions.push(Action::Pass(server));
                }
                actions.push(Action::Take(server));
            }
            if host.passing.is_some() {
                actions.push(Action::PassEnd(server));
            }
            if host.landing {
                actions.push(Action::Land(server));
            }
            if state.crashes < self.max_crashes && !self.cuts(Cut::Crash) {
                actions.push(Action::Crash(server));
            }
            let root = matches!(host.copy, Copy::Root { .. });
            if root && state.departures < self.max_departures && !self.cuts(Cut::Departure) {
                actions.push(Action::Demote(server));
                if state.resets < self.max_resets {
                    actions.push(Action::Reset(server));
                }
            }
            if server != Server::D
                && state.host(Server::D).copy == Copy::None
                && !matches!(host.copy, Copy::None)
                && !self.cuts(Cut::Pull)
            {
                actions.push(Action::Pull(server));
            }
            if !matches!(host.copy, Copy::None | Copy::Root { writable: true, .. }) {
                actions.push(Action::Writer(server));
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Pass(server) => self.pass(&mut state, server),
            Action::PassEnd(server) => Self::pass_end(&mut state, server),
            Action::Take(server) => self.take(&mut state, server),
            Action::Land(server) => Self::land(&mut state, server),
            Action::Crash(server) => Self::crash(&mut state, server),
            Action::Demote(server) => self.depart(&mut state, server),
            Action::Reset(server) => {
                self.depart(&mut state, server);
                state.resets += 1;
                let host = state.host_mut(server);
                host.record = None;
                host.passing = None;
                host.landing = false;
            }
            Action::Pull(source) => {
                let at = match state.host(source).copy {
                    Copy::None => return None,
                    Copy::Mirror { at, .. } | Copy::Root { at, .. } => at,
                    Copy::Parked { newest, .. } => newest,
                };
                state.host_mut(Server::D).copy = Copy::Mirror { at, from: source };
            }
            Action::Writer(server) => Self::writer(&mut state, server),
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(ONE_WRITER, |_, state: &State| state.writable().count() <= 1),
            Property::always(PASSED_STAYS_FENCED, |_, state: &State| {
                state.writable().all(|server| !state.host(server).released)
            }),
            Property::always(PASSED_NEVER_HANDED, |_, state: &State| {
                state.breach.is_none()
            }),
        ];
        properties.extend(sometimes(COVERAGE, self));
        properties
    }
}

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut out = String::new();
    for (step, (state, action)) in path.iter().enumerate() {
        let line = SERVERS
            .into_iter()
            .map(|server| {
                let host = state.host(server);
                let record = match &host.record {
                    None => "-".to_owned(),
                    Some(Record::Held(held)) => format!("Held {}", held.number.0),
                    Some(Record::Passing(passing)) => format!("Passing {}", passing.held.number.0),
                    Some(Record::Passed(passed)) => format!("Passed {}", passed.number.0),
                };
                let copy = match host.copy {
                    Copy::None => "none".to_owned(),
                    Copy::Mirror { at, from } => format!("mirror@{at} from {from:?}"),
                    Copy::Root {
                        at,
                        writable,
                        unregistered,
                        ..
                    } => format!(
                        "root@{at} {}{}",
                        if writable { "rw" } else { "ro" },
                        if unregistered { " unregistered" } else { "" }
                    ),
                    Copy::Parked {
                        newest,
                        own,
                        handed,
                        ..
                    } => format!(
                        "parked@{newest}{}{}",
                        if own { " own" } else { "" },
                        handed.map_or(String::new(), |(at, to)| format!(" handed {at}->{to:?}"))
                    ),
                };
                let released = if host.released { " released" } else { "" };
                format!("{server:?}[{record}, {copy}{released}]")
            })
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(out, "  {step:>2}. {line}");
        if let Some(action) = action {
            let _ = writeln!(out, "      -> {action:?}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{
        Narrated, assert_omissions, assert_reached, breaks, check, follow, last, took_action,
    };
    use stateright::Checker;

    impl Narrated for PassLand {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    const SHIPPED: PassLand = PassLand::new(Variant::Shipped);

    const fn mutated(mutation: Mutation) -> PassLand {
        PassLand::new(Variant::Proposed(mutation))
    }

    /// The live run: B passes to C, C takes and lands, C is cut before it answers, Cloud
    /// passes back from C after its boot, and B takes the Baton back.
    const LIVE: [Action; 8] = [
        Action::Pass(Server::B),
        Action::PassEnd(Server::B),
        Action::Take(Server::C),
        Action::Land(Server::C),
        Action::Crash(Server::C),
        Action::Pass(Server::C),
        Action::PassEnd(Server::C),
        Action::Take(Server::B),
    ];

    /// C lands, passes back, and its landed root, still unregistered, departs.
    const LANDED_DEPARTS: [Action; 7] = [
        Action::Pass(Server::B),
        Action::PassEnd(Server::B),
        Action::Take(Server::C),
        Action::Land(Server::C),
        Action::Pass(Server::C),
        Action::PassEnd(Server::C),
        Action::Demote(Server::C),
    ];

    #[test]
    fn every_property_holds_and_every_row_is_reached() {
        let checker = check(SHIPPED);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
        assert_reached(COVERAGE, &SHIPPED, &checker);
        for cut in assert_omissions(COVERAGE, &SHIPPED, |model, cut| PassLand {
            cut: Some(cut),
            ..*model
        }) {
            println!("{cut}");
        }
    }

    #[test]
    fn two_crashes_three_departures_and_two_resets_keep_every_property() {
        let model = PassLand {
            max_crashes: 2,
            max_departures: 3,
            max_resets: 2,
            ..SHIPPED
        };
        let checker = check(model);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn the_live_run_leaves_one_writer() {
        let end = last(&follow(SHIPPED, &LIVE));
        assert_eq!(end.writable().collect::<Vec<_>>(), [Server::B]);
        assert!(matches!(
            end.host(Server::C).copy,
            Copy::Root {
                writable: false,
                unregistered: true,
                ..
            }
        ));
    }

    /// At 7bfb6d7dce `departure_owns` still claims a read-only root while `ployz:promote`
    /// is set, and `mirror_land` sets it on the root it lands. The pass back leaves it set,
    /// so the departure claims C's landed point: D pulls it and C grants it, or a reset
    /// loses C's Passed record and C promotes it on its own word.
    #[test]
    fn a_landed_root_docker_never_registered_claims_no_point_once_passed_back() {
        let third = [Action::Pull(Server::C), Action::Writer(Server::D)];
        let reset = [Action::Reset(Server::C), Action::Writer(Server::C)];
        let mut by_reset = LANDED_DEPARTS.to_vec();
        by_reset.pop();
        by_reset.extend(reset);
        for run in [[LANDED_DEPARTS.as_slice(), &third].concat(), by_reset] {
            let red = last(&follow(mutated(Mutation::UnregisteredOwns), &run));
            assert_eq!(red.breach, Some(Server::C), "{run:?}");
            let shipped = last(&follow(SHIPPED, &run));
            assert_eq!(shipped.breach, None, "{run:?}");
            assert_eq!(shipped.writable().count(), 0, "{run:?}");
        }
        let path = breaks(mutated(Mutation::UnregisteredOwns), PASSED_NEVER_HANDED);
        assert!(took_action(&path, Action::Land(Server::C)));
    }

    #[test]
    fn each_mutation_breaks_a_property() {
        for (mutation, property, through) in [
            (
                Mutation::LandAfterLock,
                PASSED_STAYS_FENCED,
                Action::Land(Server::C),
            ),
            (Mutation::NoUnfenced, ONE_WRITER, Action::Writer(Server::D)),
            (
                Mutation::UnregisteredOwns,
                PASSED_NEVER_HANDED,
                Action::Land(Server::C),
            ),
            (
                Mutation::ClaimsEvery,
                PASSED_NEVER_HANDED,
                Action::Reset(Server::B),
            ),
        ] {
            let path = breaks(mutated(mutation), property);
            assert!(took_action(&path, through), "{mutation:?}");
            if mutation == Mutation::LandAfterLock {
                let at = |action| path.iter().position(|(_, taken)| *taken == Some(action));
                assert!(at(Action::PassEnd(Server::C)) < at(Action::Land(Server::C)));
            }
        }
    }
}
