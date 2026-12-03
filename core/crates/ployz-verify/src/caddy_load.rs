//! The daemon's Caddy watch loop: `watch_caddy` (ployzd/src/ingress.rs) deriving the
//! Ingress Projection each pass, loading it into the Ingress Proxy through Caddy's
//! admin or writing the Caddyfile a starting Caddy reads, and publishing the
//! routed-address claim (`PublishedRoutes.addresses`) that `ployz status` reports and the
//! route acks Deploys and owners read, while Caddy restarts in place, is replaced, stops
//! and starts, applies a load whose answer was lost, and the projection changes.
//!
//! The properties: at rest after a pass that read its inputs, the claim is `None` or
//! names the addresses of what Caddy serves; and after a pass that published its acks,
//! the acks name the copies Caddy dials, or no Caddy runs and the Caddyfile dials them.
//! The harm when they break: status shows every route confirmed while Caddy serves an
//! older config, so a Deploy reads reachable when it is not (DESIGN.md bet 8), and an ack
//! lets an owner stop a copy Caddy still dials.
//!
//! Each watcher step is one statement of `watch_caddy` or of what it calls, in the
//! order the code runs them:
//!
//! - `connect`: the admin, `None` only while Docker shows no running ingress container,
//!   or `Err` (`PassOutcome::Unanswered`);
//! - through the admin, `admin.marker()` and `CaddyLoad::skip` with it, which skips only
//!   while Caddy still runs the last load's marker; without it, the equal-input skip (a `Config` stands for inputs
//!   equal under `serves_as`, which leaves out the trace page's values and the marker),
//!   and `CaddyCertificates::loaded_only` for a file written without the admin;
//! - `apply_caddy`: `write_certificate_files` (`BeforeServing`), `caddy::load`
//!   (`AdminClient::load`: a GET of the marker's ETag and a POST of `/config/` with
//!   `If-Match`, refused, failed short of Caddy, its answer lost, or superseded with 412),
//!   `caddy::write_config` (`AfterServing`, with the Caddyfile replaced or not, since
//!   `atomic_write` syncs the directory after its rename and `write_config` chowns after
//!   that) and `remove_stale_certificate_files` (`AfterServing`);
//! - `CaddyCertificates::find_refused` statement by statement, each load with a fresh
//!   marker, and the `Probe` arms, where `Refused` writes the record and then re-derives
//!   with `continue`;
//! - the `Applied` the pass built and, through the admin, `admin.marker()` again, which
//!   become a `PassOutcome::Loaded` with its `marker_after`, and turn an `Ok` load whose
//!   marker Caddy no longer runs into `Err(Unconfirmed)`; without the admin, `connect`
//!   again after a write, `PassOutcome::CaddyStarted` when Caddy came up;
//! - `CaddyLoad::after`, which reads `marker_after` back into the load, and the record write
//!   (`CaddyLoad::claim`), with the keep rule (`CaddyLoad::refused_by`). The model holds the
//!   real `CaddyLoad` and calls these;
//! - the retry wait, or the acks `publish_route_acks` writes after an `Ok` pass, the
//!   read's `Err` arm that only logs, and the `ChangeWatch` wake (`changes.next()`).
//!
//! Caddy is an actor outside the watcher. It holds its container id, what its process
//! serves and that config's marker, the Caddyfile on disk and its marker, and at most one
//! load whose answer the watcher lost. It restarts in place under the same id (`docker
//! restart`), which the watcher never sees, since the replicated observation carries no
//! start time (#2787); it is replaced by a new container; it stops and starts. A started
//! Caddy serves the Caddyfile and its marker, and drops a load it had not applied. Caddy
//! applies a `/config/` body it read under its config lock without checking that the
//! sender gave up, so a lost load lands at any later step, but only while Caddy's marker
//! still carries the ETag the load's `If-Match` names; a load sent while Caddy's config
//! carried no marker went without `If-Match` and lands whatever Caddy runs. The replicated
//! store changes the projection.
//!
//! "The Caddyfile" here is the config file a starting Caddy reads: `caddy.json`, which
//! `write_config` writes with the same bytes `caddy::load` posted, marker included, or,
//! before the daemon first wrote one, the Caddyfile an older daemon left
//! (`joined_caddy_command` in ployz-core's `domain/ingress.rs`). The initial file `P0`
//! stands for either: with a marker from an earlier run of this daemon, or, under
//! `unmarked`, without one, as an older daemon's file has.
//!
//! A marker is a fresh random `@id`, so the model tells markers apart only by equality: a
//! new one differs from every marker the state holds, and after each step markers are
//! renumbered in order of first appearance, Caddy's running marker first, so `m0` is what
//! Caddy runs whenever it runs one.
//!
//! Bounds: one Machine that takes ingress, one ingress container at a time (X, replaced
//! once by Y), two projections, one pinned certificate, one lost load in flight, Caddy
//! events only while the watcher waits and one per wait, except the one mid-apply
//! restart or start `restarts_mid_apply` allows between `caddy::load` and `write_config`,
//! and a lost load landing, which may happen at any step. Out of scope: `down` and the
//! kept route, other Caddy events during a pass, a load superseded inside `find_refused`,
//! the lag of the replicated observation behind a Caddy event, two pinned certificates,
//! the role turned off, and a Machine with no ingress container.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use ployz_decide::caddy_load::{self as decided, Applied, CaddyFile, Input, Probe, Through};
use stateright::{Model, Property};

use crate::harness::{self, everywhere};

/// The watcher's `CaddyLoad`, over this model's input and claimed addresses.
type Last = decided::CaddyLoad<CaddyInput, Served>;

/// What the pass built from its calls, for `CaddyLoad::after`.
type Pass = decided::PassOutcome<CaddyInput, Served>;

/// The newest local ingress container (`newest_local_ingress`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Container {
    X,
    Y,
}

/// An Ingress Projection as `next_pass` derives it, or the config Caddy rendered from
/// one. `routed_addresses` gives each a different address map, so a claim names the
/// config it was derived from.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Config {
    /// Before the change: one HTTP site, dialing the old copies.
    P0,
    /// After the change: the HTTP site at a new address, dialing the new copies, and an
    /// HTTPS site pinning certificate `c`.
    P1,
    /// `P1` with `c`'s material left out: `without(P1, {c})` in a probe,
    /// `loaded_only(P1)` while `c` is not accepted, `quarantine(P1)` while `c` is
    /// refused. Without material the HTTPS site has no route, so its addresses differ.
    P1WithoutC,
}

impl Config {
    /// `pinned_stem` names `c`: the site has material and an HTTPS route.
    fn pins_c(self) -> bool {
        self == Self::P1
    }

    /// `without(self, {c})`.
    fn without_c(self) -> Self {
        match self {
            Self::P1 => Self::P1WithoutC,
            Self::P0 | Self::P1WithoutC => self,
        }
    }

    /// The copies the config dials on any listener (`route_acks`). A Service's HTTP and
    /// HTTPS sites dial the same copies, so `c`'s material changes no ack.
    fn copies(self) -> Copies {
        match self {
            Self::P0 => Copies::Old,
            Self::P1 | Self::P1WithoutC => Copies::New,
        }
    }
}

/// The copies a route ack names.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Copies {
    Old,
    New,
}

/// What Caddy's process serves, and what a claim says it serves.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Served {
    /// The process is at rest (`serves_nothing`); as a claim, `Some({})`.
    #[default]
    Nothing,
    Config(Config),
}

impl Served {
    fn pins_c(self) -> bool {
        match self {
            Self::Nothing => false,
            Self::Config(config) => config.pins_c(),
        }
    }
}

/// The `@id` one load carries in Caddy's HTTP app (`caddy::Marker`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct Marker(u8);

/// A Caddy event the watcher has had no pass to read.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Event {
    /// `docker restart` under the same container id, while the watcher waited.
    Restarted,
    /// The same, landed between `caddy::load` and `write_config`.
    RestartedMidApply,
    Replaced,
    Stopped,
    Started,
    /// A stopped Caddy started between `connect` and `write_config` without the admin.
    StartedMidApply,
}

/// A `/config/` body Caddy read and has not applied, whose answer the watcher lost.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Pending {
    config: Config,
    marker: Marker,
    /// The config whose ETag its `If-Match` names.
    fence: Option<Running>,
}

/// The config Caddy runs, which its whole-config ETag hashes.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Running {
    serves: Served,
    marker: Option<Marker>,
}

/// The Ingress Proxy, outside the watcher.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Caddy {
    container: Container,
    serves: Served,
    /// The marker of the config Caddy runs, `None` for a config without one.
    marker: Option<Marker>,
    /// The Caddyfile on disk, which a starting Caddy reads.
    caddyfile: Config,
    file_marker: Option<Marker>,
    pending: Option<Pending>,
    /// Restarted, replaced, stopped or started since the watcher last read its
    /// container.
    unseen: Option<Event>,
}

impl Caddy {
    fn running(&self) -> Running {
        Running {
            serves: self.serves,
            marker: self.marker,
        }
    }

    /// The lost load can land now: Caddy runs the config whose ETag the load's `If-Match`
    /// names, or the load names none.
    fn lands(&self) -> bool {
        self.serves != Served::Nothing
            && self
                .pending
                .is_some_and(|pending| pending.fence.is_none_or(|fence| fence == self.running()))
    }

    /// Caddy applies the lost load.
    fn land(&mut self) {
        let Some(pending) = self.pending.take() else {
            unreachable!("nothing to land")
        };
        self.serves = Served::Config(pending.config);
        self.marker = Some(pending.marker);
    }
}

/// `CaddyInput` (ingress.rs). A `Config` stands for inputs equal under `serves_as`, so
/// equal inputs serve as each other whatever their markers.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct CaddyInput {
    projection: Config,
    caddy: Container,
    marker: Marker,
}

impl Input for CaddyInput {
    type Caddy = Container;
    type Marker = Marker;

    fn serves_as(&self, other: &Self) -> bool {
        (self.projection, self.caddy) == (other.projection, other.caddy)
    }

    fn caddy(&self) -> Option<&Container> {
        Some(&self.caddy)
    }

    fn marker(&self) -> &Marker {
        &self.marker
    }
}

/// `CaddyCertificates` for the one stem `c`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Default)]
struct Certificates {
    accepted_c: bool,
    refused_c: bool,
}

/// What `apply_caddy` returned, as `Applied` is built from it.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Outcome {
    /// `apply_caddy` returned Ok.
    Applied,
    /// `ApplyError::BeforeServing` with Caddy still serving what it had.
    BeforeServing,
    /// `ApplyError::BeforeServing(Http | Superseded)`: Caddy may serve the load, its last
    /// one or another.
    MayHaveLanded,
    /// `ApplyError::AfterServing`: Caddy serves the new config, and the Caddyfile or
    /// the stale certificate files may not match it.
    AfterServing(CaddyFile),
}

/// How a pass ended, as the coverage rows name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// Through the admin, the marker names the last load and `skip` holds.
    Cached,
    /// The equal-input skip without the admin.
    Skipped,
    /// A pass without the admin that wrote the Caddyfile, which claims only `Some({})`
    /// for a stopped Caddy.
    Written,
    /// A write without the admin failed.
    WriteFailed,
    /// A write without the admin landed while a Caddy started.
    CaddyStarted,
    /// `connect` failed, or the marker read before the load did.
    Unanswered,
    /// A pass through the admin.
    Loaded(Applied),
}

impl End {
    /// `action` took the watcher to its record write with `pass`.
    fn of(action: Action, pass: &Pass) -> Self {
        match pass {
            Pass::Written { .. } if action == Action::Same => Self::Skipped,
            Pass::Cached { .. } => Self::Cached,
            Pass::Written { .. } => Self::Written,
            Pass::WriteFailed => Self::WriteFailed,
            Pass::CaddyStarted => Self::CaddyStarted,
            Pass::Unanswered => Self::Unanswered,
            Pass::Loaded { applied, .. } => Self::Loaded(*applied),
        }
    }
}

/// Where the watcher is in `watch_caddy`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Pc {
    /// `ingress.rs` `watch_caddy`: `changes.next()` on its `ChangeWatch`, which debounces a
    /// change in the container, certificate, Machine or signed Service subscription and
    /// reopens a failed one in place, or `wait_before_retry` after a failed pass. Caddy
    /// and the store act here.
    Wait,
    /// `ingress.rs` `watch_caddy`: the top of the pass loop, `replicated.containers()`
    /// and `certificate_state()`, reached from the wait or from `derives_again`'s
    /// `continue`.
    Read,
    /// `ingress.rs` `watch_caddy`: `connect().await` (`caddy.rs` `run`'s closure:
    /// `AdminClient::connect_if_available`, then `LocalDocker::runs_ingress_proxy`).
    Connect,
    /// `ingress.rs` `watch_caddy`: `admin.marker()` (`caddy.rs` `AdminClient::marker`)
    /// and `load.skip(&input, Through::Admin { live })`.
    Marker,
    /// `ingress.rs` `watch_caddy`: `load.skip(&input, Through::File)` without the admin.
    Same,
    /// `ingress.rs` `apply_caddy`: `write_certificate_files`.
    WriteCertificates { admin: bool },
    /// `ingress.rs` `apply_caddy`: `caddy::load` (`caddy.rs` `load`), which posts the
    /// rendered JSON with the pass's marker to the admin when it has one and only renders
    /// without.
    Load { admin: bool },
    /// `ingress.rs` `apply_caddy`: `caddy::write_config` (`caddy.rs`
    /// `write_config`, `filesystem.rs` `atomic_write`).
    WriteCaddyfile { admin: bool },
    /// `ingress.rs` `apply_caddy`: `remove_stale_certificate_files`.
    RemoveStale { admin: bool },
    /// `ingress.rs` `CaddyCertificates::find_refused`: `admin.loaded_certificates()`,
    /// then the suspects.
    ProbeLoaded,
    /// `ingress.rs` `find_refused`: `caddy::load(&without(projection, &excluded), ..)`.
    ProbeWithout,
    /// `ingress.rs` `find_refused`: the candidate with `c` back in, loaded twice on an
    /// admin error.
    ProbeCandidate,
    /// `ingress.rs` `watch_caddy`: the `Applied` match.
    Settle {
        applied: Outcome,
        /// Through the admin, what `find_refused` left (`Unchanged` when no probe
        /// ran); `None` without the admin, which has no probe.
        probe: Option<Probe>,
    },
    /// `ingress.rs` `watch_caddy`: `connect()` after a write without the admin, `Ok(None)`
    /// for `PassOutcome::Written` and anything else for `PassOutcome::CaddyStarted`.
    Reconnect,
    /// `ingress.rs` `watch_caddy`: `admin.marker().await.ok().flatten()`, the
    /// `marker_after` that completes `PassOutcome::Loaded`.
    ReadAfter { applied: Applied, ok: bool },
    /// `ingress.rs` `watch_caddy`: `load.after(pass)`, the record write
    /// (`route_publishes.send_if_modified`), then the `continue`, the retry wait, or
    /// `publish_route_acks` and `changes.next()`.
    Record {
        pass: Pass,
        /// `result` is `Ok`.
        ok: bool,
    },
}

/// `apply_caddy` returned `applied` with no probe.
fn settle(admin: bool, applied: Outcome) -> Pc {
    Pc::Settle {
        applied,
        probe: admin.then_some(Probe::Unchanged),
    }
}

/// The input a `CaddyLoad` holds.
fn input_of(load: &mut Last) -> Option<&mut CaddyInput> {
    match load {
        decided::CaddyLoad::Written { input }
        | decided::CaddyLoad::Loaded { input, .. }
        | decided::CaddyLoad::Served { input, .. } => Some(input),
        decided::CaddyLoad::Unapplied => None,
    }
}

/// The input a `PassOutcome` carries.
fn passed(pass: &mut Pass, visit: &mut impl FnMut(&mut Marker)) {
    match pass {
        Pass::Written { input } => visit(&mut input.marker),
        Pass::Loaded {
            input,
            marker_after,
            ..
        } => {
            visit(&mut input.marker);
            if let Some(marker) = marker_after {
                visit(marker);
            }
        }
        Pass::Cached { .. } | Pass::WriteFailed | Pass::CaddyStarted | Pass::Unanswered => {}
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct State {
    caddy: Caddy,
    /// What `next_pass` derives before `quarantine`.
    projection: Config,
    pc: Pc,
    /// What the watcher's last pass left Caddy serving, carried to the next.
    load: Last,
    certificates: Certificates,
    /// `PublishedRoutes.addresses`.
    addresses: Option<Served>,
    /// The marker of this pass's input, `Marker::fresh()` once it read its inputs.
    marker: Option<Marker>,
    /// The route acks the last `Ok` pass published.
    acks: Option<Copies>,
    /// The last pass ended `Ok` and published its acks.
    published: bool,
    /// The marker read after an `Ok` load found Caddy running another one.
    unconfirmed: bool,
    /// The action that led here, so a `sometimes` can name the call or event it
    /// covers.
    last: Option<Action>,
}

impl State {
    /// `projection = certificates.quarantine(projection)`: the projection the pass holds.
    fn derived(&self) -> Config {
        if self.projection.pins_c() && self.certificates.refused_c {
            self.projection.without_c()
        } else {
            self.projection
        }
    }

    /// `serves_nothing`: the Machine takes ingress and its ingress container is at
    /// rest.
    fn no_caddy(&self) -> bool {
        self.caddy.serves == Served::Nothing
    }

    /// `routed_addresses(&projection, &routes)`.
    fn addresses(&self) -> Served {
        Served::Config(self.derived())
    }

    /// What `apply_caddy` applies: the projection with the admin, `loaded_only` of it
    /// without.
    fn applying(&self, admin: bool) -> Config {
        let projection = self.derived();
        if admin || self.certificates.accepted_c {
            projection
        } else {
            projection.without_c()
        }
    }

    fn input(&self) -> CaddyInput {
        CaddyInput {
            projection: self.derived(),
            caddy: self.caddy.container,
            marker: self.marker.expect("a pass that read its inputs"),
        }
    }

    /// The Caddy whose admin confirmed the claim.
    fn recorded_by(&self) -> Option<Container> {
        match &self.load {
            decided::CaddyLoad::Loaded { input, .. } | decided::CaddyLoad::Served { input, .. } => {
                Some(input.caddy)
            }
            decided::CaddyLoad::Unapplied | decided::CaddyLoad::Written { .. } => None,
        }
    }

    /// How the pass that took the watcher to its record write ended.
    fn ends(&self) -> Option<End> {
        let Pc::Record { pass, .. } = self.pc else {
            return None;
        };
        Some(End::of(self.last?, &pass))
    }

    /// The watcher waits after a pass that read its inputs, in the retry sleep or the
    /// debounce wait. Caddy events the watcher has not had a pass to read are not its
    /// to answer for.
    fn at_rest(&self) -> bool {
        self.pc == Pc::Wait && self.caddy.unseen.is_none()
    }

    /// The acks the last pass published name the copies Caddy dials, or no Caddy runs
    /// and the Caddyfile dials them. An event the watcher has not read yet excuses
    /// nothing: an owner reads the acks as soon as they are written.
    fn acks_served(&self) -> bool {
        let Some(acks) = self.acks else {
            return true;
        };
        match self.caddy.serves {
            Served::Config(config) => config.copies() == acks,
            Served::Nothing => self.caddy.caddyfile.copies() == acks,
        }
    }

    /// Caddy starts, or restarts, from the Caddyfile.
    fn starts(&mut self, event: Event) {
        self.caddy.serves = Served::Config(self.caddy.caddyfile);
        self.caddy.marker = self.caddy.file_marker;
        self.caddy.pending = None;
        self.caddy.unseen = Some(event);
    }

    /// Each marker the state holds, in a fixed order.
    fn each_marker(&mut self, visit: &mut impl FnMut(&mut Marker)) {
        if let Some(marker) = &mut self.caddy.marker {
            visit(marker);
        }
        if let Some(marker) = &mut self.caddy.file_marker {
            visit(marker);
        }
        if let Some(pending) = &mut self.caddy.pending {
            visit(&mut pending.marker);
            if let Some(Running {
                marker: Some(fence),
                ..
            }) = &mut pending.fence
            {
                visit(fence);
            }
        }
        if let Some(input) = input_of(&mut self.load) {
            visit(&mut input.marker);
        }
        if let Some(marker) = &mut self.marker {
            visit(marker);
        }
        if let Pc::Record { pass, .. } = &mut self.pc {
            passed(pass, visit);
        }
    }

    /// `Marker::fresh()`: one the state holds nowhere.
    fn fresh(&self) -> Marker {
        let mut held = BTreeSet::new();
        let mut state = *self;
        state.each_marker(&mut |marker| {
            held.insert(*marker);
        });
        (0..)
            .map(Marker)
            .find(|marker| !held.contains(marker))
            .expect("a free marker")
    }

    /// Markers renumbered in order of first appearance.
    fn canonical(&mut self) {
        let mut renamed = BTreeMap::new();
        self.each_marker(&mut |marker| {
            let next = Marker(u8::try_from(renamed.len()).expect("few markers"));
            *marker = *renamed.entry(*marker).or_insert(next);
        });
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Call {
    Ok,
    Err,
}

/// What `connect` returned.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Admin {
    Some,
    None,
    Err,
}

/// What `caddy::load` returned through the admin.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Load {
    Ok,
    /// `caddy::Error::Admin`: Caddy refused the config.
    Refused,
    /// `caddy::Error::Http` with Caddy unchanged: the request never reached Caddy.
    Failed,
    /// `caddy::Error::Http` after Caddy read the body: `AdminClient::load` awaits the
    /// answer under `ADMIN_TIMEOUT`, so a timeout or a dropped connection comes back
    /// while Caddy may still apply it.
    Lost,
    /// `caddy::Error::Superseded`: the lost load landed between the GET of the marker and
    /// the POST, so `If-Match` fails with 412 and Caddy changes nothing.
    Superseded,
}

/// What `caddy::write_config` returned.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Write {
    Ok,
    /// `prepare_directory`, or `atomic_write` up to its rename: the Caddyfile still
    /// holds what it had.
    FailedBeforeReplacing,
    /// `atomic_write`'s directory sync after the rename, or `set_ployz_group`: the
    /// Caddyfile holds the new config and the caller sees an error.
    FailedAfterReplacing,
}

/// One statement of the watcher, with its outcome, or one Caddy or store event. Each
/// watcher action runs at the `Pc` of the same name, whose doc names its file and
/// function.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// `ingress.rs` `watch_caddy`: `replicated.containers()`, `certificate_state()` and
    /// `next_pass`; `Err` is the read's `Err` arm, which logs and waits.
    Read(Call),
    /// `ingress.rs` `watch_caddy`: `connect().await` and its three arms.
    Connect(Admin),
    /// `ingress.rs` `watch_caddy`: `admin.marker()` before the load; `Err` is
    /// `PassOutcome::Unanswered`.
    Marker(Call),
    /// `ingress.rs` `watch_caddy`: the equal-input skip without the admin.
    Same,
    /// `ingress.rs` `apply_caddy`: `write_certificate_files`.
    WriteCertificates(Call),
    /// `ingress.rs` `apply_caddy`: `caddy::load` (`caddy.rs` `load`, `AdminClient::load`).
    Load(Load),
    /// `ingress.rs` `apply_caddy`: `caddy::write_config` (`caddy.rs`
    /// `write_config`, `filesystem.rs` `atomic_write`).
    WriteCaddyfile(Write),
    /// `ingress.rs` `apply_caddy`: `remove_stale_certificate_files`.
    RemoveStale(Call),
    /// `ingress.rs` `CaddyCertificates::find_refused`: `admin.loaded_certificates()`.
    ProbeLoaded(Call),
    /// `ingress.rs` `find_refused`: the load without the suspects.
    ProbeWithout(Load),
    /// `ingress.rs` `find_refused`: the candidate with `c`, loaded twice on an admin
    /// error.
    ProbeCandidate(Load),
    /// `ingress.rs` `watch_caddy`: the `Applied` match.
    Settle,
    /// `ingress.rs` `watch_caddy`: `connect()` again after a write without the admin.
    Reconnect,
    /// `ingress.rs` `watch_caddy`: `admin.marker()` after the load, `None` on `Err`.
    ReadAfter(Call),
    /// `ingress.rs` `watch_caddy`: `load.after(pass)` with the keep rule and `marker_after`,
    /// and the record write, then `continue` on `derives_again`.
    Record,
    /// Caddy applies the load whose answer the watcher lost.
    Land,
    /// Caddy restarts in place under the same container id and serves the Caddyfile.
    Restart,
    /// A new ingress container replaces the old and serves the Caddyfile.
    Replace,
    /// Caddy's process stops.
    Stop,
    /// A stopped Caddy starts and serves the Caddyfile.
    Start,
    /// The replicated store changes, so the next pass derives this projection.
    Change(Config),
}

/// A guard the code has, taken out to show what it keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Broken {
    /// `Probe::Reloaded` leaving `CaddyLoad::Unapplied` in `CaddyLoad::after`: the
    /// load that was recorded stands after a probe reloaded Caddy.
    reloaded_keeps_recorded_by: bool,
    /// `input.caddy == caddy` in the keep rule (`CaddyLoad::refused_by`): a refusal
    /// keeps the claim for any recording Caddy, not only the newest container.
    keep_ignores_the_container: bool,
    /// `if !through_admin` in `CaddyLoad::claim`: the addresses are claimed without
    /// the admin's confirmation.
    claims_without_admin: bool,
    /// `CaddyFile::Current` in the keep rule: a refusal keeps the claim though the
    /// Caddyfile a restart reads may hold an earlier config (#2787).
    keep_ignores_the_caddyfile: bool,
    /// The record write before `Probe::Refused`'s `continue`: the pass re-derives and
    /// leaves the claim from before the probe standing.
    refused_probe_skips_the_record: bool,
    /// The live marker, in `skip` through the admin, in `after`'s `read_back` and in the
    /// `Unconfirmed` check: the watcher trusts its last load whatever marker Caddy runs
    /// (#2787).
    skips_read_back: bool,
    /// `If-Match` on the load: a load whose answer was lost lands whatever Caddy runs by
    /// then, as with `/load`.
    loads_without_if_match: bool,
    /// `Applied::MayHaveLanded`: a lost or superseded load reads as `BeforeServing` with Caddy
    /// unchanged, so the keep rule keeps the last load (finding 3).
    unknown_reads_as_unchanged: bool,
    /// The `connect` after a write without the admin: a Caddy that started from the file
    /// the write replaced counts as stopped.
    skips_the_reconnect: bool,
}

/// What a coverage check takes out of the model, to show that the `sometimes` naming
/// it is reached no other way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Omit {
    /// These actions are never offered.
    Actions(&'static [Action]),
    /// No pass ends this way.
    End(End),
    /// Caddy never raises this event.
    Event(Event),
    /// No pass reaches a record the keep rule keeps.
    Keep,
    /// This action never finds Caddy running another marker than the load's.
    Unconfirmed(Action),
}

/// One `sometimes`: the call, outcome or event it names, read from the state that
/// recorded it, and what to take out of the model to show nothing else reaches it.
type Coverage = harness::Coverage<CaddyLoad, Omit>;

/// `Probe::Unchanged` after a load the admin refused: `after` reads the keep rule.
fn refused_unchanged(pass: Pass) -> bool {
    matches!(
        pass,
        Pass::Loaded {
            applied: Applied::BeforeServing(Probe::Unchanged),
            ..
        }
    )
}

/// Each outcome the bounds offer, once. `every_sometimes_needs_what_it_names` takes
/// each row's `omit` out and expects its `name` unreached.
const COVERAGE: &[Coverage] = &[
    Coverage {
        name: "a load through the admin succeeds and the pass claims the projection",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Load(Load::Ok)])),
        reached: |_, state| {
            state.at_rest()
                && matches!(state.addresses, Some(Served::Config(_)))
                && state.recorded_by().is_some()
        },
    },
    Coverage {
        name: "connect finds the admin",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Connect(Admin::Some)])),
        reached: |_, state| state.last == Some(Action::Connect(Admin::Some)),
    },
    Coverage {
        name: "connect finds no ingress container running",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Connect(Admin::None)])),
        reached: |_, state| state.last == Some(Action::Connect(Admin::None)),
    },
    Coverage {
        name: "connect fails, so the pass learns nothing",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Connect(Admin::Err)])),
        reached: |_, state| state.last == Some(Action::Connect(Admin::Err)),
    },
    Coverage {
        name: "the marker read before the load fails, so the pass learns nothing",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Marker(Call::Err)])),
        reached: |_, state| state.last == Some(Action::Marker(Call::Err)),
    },
    Coverage {
        name: "an unanswered pass keeps the last load",
        on: everywhere,
        omit: Some(Omit::End(End::Unanswered)),
        reached: |_, state| state.ends() == Some(End::Unanswered),
    },
    Coverage {
        name: "the marker names the last load and the pass skips the admin",
        on: everywhere,
        omit: Some(Omit::End(End::Cached)),
        reached: |_, state| state.ends() == Some(End::Cached),
    },
    Coverage {
        name: "write_certificate_files fails before serving",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::WriteCertificates(Call::Err)])),
        reached: |_, state| state.last == Some(Action::WriteCertificates(Call::Err)),
    },
    Coverage {
        name: "the admin refuses the load, so find_refused runs",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Load(Load::Refused)])),
        reached: |_, state| state.last == Some(Action::Load(Load::Refused)),
    },
    Coverage {
        name: "caddy::load fails short of Caddy",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Load(Load::Failed)])),
        reached: |_, state| state.last == Some(Action::Load(Load::Failed)),
    },
    Coverage {
        name: "a load's answer is lost",
        on: |model| model.loads_lost,
        omit: Some(Omit::Actions(&[Action::Load(Load::Lost)])),
        reached: |_, state| state.last == Some(Action::Load(Load::Lost)),
    },
    Coverage {
        name: "Caddy applies a load whose answer was lost",
        on: |model| model.loads_lost,
        omit: Some(Omit::Actions(&[Action::Land])),
        reached: |_, state| state.last == Some(Action::Land),
    },
    Coverage {
        name: "a lost load lands between the GET and the POST, so If-Match fails with 412",
        on: |model| model.loads_lost,
        omit: Some(Omit::Actions(&[Action::Load(Load::Superseded)])),
        reached: |_, state| state.last == Some(Action::Load(Load::Superseded)),
    },
    Coverage {
        name: "a load Caddy may or may not run leaves Applied::MayHaveLanded",
        on: everywhere,
        omit: Some(Omit::End(End::Loaded(Applied::MayHaveLanded))),
        reached: |_, state| state.ends() == Some(End::Loaded(Applied::MayHaveLanded)),
    },
    Coverage {
        name: "the Caddyfile write fails before its rename after Caddy loaded the projection",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::WriteCaddyfile(
            Write::FailedBeforeReplacing,
        )])),
        reached: |_, state| {
            state.last == Some(Action::WriteCaddyfile(Write::FailedBeforeReplacing))
                && matches!(
                    state.pc,
                    Pc::Settle {
                        applied: Outcome::AfterServing(_),
                        ..
                    }
                )
        },
    },
    Coverage {
        name: "a failed write replaced the Caddyfile",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::WriteCaddyfile(
            Write::FailedAfterReplacing,
        )])),
        reached: |_, state| state.last == Some(Action::WriteCaddyfile(Write::FailedAfterReplacing)),
    },
    Coverage {
        name: "remove_stale_certificate_files fails after the Caddyfile is written",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::RemoveStale(Call::Err)])),
        reached: |_, state| state.last == Some(Action::RemoveStale(Call::Err)),
    },
    Coverage {
        name: "apply_caddy returns Ok through the admin",
        on: everywhere,
        omit: Some(Omit::End(End::Loaded(Applied::Ok))),
        reached: |_, state| state.ends() == Some(End::Loaded(Applied::Ok)),
    },
    Coverage {
        name: "the marker read after the load fails",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ReadAfter(Call::Err)])),
        reached: |_, state| state.last == Some(Action::ReadAfter(Call::Err)),
    },
    Coverage {
        name: "Caddy runs another marker than the load's after it, so the pass fails without acks",
        on: |model| model.restarts_mid_apply,
        omit: Some(Omit::Unconfirmed(Action::ReadAfter(Call::Ok))),
        reached: |_, state| state.last == Some(Action::ReadAfter(Call::Ok)) && state.unconfirmed,
    },
    Coverage {
        name: "a pass publishes its acks",
        on: everywhere,
        omit: None,
        reached: |_, state| state.last == Some(Action::Record) && state.published,
    },
    Coverage {
        name: "a pass without the admin writes the Caddyfile for a stopped Caddy",
        on: everywhere,
        omit: Some(Omit::End(End::Written)),
        reached: |_, state| state.ends() == Some(End::Written),
    },
    Coverage {
        name: "a pass without the admin fails before serving",
        on: everywhere,
        omit: Some(Omit::End(End::WriteFailed)),
        reached: |_, state| state.ends() == Some(End::WriteFailed),
    },
    Coverage {
        name: "Caddy starts before the write without the admin, and the pass derives again",
        on: |model| model.restarts_mid_apply,
        omit: Some(Omit::Event(Event::StartedMidApply)),
        reached: |_, state| state.ends() == Some(End::CaddyStarted),
    },
    Coverage {
        name: "loaded_certificates answers and replaces `accepted`",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ProbeLoaded(Call::Ok)])),
        reached: |_, state| state.last == Some(Action::ProbeLoaded(Call::Ok)),
    },
    Coverage {
        name: "loaded_certificates fails and `accepted` stands",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ProbeLoaded(Call::Err)])),
        reached: |_, state| state.last == Some(Action::ProbeLoaded(Call::Err)),
    },
    Coverage {
        name: "the load without the suspects takes",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ProbeWithout(Load::Ok)])),
        reached: |_, state| state.last == Some(Action::ProbeWithout(Load::Ok)),
    },
    Coverage {
        name: "the admin refuses the load without the suspects: Probe::Unchanged",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ProbeWithout(Load::Refused)])),
        reached: |_, state| state.last == Some(Action::ProbeWithout(Load::Refused)),
    },
    Coverage {
        name: "the load without the suspects fails short of Caddy: Probe::Reloaded",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ProbeWithout(Load::Failed)])),
        reached: |_, state| state.last == Some(Action::ProbeWithout(Load::Failed)),
    },
    Coverage {
        name: "the load without the suspects loses its answer: Probe::Reloaded",
        on: |model| model.loads_lost,
        omit: Some(Omit::Actions(&[Action::ProbeWithout(Load::Lost)])),
        reached: |_, state| state.last == Some(Action::ProbeWithout(Load::Lost)),
    },
    Coverage {
        name: "the candidate with c loads: Probe::Reloaded",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ProbeCandidate(Load::Ok)])),
        reached: |_, state| state.last == Some(Action::ProbeCandidate(Load::Ok)),
    },
    Coverage {
        name: "the candidate with c is refused twice: c quarantined, Probe::Refused",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ProbeCandidate(Load::Refused)])),
        reached: |_, state| {
            state.last == Some(Action::ProbeCandidate(Load::Refused))
                && state.certificates.refused_c
        },
    },
    Coverage {
        name: "the candidate with c fails short of Caddy: Probe::Reloaded",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::ProbeCandidate(Load::Failed)])),
        reached: |_, state| state.last == Some(Action::ProbeCandidate(Load::Failed)),
    },
    Coverage {
        name: "the candidate with c loses its answer: Probe::Reloaded",
        on: |model| model.loads_lost,
        omit: Some(Omit::Actions(&[Action::ProbeCandidate(Load::Lost)])),
        reached: |_, state| state.last == Some(Action::ProbeCandidate(Load::Lost)),
    },
    Coverage {
        name: "an equal input skips the apply without the admin",
        on: everywhere,
        omit: Some(Omit::End(End::Skipped)),
        reached: |_, state| state.ends() == Some(End::Skipped),
    },
    Coverage {
        name: "a refusal keeps the claim of the Caddy that confirmed it",
        on: everywhere,
        omit: Some(Omit::Keep),
        reached: |model, state| matches!(state.pc, Pc::Record { pass, .. } if model.keeps(&state.load, pass)),
    },
    Coverage {
        name: "a refusal while the Caddyfile is stale claims nothing",
        on: |model| !model.broken.keep_ignores_the_caddyfile,
        omit: Some(Omit::Actions(&[
            Action::WriteCaddyfile(Write::FailedBeforeReplacing),
            Action::WriteCaddyfile(Write::FailedAfterReplacing),
        ])),
        reached: |_, state| {
            matches!(state.pc, Pc::Record { pass, .. } if refused_unchanged(pass))
                && matches!(state.load, decided::CaddyLoad::Served { file: CaddyFile::Stale, input, .. } if input.caddy == state.caddy.container)
        },
    },
    Coverage {
        name: "a refused probe records before it re-derives",
        on: |model| !model.broken.refused_probe_skips_the_record,
        omit: Some(Omit::End(End::Loaded(Applied::BeforeServing(
            Probe::Refused,
        )))),
        reached: |_, state| {
            state.ends() == Some(End::Loaded(Applied::BeforeServing(Probe::Refused)))
        },
    },
    Coverage {
        name: "a read fails and the pass ends without a record write",
        on: |model| model.reads_fail,
        omit: Some(Omit::Actions(&[Action::Read(Call::Err)])),
        reached: |_, state| state.pc == Pc::Wait && state.last == Some(Action::Read(Call::Err)),
    },
    Coverage {
        name: "a restarted Caddy serves a Caddyfile older than the claim",
        on: |model| model.restarts,
        omit: Some(Omit::Event(Event::Restarted)),
        reached: |_, state| {
            state.caddy.unseen == Some(Event::Restarted)
                && state
                    .addresses
                    .is_some_and(|claim| claim != state.caddy.serves)
        },
    },
    Coverage {
        name: "Caddy restarts between the load and the Caddyfile write",
        on: |model| model.restarts_mid_apply,
        omit: Some(Omit::Event(Event::RestartedMidApply)),
        reached: |_, state| state.caddy.unseen == Some(Event::RestartedMidApply),
    },
    Coverage {
        name: "a new container confirms the claim",
        on: everywhere,
        omit: Some(Omit::Event(Event::Replaced)),
        reached: |_, state| state.at_rest() && state.recorded_by() == Some(Container::Y),
    },
    Coverage {
        name: "a stopped Caddy claims to serve nothing",
        on: everywhere,
        omit: Some(Omit::Event(Event::Stopped)),
        reached: |_, state| state.at_rest() && state.addresses == Some(Served::Nothing),
    },
    Coverage {
        name: "a started Caddy serves the Caddyfile",
        on: everywhere,
        omit: Some(Omit::Event(Event::Started)),
        reached: |_, state| state.caddy.unseen == Some(Event::Started),
    },
    Coverage {
        name: "the store changes, and the next pass derives P0",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Change(Config::P0)])),
        reached: |_, state| state.last == Some(Action::Change(Config::P0)),
    },
    Coverage {
        name: "the store changes, and the next pass derives P1",
        on: everywhere,
        omit: Some(Omit::Actions(&[Action::Change(Config::P1)])),
        reached: |_, state| state.last == Some(Action::Change(Config::P1)),
    },
];

/// The bounds: which events Caddy and the host may raise, and which code runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaddyLoad {
    /// Caddy may restart in place under the same container id while the watcher
    /// waits.
    restarts: bool,
    /// Caddy may restart in place between `caddy::load` and `write_config`, or start
    /// between `connect` and `write_config` without the admin.
    restarts_mid_apply: bool,
    /// The projection read may fail.
    reads_fail: bool,
    /// A load through the admin may lose its answer and land later.
    loads_lost: bool,
    /// Caddy starts from a config without a marker, as an older daemon's Caddyfile.
    unmarked: bool,
    broken: Broken,
    /// A coverage check's cut, `None` to run the whole model.
    omit: Option<Omit>,
}

impl CaddyLoad {
    /// The code as it is, with only the events it always answered for: Caddy stops,
    /// starts and is replaced, loads are refused or fail short of Caddy, probes reload
    /// and quarantine, marker reads and writes fail, and the projection changes. Each
    /// test names the event it adds.
    const QUIET: Self = Self {
        restarts: false,
        restarts_mid_apply: false,
        reads_fail: false,
        loads_lost: false,
        unmarked: false,
        broken: Broken {
            reloaded_keeps_recorded_by: false,
            keep_ignores_the_container: false,
            claims_without_admin: false,
            keep_ignores_the_caddyfile: false,
            refused_probe_skips_the_record: false,
            skips_read_back: false,
            loads_without_if_match: false,
            unknown_reads_as_unchanged: false,
            skips_the_reconnect: false,
        },
        omit: None,
    };

    /// `action` from `before` to `after` is what the coverage check cut.
    fn omitted(&self, before: &State, action: Action, after: &State) -> bool {
        match self.omit {
            None => false,
            Some(Omit::Actions(actions)) => actions.contains(&action),
            Some(Omit::End(end)) => {
                matches!(after.pc, Pc::Record { pass, .. } if End::of(action, &pass) == end)
            }
            Some(Omit::Event(event)) => {
                after.caddy.unseen == Some(event) && before.caddy.unseen != Some(event)
            }
            Some(Omit::Keep) => {
                matches!(after.pc, Pc::Record { pass, .. } if self.keeps(&after.load, pass))
            }
            Some(Omit::Unconfirmed(finding)) => action == finding && after.unconfirmed,
        }
    }

    /// Caddy reads a `/config/` body and the answer is lost. `If-Match` names the ETag of
    /// the config the GET of `/config/` read.
    fn lose(&self, state: &mut State, config: Config, marker: Marker) {
        state.caddy.pending = Some(Pending {
            config,
            marker,
            fence: (!self.broken.loads_without_if_match).then(|| state.caddy.running()),
        });
    }

    fn step(&self, state: &mut State, action: Action) {
        match action {
            Action::Read(Call::Ok) => {
                // `quarantine` keeps `c` refused only while the projection still pins it.
                state.certificates.refused_c &= state.projection.pins_c();
                state.caddy.unseen = None;
                state.marker = Some(state.fresh());
                state.pc = Pc::Connect;
            }
            Action::Read(Call::Err) => state.pc = Pc::Wait,
            Action::Connect(Admin::Some) => state.pc = Pc::Marker,
            Action::Connect(Admin::None) => state.pc = Pc::Same,
            Action::Connect(Admin::Err) | Action::Marker(Call::Err) => {
                state.pc = Pc::Record {
                    pass: Pass::Unanswered,
                    ok: false,
                };
            }
            Action::Marker(Call::Ok) => {
                let live = if let decided::CaddyLoad::Loaded { input, .. } = state.load
                    && self.broken.skips_read_back
                {
                    Some(input.marker)
                } else {
                    state.caddy.marker
                };
                let input = state.input();
                state.pc = if state.load.skip(
                    &input,
                    Through::Admin {
                        live: live.as_ref(),
                    },
                ) {
                    Pc::Record {
                        pass: Pass::Cached {
                            addresses: state.addresses(),
                        },
                        ok: true,
                    }
                } else {
                    Pc::WriteCertificates { admin: true }
                };
            }
            Action::Same => {
                state.pc = if state.load.skip(&state.input(), Through::File) {
                    Pc::Record {
                        pass: Pass::Written {
                            input: state.input(),
                        },
                        ok: true,
                    }
                } else {
                    Pc::WriteCertificates { admin: false }
                };
            }
            Action::WriteCertificates(call) => {
                let Pc::WriteCertificates { admin } = state.pc else {
                    unreachable!("WriteCertificates at {:?}", state.pc)
                };
                state.pc = match call {
                    Call::Ok => Pc::Load { admin },
                    Call::Err => settle(admin, Outcome::BeforeServing),
                };
            }
            Action::Load(load) => {
                let Pc::Load { admin } = state.pc else {
                    unreachable!("Load at {:?}", state.pc)
                };
                let marker = state.input().marker;
                state.pc = match load {
                    Load::Ok => {
                        if admin {
                            state.caddy.serves = Served::Config(state.applying(admin));
                            state.caddy.marker = Some(marker);
                        }
                        Pc::WriteCaddyfile { admin }
                    }
                    Load::Refused => Pc::ProbeLoaded,
                    Load::Failed => settle(admin, Outcome::MayHaveLanded),
                    Load::Lost => {
                        self.lose(state, state.applying(admin), marker);
                        settle(admin, Outcome::MayHaveLanded)
                    }
                    Load::Superseded => {
                        state.caddy.land();
                        settle(admin, Outcome::MayHaveLanded)
                    }
                };
            }
            Action::WriteCaddyfile(write) => {
                let Pc::WriteCaddyfile { admin } = state.pc else {
                    unreachable!("WriteCaddyfile at {:?}", state.pc)
                };
                let applying = state.applying(admin);
                let marker = state.input().marker;
                state.pc = match write {
                    Write::Ok => {
                        state.caddy.caddyfile = applying;
                        state.caddy.file_marker = Some(marker);
                        Pc::RemoveStale { admin }
                    }
                    Write::FailedBeforeReplacing | Write::FailedAfterReplacing => {
                        if write == Write::FailedAfterReplacing {
                            state.caddy.caddyfile = applying;
                            state.caddy.file_marker = Some(marker);
                        }
                        settle(
                            admin,
                            if admin {
                                Outcome::AfterServing(CaddyFile::Stale)
                            } else {
                                Outcome::BeforeServing
                            },
                        )
                    }
                };
            }
            Action::RemoveStale(call) => {
                let Pc::RemoveStale { admin } = state.pc else {
                    unreachable!("RemoveStale at {:?}", state.pc)
                };
                state.pc = settle(
                    admin,
                    match call {
                        Call::Ok => Outcome::Applied,
                        Call::Err => Outcome::AfterServing(CaddyFile::Current),
                    },
                );
            }
            Action::ProbeLoaded(call) => {
                if call == Call::Ok {
                    state.certificates.accepted_c = state.caddy.serves.pins_c();
                }
                let suspect = state.derived().pins_c() && !state.certificates.accepted_c;
                state.pc = if suspect {
                    Pc::ProbeWithout
                } else {
                    settle(true, Outcome::BeforeServing)
                };
            }
            Action::ProbeWithout(load) => {
                let without = state.derived().without_c();
                let marker = state.fresh();
                let probe = match load {
                    Load::Ok => {
                        state.caddy.serves = Served::Config(without);
                        state.caddy.marker = Some(marker);
                        None
                    }
                    Load::Refused => Some(Probe::Unchanged),
                    Load::Failed => Some(Probe::Reloaded),
                    Load::Lost => {
                        self.lose(state, without, marker);
                        Some(Probe::Reloaded)
                    }
                    Load::Superseded => unreachable!("find_refused's loads are never superseded"),
                };
                state.pc = match probe {
                    None => Pc::ProbeCandidate,
                    Some(probe) => Pc::Settle {
                        applied: Outcome::BeforeServing,
                        probe: Some(probe),
                    },
                };
            }
            Action::ProbeCandidate(load) => {
                let marker = state.fresh();
                let probe = match load {
                    Load::Ok => {
                        state.caddy.serves = Served::Config(state.derived());
                        state.caddy.marker = Some(marker);
                        state.certificates.accepted_c = true;
                        Probe::Reloaded
                    }
                    Load::Refused => {
                        state.certificates.refused_c = true;
                        state.certificates.accepted_c = false;
                        Probe::Refused
                    }
                    Load::Failed | Load::Lost => {
                        if load == Load::Lost {
                            self.lose(state, state.derived(), marker);
                        }
                        state.certificates.accepted_c = false;
                        Probe::Reloaded
                    }
                    Load::Superseded => unreachable!("find_refused's loads are never superseded"),
                };
                state.pc = Pc::Settle {
                    applied: Outcome::BeforeServing,
                    probe: Some(probe),
                };
            }
            Action::Settle => {
                let Pc::Settle { applied, probe } = state.pc else {
                    unreachable!("Settle at {:?}", state.pc)
                };
                let accepted = state.derived().pins_c();
                state.pc = match (probe, applied) {
                    (None, Outcome::Applied) => Pc::Reconnect,
                    (None, _) => Pc::Record {
                        pass: Pass::WriteFailed,
                        ok: false,
                    },
                    (Some(probe), applied) => {
                        if matches!(applied, Outcome::Applied | Outcome::AfterServing(_)) {
                            state.certificates.accepted_c = accepted;
                        }
                        let applied = match applied {
                            Outcome::Applied => Applied::Ok,
                            Outcome::AfterServing(file) => Applied::AfterServing(file),
                            Outcome::BeforeServing => Applied::BeforeServing(probe),
                            Outcome::MayHaveLanded => Applied::MayHaveLanded,
                        };
                        if probe == Probe::Refused && self.broken.refused_probe_skips_the_record {
                            state.load = decided::CaddyLoad::Unapplied;
                            state.marker = None;
                            Pc::Read
                        } else {
                            Pc::ReadAfter {
                                applied,
                                ok: applied == Applied::Ok,
                            }
                        }
                    }
                };
            }
            Action::Reconnect => {
                let started = !state.no_caddy() && !self.broken.skips_the_reconnect;
                state.pc = Pc::Record {
                    pass: if started {
                        Pass::CaddyStarted
                    } else {
                        Pass::Written {
                            input: state.input(),
                        }
                    },
                    ok: !started,
                };
            }
            Action::ReadAfter(call) => {
                let Pc::ReadAfter { applied, ok } = state.pc else {
                    unreachable!("ReadAfter at {:?}", state.pc)
                };
                let input = state.input();
                let live = match call {
                    Call::Ok => state.caddy.marker,
                    Call::Err => None,
                };
                state.unconfirmed =
                    ok && live != Some(input.marker) && !self.broken.skips_read_back;
                state.pc = Pc::Record {
                    pass: Pass::Loaded {
                        input,
                        addresses: state.addresses(),
                        applied,
                        marker_after: live,
                    },
                    ok: ok && !state.unconfirmed,
                };
            }
            Action::Record => {
                let Pc::Record { pass, ok } = state.pc else {
                    unreachable!("Record at {:?}", state.pc)
                };
                let through_admin = pass.through_admin();
                state.load = self.after(state.load, pass);
                state.addresses = if !through_admin && self.broken.claims_without_admin {
                    Some(state.addresses())
                } else {
                    state.load.claim(
                        through_admin,
                        state.no_caddy() && !matches!(pass, Pass::Unanswered | Pass::CaddyStarted),
                    )
                };
                let again = pass.derives_again();
                state.published = ok && !again;
                if state.published {
                    state.acks = Some(state.derived().copies());
                }
                state.marker = None;
                state.pc = if again { Pc::Read } else { Pc::Wait };
            }
            Action::Land => state.caddy.land(),
            Action::Restart => state.starts(if state.pc == Pc::Wait {
                Event::Restarted
            } else {
                Event::RestartedMidApply
            }),
            Action::Start => state.starts(if state.pc == Pc::Wait {
                Event::Started
            } else {
                Event::StartedMidApply
            }),
            Action::Replace => {
                state.caddy.container = Container::Y;
                state.starts(Event::Replaced);
            }
            Action::Stop => {
                state.caddy.serves = Served::Nothing;
                state.caddy.marker = None;
                state.caddy.pending = None;
                state.caddy.unseen = Some(Event::Stopped);
            }
            Action::Change(projection) => state.projection = projection,
        }
    }

    /// `replicated.containers()` and `certificate_state()` at the top of the inner
    /// loop, which succeed, or fail when the bounds allow.
    fn reads(&self, actions: &mut Vec<Action>) {
        actions.push(Action::Read(Call::Ok));
        if self.reads_fail {
            actions.push(Action::Read(Call::Err));
        }
    }

    /// `caddy::load` through the admin, with every outcome the bounds allow. One lost
    /// load is in flight at a time.
    fn loads(&self, state: &State, actions: &mut Vec<Action>, load: fn(Load) -> Action) {
        actions.extend([load(Load::Ok), load(Load::Refused), load(Load::Failed)]);
        if self.loads_lost && state.caddy.pending.is_none() {
            actions.push(load(Load::Lost));
        }
    }

    /// `CaddyLoad::after`, with the guards `Broken` flags take out.
    fn after(&self, mut load: Last, mut pass: Pass) -> Last {
        let held = input_of(&mut load).copied();
        let Pass::Loaded {
            input,
            applied,
            marker_after,
            ..
        } = &mut pass
        else {
            return load.after(pass);
        };
        if self.broken.unknown_reads_as_unchanged && *applied == Applied::MayHaveLanded {
            *applied = Applied::BeforeServing(Probe::Unchanged);
        }
        if self.broken.reloaded_keeps_recorded_by
            && *applied == Applied::BeforeServing(Probe::Reloaded)
        {
            *applied = Applied::BeforeServing(Probe::Unchanged);
        }
        let kept = *applied == Applied::BeforeServing(Probe::Unchanged);
        if kept
            && self.broken.keep_ignores_the_caddyfile
            && let decided::CaddyLoad::Served { file, .. } = &mut load
        {
            *file = CaddyFile::Current;
        }
        if kept
            && self.broken.keep_ignores_the_container
            && let Some(held) = held
        {
            input.caddy = held.caddy;
        }
        if self.broken.skips_read_back {
            *marker_after = Some(match held {
                Some(held) if kept => held.marker,
                _ => input.marker,
            });
        }
        load.after(pass)
    }

    /// The keep rule (`CaddyLoad::refused_by`): a refused load leaves the record
    /// standing while the newest observed ingress container is the one whose admin
    /// confirmed it and the Caddyfile holds what was recorded.
    fn keeps(&self, load: &Last, pass: Pass) -> bool {
        refused_unchanged(pass)
            && matches!(
                load,
                decided::CaddyLoad::Loaded { .. } | decided::CaddyLoad::Served { .. }
            )
            && self.after(*load, pass) == *load
    }
}

impl Model for CaddyLoad {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let marker = (!self.unmarked).then_some(Marker(0));
        [Config::P0, Config::P1]
            .into_iter()
            .map(|projection| State {
                caddy: Caddy {
                    container: Container::X,
                    serves: Served::Config(Config::P0),
                    marker,
                    caddyfile: Config::P0,
                    file_marker: marker,
                    pending: None,
                    unseen: None,
                },
                projection,
                pc: Pc::Read,
                load: decided::CaddyLoad::Unapplied,
                certificates: Certificates::default(),
                addresses: None,
                marker: None,
                acks: None,
                published: false,
                unconfirmed: false,
                last: None,
            })
            .collect()
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.caddy.lands() {
            actions.push(Action::Land);
        }
        match state.pc {
            Pc::Wait => {
                if state.caddy.unseen.is_none() {
                    match state.caddy.serves {
                        Served::Nothing => actions.push(Action::Start),
                        Served::Config(_) => {
                            actions.push(Action::Stop);
                            if self.restarts {
                                actions.push(Action::Restart);
                            }
                        }
                    }
                    if state.caddy.container == Container::X {
                        actions.push(Action::Replace);
                    }
                }
                for projection in [Config::P0, Config::P1] {
                    if projection != state.projection {
                        actions.push(Action::Change(projection));
                    }
                }
                self.reads(actions);
            }
            Pc::Read => self.reads(actions),
            Pc::Connect => actions.extend([
                if state.no_caddy() {
                    Action::Connect(Admin::None)
                } else {
                    Action::Connect(Admin::Some)
                },
                Action::Connect(Admin::Err),
            ]),
            Pc::Marker => actions.extend([Action::Marker(Call::Ok), Action::Marker(Call::Err)]),
            Pc::Same => actions.push(Action::Same),
            Pc::WriteCertificates { .. } => actions.extend([
                Action::WriteCertificates(Call::Ok),
                Action::WriteCertificates(Call::Err),
            ]),
            Pc::Load { admin: true } => {
                self.loads(state, actions, Action::Load);
                if state.caddy.lands() {
                    actions.push(Action::Load(Load::Superseded));
                }
            }
            Pc::Load { admin: false } => actions.push(Action::Load(Load::Ok)),
            Pc::WriteCaddyfile { admin } => {
                actions.extend([
                    Action::WriteCaddyfile(Write::Ok),
                    Action::WriteCaddyfile(Write::FailedBeforeReplacing),
                    Action::WriteCaddyfile(Write::FailedAfterReplacing),
                ]);
                if self.restarts_mid_apply && state.caddy.unseen.is_none() {
                    actions.push(if admin {
                        Action::Restart
                    } else {
                        Action::Start
                    });
                }
            }
            Pc::RemoveStale { .. } => actions.extend([
                Action::RemoveStale(Call::Ok),
                Action::RemoveStale(Call::Err),
            ]),
            Pc::ProbeLoaded => actions.extend([
                Action::ProbeLoaded(Call::Ok),
                Action::ProbeLoaded(Call::Err),
            ]),
            Pc::ProbeWithout => self.loads(state, actions, Action::ProbeWithout),
            Pc::ProbeCandidate => self.loads(state, actions, Action::ProbeCandidate),
            Pc::Settle { .. } => actions.push(Action::Settle),
            Pc::Reconnect => actions.push(Action::Reconnect),
            Pc::ReadAfter { .. } => {
                actions.extend([Action::ReadAfter(Call::Ok), Action::ReadAfter(Call::Err)]);
            }
            Pc::Record { .. } => actions.push(Action::Record),
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = *last;
        state.unconfirmed = false;
        self.step(&mut state, action);
        if self.omitted(last, action, &state) {
            return None;
        }
        // A load fenced by a config Caddy no longer runs never lands: each load carries a
        // fresh marker, and a stop or restart drops the load.
        if state.caddy.pending.is_some_and(|pending| {
            pending
                .fence
                .is_some_and(|fence| fence != state.caddy.running())
        }) {
            state.caddy.pending = None;
        }
        state.canonical();
        state.last = Some(action);
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(CLAIM_SERVED, |_, state: &State| {
                !state.at_rest()
                    || state
                        .addresses
                        .is_none_or(|claim| claim == state.caddy.serves)
            }),
            Property::always(CLAIM_CONFIRMED, |_, state: &State| {
                !state.at_rest()
                    || !matches!(state.addresses, Some(Served::Config(_)))
                    || state.recorded_by().is_some()
            }),
            Property::always(ACKS_SERVED, |_, state: &State| {
                state.pc != Pc::Wait || !state.published || state.acks_served()
            }),
        ];
        properties.extend(harness::sometimes(COVERAGE, self));
        properties
    }
}

const CLAIM_SERVED: &str = "at rest, the published addresses are what Caddy serves";
const CLAIM_CONFIRMED: &str = "at rest, a claim of addresses names the Caddy that confirmed it";
const ACKS_SERVED: &str =
    "after a pass that published its acks, Caddy dials them, or none runs and its file does";

/// `path` in the code's words: each statement, and the claim, Caddy and the watcher's
/// locals once it ran.
fn story(model: &CaddyLoad, path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    // Stateright pairs each state with the action taken from it; the row lists the
    // action that led to the state instead.
    let mut led_by: Option<(State, Action)> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(
            || "start".to_owned(),
            |(before, action)| reads_as(model, &before, action),
        );
        led_by = action.map(|action| (*state, action));
        let served = |served: Served| match served {
            Served::Nothing => "nothing".to_owned(),
            Served::Config(config) => format!("{config:?}"),
        };
        let claim = state.addresses.map_or_else(
            || "None".to_owned(),
            |claim| format!("Some({})", served(claim)),
        );
        let acks = match state.acks {
            None => "none".to_owned(),
            Some(acks) if state.published => format!("{acks:?}"),
            Some(acks) => format!("{acks:?} (stale)"),
        };
        let unseen = state
            .caddy
            .unseen
            .map_or_else(String::new, |event| format!(" (unseen: {event:?})"));
        let pending = state.caddy.pending.map_or_else(String::new, |pending| {
            format!(
                " pending {:?}@{} if-match {}",
                pending.config,
                marked(Some(pending.marker)),
                fenced(pending.fence)
            )
        });
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    claim={claim} acks={acks} load={} | caddy {:?} serves {}@{} file {:?}@{}{pending}{unseen} | projection {:?} accepted={} refused={}",
            load_as(&state.load),
            state.caddy.container,
            served(state.caddy.serves),
            marked(state.caddy.marker),
            state.caddy.caddyfile,
            marked(state.caddy.file_marker),
            state.projection,
            state.certificates.accepted_c,
            state.certificates.refused_c,
        );
    }
    story
}

/// The config an `If-Match` names, as the story prints it.
fn fenced(fence: Option<Running>) -> String {
    fence.map_or_else(
        || "none".to_owned(),
        |fence| {
            let served = match fence.serves {
                Served::Nothing => "nothing".to_owned(),
                Served::Config(config) => format!("{config:?}"),
            };
            format!("{served}@{}", marked(fence.marker))
        },
    )
}

/// A marker as the story prints it, `-` for none.
fn marked(marker: Option<Marker>) -> String {
    marker.map_or_else(|| "-".to_owned(), |marker| format!("m{}", marker.0))
}

/// The watcher's `CaddyLoad` in the code's words.
fn load_as(load: &Last) -> String {
    let input = |input: &CaddyInput| {
        format!(
            "{:?}/{:?}@{}",
            input.projection,
            input.caddy,
            marked(Some(input.marker))
        )
    };
    match load {
        decided::CaddyLoad::Unapplied => "Unapplied".to_owned(),
        decided::CaddyLoad::Written { input: written } => format!("Written({})", input(written)),
        decided::CaddyLoad::Loaded { input: loaded, .. } => format!("Loaded({})", input(loaded)),
        decided::CaddyLoad::Served {
            input: served,
            file,
            ..
        } => format!("Served({}, {file:?})", input(served)),
    }
}

/// `action` as the watcher, Caddy or the store ran it from `before`.
fn reads_as(model: &CaddyLoad, before: &State, action: Action) -> String {
    let admin = |admin: bool| {
        if admin {
            "through the admin"
        } else {
            "without the admin"
        }
    };
    match action {
        Action::Read(Call::Ok) => format!(
            "watcher: replicated.containers() and certificate_state() read; next_pass derives {:?}, quarantine leaves {:?}, the input takes Marker::fresh() (watch_caddy)",
            before.projection,
            before.derived()
        ),
        Action::Read(Call::Err) => {
            "watcher: the read fails; the Err arm logs and goes to changes.next() (watch_caddy)".to_owned()
        }
        Action::Connect(Admin::Some) => "watcher: connect() returns Some(admin) (watch_caddy)".to_owned(),
        Action::Connect(Admin::None) => {
            "watcher: connect() returns None: the admin socket is silent and Docker runs no ingress container (watch_caddy, caddy::run)".to_owned()
        }
        Action::Connect(Admin::Err) => {
            "watcher: connect() fails: PassOutcome::Unanswered, Err(BeforeServing) (watch_caddy)".to_owned()
        }
        Action::Marker(Call::Ok) => format!(
            "watcher: admin.marker() reads {}; load.skip(&input, Through::Admin) on {} (watch_caddy, CaddyLoad::skip)",
            marked(before.caddy.marker),
            load_as(&before.load)
        ),
        Action::Marker(Call::Err) => {
            "watcher: admin.marker() fails: PassOutcome::Unanswered, Err(BeforeServing) (watch_caddy)".to_owned()
        }
        Action::Same => "watcher: load.skip(&input, false)? (watch_caddy)".to_owned(),
        Action::WriteCertificates(Call::Ok) => {
            "watcher: write_certificate_files succeeds (apply_caddy)".to_owned()
        }
        Action::WriteCertificates(Call::Err) => {
            "watcher: write_certificate_files fails: Err(BeforeServing) (apply_caddy)".to_owned()
        }
        Action::Load(load) => {
            let Pc::Load { admin: with_admin } = before.pc else {
                unreachable!("Load at {:?}", before.pc)
            };
            let applying = before.applying(with_admin);
            let marker = marked(before.marker);
            match load {
                Load::Ok if with_admin => format!(
                    "watcher: caddy::load({applying:?}@{marker}) through the admin succeeds: the GET of /config/'s ETag and the POST with If-Match on {} (apply_caddy, AdminClient::load)",
                    fenced(Some(before.caddy.running()))
                ),
                Load::Ok => format!(
                    "watcher: caddy::load({applying:?}@{marker}) without the admin renders it (apply_caddy)"
                ),
                Load::Refused => format!(
                    "watcher: caddy::load({applying:?}@{marker}) refused by the admin: Err(BeforeServing(Admin)), so find_refused runs (apply_caddy, watch_caddy)"
                ),
                Load::Failed => format!(
                    "watcher: caddy::load({applying:?}@{marker}) fails short of Caddy: Err(BeforeServing(Http)), Applied::MayHaveLanded (apply_caddy)"
                ),
                Load::Lost => format!(
                    "watcher: caddy::load({applying:?}@{marker}): Caddy reads the body {} and the answer is lost under ADMIN_TIMEOUT: Err(BeforeServing(Http)), Applied::MayHaveLanded (apply_caddy, AdminClient::load)",
                    if model.broken.loads_without_if_match {
                        "without If-Match".to_owned()
                    } else {
                        format!("with If-Match on {}", fenced(Some(before.caddy.running())))
                    }
                ),
                Load::Superseded => format!(
                    "watcher: caddy::load({applying:?}@{marker}): the lost load lands between the GET and the POST, so If-Match fails with 412: Err(BeforeServing(Superseded)), Applied::MayHaveLanded (apply_caddy, AdminClient::load)"
                ),
            }
        }
        Action::WriteCaddyfile(write) => {
            let Pc::WriteCaddyfile { admin: with_admin } = before.pc else {
                unreachable!("WriteCaddyfile at {:?}", before.pc)
            };
            let applying = before.applying(with_admin);
            let marker = marked(before.marker);
            let error = if with_admin { "AfterServing" } else { "BeforeServing" };
            match write {
                Write::Ok => {
                    format!("watcher: caddy::write_config writes {applying:?}@{marker} (apply_caddy)")
                }
                Write::FailedBeforeReplacing => format!(
                    "watcher: caddy::write_config fails {} before the rename: Err({error}), the Caddyfile still holds {:?} (apply_caddy, filesystem::atomic_write)",
                    admin(with_admin),
                    before.caddy.caddyfile
                ),
                Write::FailedAfterReplacing => format!(
                    "watcher: caddy::write_config fails {} after the rename, in the directory sync or set_ployz_group: Err({error}), the Caddyfile now holds {applying:?}@{marker} (apply_caddy, filesystem::atomic_write, caddy::write_config)",
                    admin(with_admin)
                ),
            }
        }
        Action::RemoveStale(Call::Ok) => {
            "watcher: remove_stale_certificate_files succeeds: Ok (apply_caddy)".to_owned()
        }
        Action::RemoveStale(Call::Err) => {
            "watcher: remove_stale_certificate_files fails: Err(AfterServing), the Caddyfile is written (apply_caddy)".to_owned()
        }
        Action::ProbeLoaded(Call::Ok) => format!(
            "watcher: admin.loaded_certificates() replaces `accepted` with what Caddy serves (find_refused): c accepted = {}",
            before.caddy.serves.pins_c()
        ),
        Action::ProbeLoaded(Call::Err) => {
            "watcher: admin.loaded_certificates() fails, `accepted` stays (find_refused)".to_owned()
        }
        Action::ProbeWithout(load) => {
            let without = before.derived().without_c();
            match load {
                Load::Ok => format!(
                    "watcher: caddy::load(without(projection, suspects)) with a fresh marker loads {without:?} (find_refused)"
                ),
                Load::Refused => {
                    "watcher: the admin refuses caddy::load(without(projection, suspects)): Probe::Unchanged (find_refused)".to_owned()
                }
                Load::Failed => {
                    "watcher: caddy::load(without(projection, suspects)) fails short of Caddy: Probe::Reloaded (find_refused)".to_owned()
                }
                Load::Lost => format!(
                    "watcher: caddy::load(without(projection, suspects)): Caddy reads {without:?} and the answer is lost: Probe::Reloaded (find_refused, AdminClient::load)"
                ),
                Load::Superseded => unreachable!("find_refused's loads are never superseded"),
            }
        }
        Action::ProbeCandidate(Load::Ok) => {
            "watcher: the candidate with c loads: accept(projection), Probe::Reloaded (find_refused)".to_owned()
        }
        Action::ProbeCandidate(Load::Refused) => {
            "watcher: the candidate with c is refused twice: c quarantined, accept(without c), Probe::Refused (find_refused)".to_owned()
        }
        Action::ProbeCandidate(Load::Failed) => {
            "watcher: the candidate with c fails short of Caddy: break, accept(without c), Probe::Reloaded (find_refused)".to_owned()
        }
        Action::ProbeCandidate(Load::Lost) => format!(
            "watcher: the candidate with c: Caddy reads {:?} and the answer is lost: break, accept(without c), Probe::Reloaded (find_refused, AdminClient::load)",
            before.derived()
        ),
        Action::ProbeCandidate(Load::Superseded) => {
            unreachable!("find_refused's loads are never superseded")
        }
        Action::Settle => {
            let Pc::Settle { applied, probe } = before.pc else {
                unreachable!("Settle at {:?}", before.pc)
            };
            let arm = match probe {
                None => "no probe without the admin",
                Some(Probe::Unchanged) => "Probe::Unchanged",
                Some(Probe::Reloaded) => "Probe::Reloaded",
                Some(Probe::Refused) if model.broken.refused_probe_skips_the_record => {
                    "Probe::Refused: the load is forgotten and the watcher `continue`s"
                }
                Some(Probe::Refused) => "Probe::Refused, which records, then `continue`s",
            };
            format!(
                "watcher: {arm}; the {applied:?} arm {} (watch_caddy)",
                admin(probe.is_some())
            )
        }
        Action::Reconnect => format!(
            "watcher: connect() again after the write: {} (watch_caddy)",
            if before.no_caddy() || model.broken.skips_the_reconnect {
                "Ok(None): PassOutcome::Written"
            } else {
                "Caddy started: PassOutcome::CaddyStarted"
            }
        ),
        Action::ReadAfter(call) => match call {
            Call::Ok => format!(
                "watcher: admin.marker() after the load reads {}: live; an Ok load whose marker Caddy no longer runs is Err(Unconfirmed) (watch_caddy)",
                marked(before.caddy.marker)
            ),
            Call::Err => "watcher: admin.marker() after the load fails, read as None (watch_caddy)".to_owned(),
        },
        Action::Record => {
            let Pc::Record { pass, .. } = before.pc else {
                unreachable!("Record at {:?}", before.pc)
            };
            let mut after = *before;
            model.step(&mut after, action);
            let ends = if pass.derives_again() {
                "derives again at once"
            } else if after.published {
                "Ok: publish_route_acks"
            } else {
                "Err: wait_before_retry"
            };
            if model.keeps(&before.load, pass) {
                format!(
                    "watcher: load.after({:?}) keeps {}: the refused load is of the running caddy {:?} and the Caddyfile holds it (CaddyLoad::refused_by); {ends}",
                    before.ends(),
                    load_as(&after.load),
                    before.caddy.container,
                )
            } else {
                format!(
                    "watcher: load.after({:?}) leaves {}, and claim({}) is the record write; {ends} (CaddyLoad::after, claim)",
                    before.ends(),
                    load_as(&after.load),
                    pass.through_admin(),
                )
            }
        }
        Action::Land => {
            let pending = before.caddy.pending.expect("a lost load");
            format!(
                "caddy: applies the lost load {:?}@{} under its config lock{}",
                pending.config,
                marked(Some(pending.marker)),
                pending.fence.map_or_else(
                    || ", which carries no If-Match".to_owned(),
                    |fence| format!(", its If-Match on {} still current", fenced(Some(fence)))
                )
            )
        }
        Action::Restart if before.pc == Pc::Wait => format!(
            "caddy: container {:?} restarts in place under the same id and serves its Caddyfile, {:?}@{}",
            before.caddy.container,
            before.caddy.caddyfile,
            marked(before.caddy.file_marker)
        ),
        Action::Restart => format!(
            "caddy: container {:?} restarts in place between caddy::load and write_caddyfile and serves its Caddyfile, {:?}@{}",
            before.caddy.container,
            before.caddy.caddyfile,
            marked(before.caddy.file_marker)
        ),
        Action::Replace => format!(
            "caddy: a new container replaces {:?} and serves the Caddyfile, {:?}@{}",
            before.caddy.container,
            before.caddy.caddyfile,
            marked(before.caddy.file_marker)
        ),
        Action::Stop => "caddy: the process stops".to_owned(),
        Action::Start => format!(
            "caddy: the process starts{} and serves the Caddyfile, {:?}@{}",
            if before.pc == Pc::Wait {
                ""
            } else {
                " between connect and write_caddyfile"
            },
            before.caddy.caddyfile,
            marked(before.caddy.file_marker)
        ),
        Action::Change(projection) => {
            format!("store: the containers or certificates change; the next pass derives {projection:?}")
        }
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{self, Narrated, breaks, check, last};

    type Path = harness::Path<CaddyLoad>;

    impl Narrated for CaddyLoad {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(self, path)
        }
    }

    fn took(path: &Path, action: Action) -> bool {
        path.iter().any(|(_, taken)| *taken == Some(action))
    }

    /// `action` was taken from a state matching `at`.
    fn took_at(path: &Path, action: Action, at: fn(&State) -> bool) -> bool {
        path.iter()
            .any(|(state, taken)| *taken == Some(action) && at(state))
    }

    /// The claim at rest is not what Caddy serves.
    fn mis_claims(state: &State) {
        assert!(state.at_rest());
        assert!(
            state
                .addresses
                .is_some_and(|claim| claim != state.caddy.serves)
        );
    }

    /// The claim at rest names a config Caddy does not serve.
    fn over_claims(state: &State) {
        assert!(state.at_rest());
        assert!(matches!(state.addresses, Some(Served::Config(_))));
        assert_ne!(state.addresses, Some(state.caddy.serves));
    }

    /// The acks the last pass published name copies Caddy does not dial.
    fn over_acks(state: &State) {
        assert_eq!(state.pc, Pc::Wait);
        assert!(state.published);
        assert!(!state.acks_served());
    }

    fn broken(broken: Broken, model: CaddyLoad) -> CaddyLoad {
        CaddyLoad { broken, ..model }
    }

    /// Finding 1 (#2787), closed. Without the Caddyfile in the keep rule and without
    /// `read_back`: Caddy loads P1 through its admin, then `write_config` fails before its
    /// rename, so the Caddyfile still holds P0 while the claim names P1 and `recorded_by`
    /// names the container. Caddy restarts in place under the same id and serves P0. The
    /// retry fails before serving, and the keep rule finds `recorded_by == caddy`, so the
    /// claim stays P1. `read_back` closes this path on its own, since the restarted Caddy
    /// runs the file's marker.
    #[test]
    fn the_keep_rule_needs_the_caddyfile() {
        let path = breaks(
            broken(
                Broken {
                    keep_ignores_the_caddyfile: true,
                    skips_read_back: true,
                    ..Broken::default()
                },
                CaddyLoad {
                    restarts: true,
                    ..CaddyLoad::QUIET
                },
            ),
            CLAIM_SERVED,
        );
        let last = last(&path);
        over_claims(&last);
        assert!(took(
            &path,
            Action::WriteCaddyfile(Write::FailedBeforeReplacing)
        ));
        assert!(took_at(&path, Action::Restart, |state| state.pc == Pc::Wait));
        assert_eq!(last.recorded_by(), Some(last.caddy.container));
        assert_eq!(last.caddy.caddyfile, Config::P0);
        assert_eq!(last.caddy.serves, Served::Config(Config::P0));
        assert_eq!(last.addresses, Some(Served::Config(Config::P1)));
    }

    /// Finding 2, closed. Without the record write before `Probe::Refused`'s
    /// `continue`: the admin refuses a load of P1, the probe loads `P1WithoutC` and
    /// quarantines `c`, and the pass re-derives with the claim from before the probe
    /// standing while Caddy serves the probe config. The next read fails, and its `Err`
    /// arm only logs, so the watcher waits on that claim: here `Some(nothing)`, from a pass
    /// that found Caddy stopped.
    #[test]
    fn a_refused_probe_must_record_before_it_rederives() {
        let path = breaks(
            broken(
                Broken {
                    refused_probe_skips_the_record: true,
                    ..Broken::default()
                },
                CaddyLoad {
                    reads_fail: true,
                    ..CaddyLoad::QUIET
                },
            ),
            CLAIM_SERVED,
        );
        let last = last(&path);
        mis_claims(&last);
        assert!(took(&path, Action::Load(Load::Refused)));
        assert!(took(&path, Action::ProbeCandidate(Load::Refused)));
        assert!(took(&path, Action::Read(Call::Err)));
        assert!(last.certificates.refused_c);
        assert_eq!(last.caddy.serves, Served::Config(Config::P1WithoutC));
    }

    /// Finding 3, closed. A load whose answer is lost leaves `Applied::MayHaveLanded`, which
    /// leaves `CaddyLoad::Unapplied`, and `If-Match` lets it land only while Caddy runs
    /// the config it read, which the watcher's next load replaces. So with loads that lose
    /// their answers and land at any later step, every property holds and every
    /// `sometimes` is reached.
    #[test]
    fn current_code_holds_when_a_load_loses_its_answer() {
        let checker = check(CaddyLoad {
            loads_lost: true,
            ..CaddyLoad::QUIET
        });
        println!("lost loads: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// The old path of finding 3, with a lost load read as `BeforeServing` with Caddy
    /// unchanged: Caddy confirms P1, the projection changes to P0, and the load of P0
    /// loses its answer. No probe runs, the keep rule keeps the claim of P1, and the lost
    /// load lands while the watcher waits, under its `If-Match`.
    #[test]
    fn a_lost_load_must_leave_the_claim_unknown() {
        let model = broken(
            Broken {
                unknown_reads_as_unchanged: true,
                ..Broken::default()
            },
            CaddyLoad {
                loads_lost: true,
                ..CaddyLoad::QUIET
            },
        );
        let path = breaks(model, CLAIM_SERVED);
        let state = last(&path);
        over_claims(&state);
        assert!(took(&path, Action::Load(Load::Lost)));
        assert!(took(&path, Action::Land));
        assert_eq!(state.recorded_by(), Some(state.caddy.container));
        let path = breaks(model, ACKS_SERVED);
        over_acks(&last(&path));
        assert!(took(&path, Action::Land));
    }

    /// Without `If-Match`, a load whose answer was lost lands after the watcher's next
    /// load, which it confirmed and acked, so Caddy serves the older load with no event the
    /// watcher reads.
    #[test]
    fn a_lost_load_must_carry_if_match() {
        let model = broken(
            Broken {
                loads_without_if_match: true,
                ..Broken::default()
            },
            CaddyLoad {
                loads_lost: true,
                ..CaddyLoad::QUIET
            },
        );
        let path = breaks(model, CLAIM_SERVED);
        over_claims(&last(&path));
        assert!(took(&path, Action::Land));
        let path = breaks(model, ACKS_SERVED);
        over_acks(&last(&path));
        assert!(took(&path, Action::Land));
    }

    /// Caddy runs a config without a marker, as after an upgrade from an older daemon, and
    /// loads lose their answers. Every load's `If-Match` names the ETag of the whole config,
    /// so a lost load from that config is refused once the watcher's next load replaced it,
    /// and every property holds.
    #[test]
    fn current_code_holds_when_a_lost_load_was_sent_to_a_config_without_a_marker() {
        let checker = check(CaddyLoad {
            loads_lost: true,
            unmarked: true,
            ..CaddyLoad::QUIET
        });
        println!(
            "lost loads from an unmarked config: {} states",
            checker.unique_state_count()
        );
        checker.assert_properties();
    }

    /// The old path of the unmarked finding, with `If-Match` on the marker's ETag alone, as
    /// at `08c5c69b40`: a config without a marker gave the GET a 400, so the load went
    /// without `If-Match`. Its answer is lost, the next load takes and is confirmed, and
    /// the lost load lands while the pass records, so the pass acks and claims a config
    /// Caddy no longer runs.
    #[test]
    fn a_load_to_an_unmarked_config_must_carry_if_match() {
        let path = breaks(
            broken(
                Broken {
                    loads_without_if_match: true,
                    ..Broken::default()
                },
                CaddyLoad {
                    loads_lost: true,
                    unmarked: true,
                    ..CaddyLoad::QUIET
                },
            ),
            ACKS_SERVED,
        );
        let last = last(&path);
        over_acks(&last);
        over_claims(&last);
        assert!(took(&path, Action::Land));
    }

    /// Where the code holds: with Caddy restarting in place between passes and reads
    /// failing, every property holds and every `sometimes` is reached.
    #[test]
    fn current_code_holds_while_caddy_restarts_between_passes_and_reads_fail() {
        let checker = check(CaddyLoad {
            restarts: true,
            reads_fail: true,
            ..CaddyLoad::QUIET
        });
        println!(
            "restarts and failed reads: {} states",
            checker.unique_state_count()
        );
        checker.assert_properties();
    }

    /// #2787, closed. Caddy restarting in place between `caddy::load` and `write_config`
    /// serves the older Caddyfile and its marker, so the marker read after the load drops
    /// it and the pass fails without acks; a Caddy that starts between `connect` and the
    /// write without the admin is found by the `connect` after it. Every property holds.
    #[test]
    fn current_code_holds_when_caddy_restarts_between_the_load_and_the_caddyfile_write() {
        let checker = check(CaddyLoad {
            restarts_mid_apply: true,
            ..CaddyLoad::QUIET
        });
        println!(
            "mid-apply restarts: {} states",
            checker.unique_state_count()
        );
        checker.assert_properties();
    }

    /// The old path of #2787, without `read_back`: Caddy restarts in place between the
    /// load of P1 and the write, so it serves P0 while the write lands P1 and the pass
    /// claims and acks P1. Every later pass skips the admin on the last load.
    #[test]
    fn the_load_must_be_read_back() {
        let model = broken(
            Broken {
                skips_read_back: true,
                ..Broken::default()
            },
            CaddyLoad {
                restarts_mid_apply: true,
                ..CaddyLoad::QUIET
            },
        );
        let path = breaks(model, CLAIM_SERVED);
        let state = last(&path);
        over_claims(&state);
        assert!(took_at(&path, Action::Restart, |state| {
            matches!(state.pc, Pc::WriteCaddyfile { admin: true })
        }));
        assert!(took(&path, Action::WriteCaddyfile(Write::Ok)));
        assert_eq!(state.caddy.serves, Served::Config(Config::P0));
        assert_eq!(state.caddy.caddyfile, Config::P1);
        let path = breaks(model, ACKS_SERVED);
        over_acks(&last(&path));
        assert!(took_at(&path, Action::Restart, |state| {
            matches!(state.pc, Pc::WriteCaddyfile { admin: true })
        }));
    }

    /// Without the `connect` after a write without the admin, a Caddy that started between
    /// `connect` and the write serves the file the write replaced while the pass acks the
    /// new one.
    #[test]
    fn a_write_without_the_admin_must_connect_again() {
        let path = breaks(
            broken(
                Broken {
                    skips_the_reconnect: true,
                    ..Broken::default()
                },
                CaddyLoad {
                    restarts_mid_apply: true,
                    ..CaddyLoad::QUIET
                },
            ),
            ACKS_SERVED,
        );
        over_acks(&last(&path));
        assert!(took_at(&path, Action::Start, |state| {
            matches!(state.pc, Pc::WriteCaddyfile { admin: false })
        }));
    }

    /// Every `sometimes` needs what it names. With every bound on, each coverage row
    /// is reached; with the row's `omit` taken out of the model, it is not, so no
    /// other path satisfies its predicate. A row that stays reached is vacuous: its
    /// predicate is looser than its name.
    #[test]
    fn every_sometimes_needs_what_it_names() {
        let all = CaddyLoad {
            restarts: true,
            restarts_mid_apply: true,
            reads_fail: true,
            loads_lost: true,
            unmarked: true,
            ..CaddyLoad::QUIET
        };
        let checker = check(all);
        println!("all bounds on: {} states", checker.unique_state_count());
        checker.assert_properties();
        for row in COVERAGE {
            assert!((row.on)(&all), "{} is off with every bound on", row.name);
        }
        let cuts = harness::assert_omissions(COVERAGE, &all, |model, omit| CaddyLoad {
            omit: Some(omit),
            ..*model
        });
        for cut in cuts {
            println!("{cut}");
        }
    }

    /// Without `Probe::Reloaded` leaving `CaddyLoad::Unapplied`, the keep rule finds
    /// the recording container and keeps a claim the probe itself replaced. The marker
    /// read after the probe drops that load on its own, so the guard shows its worth with
    /// `read_back` out.
    #[test]
    fn a_reloaded_probe_must_clear_the_recording_caddy() {
        let path = breaks(
            broken(
                Broken {
                    reloaded_keeps_recorded_by: true,
                    skips_read_back: true,
                    ..Broken::default()
                },
                CaddyLoad {
                    restarts: true,
                    reads_fail: true,
                    ..CaddyLoad::QUIET
                },
            ),
            CLAIM_SERVED,
        );
        let last = last(&path);
        over_claims(&last);
        assert!(took(&path, Action::ProbeWithout(Load::Ok)));
        assert_eq!(last.recorded_by(), Some(last.caddy.container));
    }

    /// Without `recorded_by == caddy` in the keep rule, a new container that started
    /// from a stale Caddyfile inherits the old container's claim on its first
    /// refusal. The Caddyfile check and `read_back` each cover this on their own, so the
    /// guard shows its worth with both out, restarts out and the admin always answering,
    /// where the code holds with the guard and breaks without it. With the admin silent,
    /// an `Unanswered` pass keeps a stale load across a stop and start that only
    /// `read_back` catches.
    #[test]
    fn the_keep_rule_needs_the_recording_container() {
        let model = CaddyLoad {
            reads_fail: true,
            broken: Broken {
                keep_ignores_the_caddyfile: true,
                skips_read_back: true,
                ..Broken::default()
            },
            omit: Some(Omit::Actions(&[
                Action::Connect(Admin::Err),
                Action::Marker(Call::Err),
            ])),
            ..CaddyLoad::QUIET
        };
        let checker = check(model);
        println!(
            "keep rule without the Caddyfile or read_back, no restart: {} states",
            checker.unique_state_count()
        );
        for property in [CLAIM_SERVED, CLAIM_CONFIRMED, ACKS_SERVED] {
            assert!(checker.discovery(property).is_none(), "{property} breaks");
        }
        let path = breaks(
            CaddyLoad {
                broken: Broken {
                    keep_ignores_the_container: true,
                    ..model.broken
                },
                ..model
            },
            CLAIM_SERVED,
        );
        let last = last(&path);
        over_claims(&last);
        assert!(took(&path, Action::Replace));
        assert_eq!(last.recorded_by(), Some(Container::X));
        assert_eq!(last.caddy.container, Container::Y);
    }

    /// Without `if !through_admin` in `CaddyLoad::claim`, a pass that never reached
    /// the admin, because `connect` failed or found no Caddy, claims the projection's
    /// addresses while Caddy serves what it last loaded or nothing.
    #[test]
    fn the_record_needs_the_admins_confirmation() {
        let path = breaks(
            broken(
                Broken {
                    claims_without_admin: true,
                    ..Broken::default()
                },
                CaddyLoad {
                    restarts: true,
                    reads_fail: true,
                    ..CaddyLoad::QUIET
                },
            ),
            CLAIM_SERVED,
        );
        let last = last(&path);
        over_claims(&last);
        assert!(
            took(&path, Action::Connect(Admin::None)) || took(&path, Action::Connect(Admin::Err))
        );
        assert_eq!(last.recorded_by(), None);
    }
}
