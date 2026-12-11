//! Observer-local ingress derivation, watching, and shared filesystem state.

use ployz_core::{
    CertificateHost, ContainerAddress, ContainerId, ContainerObservation, HttpProtocol,
    IngressHost, KeptNames, Machine, MachineId, PortPublication, ProxyRoutes, QualifiedService,
    Region, ServiceContainer, ServingContainer, service_containers,
};
use ployz_decide::caddy_load::{
    self as load, Applied, CaddyFile, Input, Probe, RouteEvidence, Through,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    backoff::Doubling,
    corrosion::{
        CertificateRow, ChangeWatch, ClusterContext, ClusterLink, Debounce,
        Error as CorrosionError, MachineView, MachinesSnapshot, ProxyState, ReplicatedStore,
        Subscription, Wake, WatchPolicy,
    },
    filesystem::set_ployz_group,
    reach::Reach,
    route_acks::load_down,
};

/// The run dir's subdirectory the Ingress Proxy's runtime mount shows.
const RUNTIME_DIR: &str = "ingress";
/// Where the Ingress Proxy's runtime mount holds the access log, relative to that mount.
const ACCESS_LOG: &str = "requests/access.log";

/// The access log the Ingress Proxy writes, as the daemon sees it under its `run_dir`.
pub(crate) fn access_log_path(run_dir: &Path) -> PathBuf {
    run_dir.join(RUNTIME_DIR).join(ACCESS_LOG)
}
const WATCH_DEBOUNCE: Duration = Duration::from_millis(40);
/// Longest a steady stream of changes can defer a pass; the quiet window resets, this does not.
const WATCH_DEBOUNCE_LIMIT: Duration = Duration::from_millis(300);
const WATCH_RETRY: Duration = Duration::from_millis(250);
const WATCH_RETRY_MAX: Duration = Duration::from_secs(4);
/// Subscriptions wake a pass within the debounce, so this only re-reads a table whose
/// change was missed.
pub(crate) const WATCH_RESNAPSHOT: Duration = Duration::from_secs(30);
/// How often membership is sampled; only a changed Down set re-reads the tables.
pub(crate) const DOWN_CHECK: Duration = Duration::from_secs(5);

pub mod caddy;
mod certificates;
mod error_page;
mod hints;
pub mod login;
mod projection;
mod publication_trace;
mod withheld;

pub use hints::{HINT_TTL, RouteHints};

use caddy::{CaddyAdmin, Marker};
use certificates::{remove_stale_certificate_files, write_certificate_files};
use projection::{IngressProjection, prepare_directory};
use withheld::Withheld;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PublishedRoutes {
    pub count: u64,
    pub evidence: RouteEvidence<QualifiedService, ContainerId>,
    /// `None` while this process can't confirm what Caddy serves.
    pub addresses: Option<BTreeMap<QualifiedService, BTreeMap<ContainerId, ContainerAddress>>>,
    pub with_door: Option<BTreeMap<QualifiedService, BTreeSet<ContainerId>>>,
}

/// Run the Caddy watcher over `link`, with its files under the daemon's `data_dir` and
/// the Ingress Proxy's runtime mount at `runtime_dir`.
#[expect(clippy::too_many_arguments, reason = "daemon plane wiring")]
pub async fn run(
    machine: Machine,
    link: ClusterLink,
    data_dir: PathBuf,
    runtime_dir: PathBuf,
    host: caddy::CaddyHost,
    route_publishes: watch::Sender<PublishedRoutes>,
    route_hints: RouteHints,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let local = machine.id;
    let ClusterLink {
        context: ClusterContext { replicated, admin },
        view: machines,
    } = link;
    caddy::prepare_origin_directory(&runtime_dir.join("tunnel"))?;
    caddy::run_with_view(
        machine,
        replicated,
        machines.clone(),
        move || {
            let machines = machines.clone();
            let admin = admin.clone();
            async move { load_down(&machines, &admin, &local).await }
        },
        caddy::config_path(&data_dir),
        runtime_dir.join("caddy/admin.sock"),
        host,
        route_publishes,
        route_hints,
        shutdown,
    )
    .await
}

/// True when no Caddy can serve on this Machine: every ingress container here is stopped,
/// or it has none and takes no ingress.
fn serves_nothing(
    machine: &MachineId,
    takes_ingress: bool,
    containers: &[ServiceContainer],
) -> bool {
    let mut local = containers
        .iter()
        .map(ServiceContainer::as_observation)
        .filter(|observation| observation.machine_id == *machine && observation.is_system_ingress())
        .peekable();
    if local.peek().is_none() {
        return !takes_ingress;
    }
    local.all(|observation| observation.runtime.at_rest())
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ProxyRow {
    Unread,
    Serving,
    Disabled,
}

/// What a pass reads from the Machines table: whether this Machine takes ingress, and each
/// Machine's Region.
#[derive(Clone, Eq, PartialEq)]
struct MachineFacts {
    takes_ingress: bool,
    regions: BTreeMap<MachineId, Region>,
}

impl MachineFacts {
    /// Before the view has read the table, this Machine takes ingress and no Region is known.
    fn of(snapshot: &MachinesSnapshot, local: &MachineId) -> Self {
        let Some(viewed) = snapshot else {
            return Self {
                takes_ingress: true,
                regions: BTreeMap::new(),
            };
        };
        Self {
            takes_ingress: !matches!(
                viewed.get(local),
                Some(Machine {
                    accepts_ingress: false,
                    ..
                })
            ),
            regions: viewed
                .observations
                .iter()
                .map(|row| (row.id, Region::of(row)))
                .collect(),
        }
    }
}

fn newest_local_ingress(machine: &Machine, containers: &[ServiceContainer]) -> Option<ContainerId> {
    local_ingress(machine, containers).map(|container| container.as_observation().container_id)
}

fn local_ingress<'container>(
    machine: &Machine,
    containers: &'container [ServiceContainer],
) -> Option<&'container ServiceContainer> {
    containers
        .iter()
        .filter(|container| {
            let observation = container.as_observation();
            observation.machine_id == machine.id && observation.is_system_ingress()
        })
        .max_by_key(|container| container.as_observation().recency_key())
}

#[derive(Eq, PartialEq)]
struct CaddyInput {
    projection: IngressProjection,
    caddy: Option<ContainerId>,
    marker: caddy::Marker,
}

impl Input for CaddyInput {
    type Caddy = ContainerId;
    type Marker = caddy::Marker;

    /// Whether `other` serves what this does. The trace page's values are left out: a
    /// Container's start or removal changes them while every route stays, and a reload
    /// for them alone would clear Caddy's passive health counts, so the page keeps its
    /// values until a route changes (#2522).
    fn serves_as(&self, other: &Self) -> bool {
        let Self {
            projection,
            caddy,
            marker: _,
        } = self;
        let IngressProjection {
            machine,
            sites,
            traces: _,
        } = projection;
        *caddy == other.caddy
            && *machine == other.projection.machine
            && *sites == other.projection.sites
    }

    fn caddy(&self) -> Option<&ContainerId> {
        self.caddy.as_ref()
    }

    fn marker(&self) -> &caddy::Marker {
        &self.marker
    }
}

type RoutedAddresses = BTreeMap<QualifiedService, BTreeMap<ContainerId, ContainerAddress>>;
type AckedCopies = BTreeMap<QualifiedService, BTreeSet<ContainerId>>;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Served {
    public: RoutedAddresses,
    with_door: BTreeMap<QualifiedService, BTreeSet<ContainerId>>,
}

type CaddyLoad = load::CaddyLoad<CaddyInput, Served>;
type PassOutcome = load::PassOutcome<CaddyInput, Served>;

struct Attempt {
    pass: PassOutcome,
    result: Result<(), ApplyError>,
    settles: AckedCopies,
}

/// Certificates by file stem: those Caddy loaded last, and those it refused with its reason.
/// A stem names one site's material, so new material for a refused site is tried again.
#[derive(Default)]
struct CaddyCertificates {
    accepted: BTreeSet<String>,
    refused: BTreeMap<String, String>,
}

impl CaddyCertificates {
    /// `projection` without the certificates Caddy has not loaded.
    fn loaded_only(&self, projection: &IngressProjection) -> IngressProjection {
        let unloaded = projection
            .pinned_stems()
            .filter(|stem| !self.accepted.contains(stem));
        projection.clone().withhold(&Withheld::unloaded(unloaded))
    }

    /// Leave each refused site out, so one site's certificate never blocks the rest of the
    /// config, and forget a refusal whose site no longer pins that material.
    fn quarantine(&mut self, projection: IngressProjection) -> IngressProjection {
        let current: BTreeSet<_> = projection.pinned_stems().collect();
        self.refused.retain(|stem, _| current.contains(stem));
        projection.withhold(&Withheld::refused(&self.refused))
    }

    fn accept(&mut self, projection: &IngressProjection) {
        self.accepted = projection.pinned_stems().collect();
    }

    /// After Caddy refuses `projection`, load it without the certificates Caddy has not loaded
    /// before, then add those back one at a time.
    async fn find_refused<A: CaddyAdmin>(
        &mut self,
        projection: &IngressProjection,
        admin: &A,
    ) -> Probe {
        // What Caddy runs now is what it accepted, so only other material is suspect.
        if let Ok(loaded) = admin.loaded_certificates().await {
            self.accepted = loaded;
        }
        let suspects: Vec<_> = projection
            .pinned_stems()
            .filter(|stem| !self.accepted.contains(stem))
            .collect();
        let mut excluded: BTreeSet<_> = suspects.iter().cloned().collect();
        if excluded.is_empty() {
            return Probe::Unchanged;
        }
        match caddy::load(
            &without(projection, &excluded),
            &Marker::fresh(),
            Some(admin),
        )
        .await
        {
            Ok(_) => {}
            Err(
                caddy::Error::Admin(_)
                | caddy::Error::Io(_)
                | caddy::Error::Json(_)
                | caddy::Error::Unconfirmed(_),
            ) => return Probe::Unchanged,
            Err(caddy::Error::Http(_) | caddy::Error::Superseded) => return Probe::Reloaded,
        }
        let mut refused = false;
        for stem in suspects {
            excluded.remove(&stem);
            let candidate = without(projection, &excluded);
            let mut loaded = caddy::load(&candidate, &Marker::fresh(), Some(admin)).await;
            if matches!(loaded, Err(caddy::Error::Admin(_))) {
                // A refusal is quarantined until the material changes, so a one-off must repeat.
                loaded = caddy::load(&candidate, &Marker::fresh(), Some(admin)).await;
            }
            match loaded {
                Ok(_) => {}
                Err(caddy::Error::Admin(error)) => {
                    tracing::warn!(
                        certificate = %stem,
                        %error,
                        "Caddy refused a certificate; its site is left out until the material changes"
                    );
                    excluded.insert(stem.clone());
                    self.refused.insert(stem, error);
                    refused = true;
                }
                Err(_) => {
                    excluded.insert(stem);
                    break;
                }
            }
        }
        self.accept(&without(projection, &excluded));
        if refused {
            Probe::Refused
        } else {
            Probe::Reloaded
        }
    }
}

/// `projection` with the pinned certificates named in `excluded` left out.
fn without(projection: &IngressProjection, excluded: &BTreeSet<String>) -> IngressProjection {
    projection
        .clone()
        .withhold(&Withheld::unloaded(excluded.iter().cloned()))
}

/// Watch replicated ingress inputs and concretely apply changed projections to Caddy.
///
/// # Errors
///
/// Returns when connecting to Caddy administration fails. Replicated-store
/// subscription failures are retried until shutdown.
#[cfg(test)]
pub(crate) async fn watch_caddy<A: CaddyAdmin, Connect, ConnectFuture, LoadDown, DownFuture>(
    machine: Machine,
    replicated: ReplicatedStore,
    load_down: LoadDown,
    config_file: PathBuf,
    route_publishes: watch::Sender<PublishedRoutes>,
    shutdown: CancellationToken,
    connect: Connect,
) -> io::Result<()>
where
    Connect: FnMut() -> ConnectFuture,
    ConnectFuture: Future<Output = Result<Option<A>, caddy::Error>>,
    LoadDown: FnMut() -> DownFuture,
    DownFuture: Future<Output = Result<BTreeSet<MachineId>, CorrosionError>>,
{
    let machines = MachineView::start(replicated.clone(), shutdown.child_token());
    watch_caddy_with_hints(
        machine,
        replicated,
        machines,
        load_down,
        config_file,
        route_publishes,
        RouteHints::default(),
        shutdown,
        connect,
    )
    .await
}

#[expect(clippy::too_many_arguments, reason = "internal ingress watch loop")]
pub(crate) async fn watch_caddy_with_hints<
    A: CaddyAdmin,
    Connect,
    ConnectFuture,
    LoadDown,
    DownFuture,
>(
    machine: Machine,
    replicated: ReplicatedStore,
    machines: MachineView,
    mut load_down: LoadDown,
    config_file: PathBuf,
    route_publishes: watch::Sender<PublishedRoutes>,
    route_hints: RouteHints,
    shutdown: CancellationToken,
    mut connect: Connect,
) -> io::Result<()>
where
    Connect: FnMut() -> ConnectFuture,
    ConnectFuture: Future<Output = Result<Option<A>, caddy::Error>>,
    LoadDown: FnMut() -> DownFuture,
    DownFuture: Future<Output = Result<BTreeSet<MachineId>, CorrosionError>>,
{
    // Every Caddy reload clears passive health counts and re-arms a dead upstream, so an
    // unchanged input is never reloaded.
    let mut load = CaddyLoad::Unapplied;
    let mut proxy = ProxyRow::Unread;
    let mut reach = Reach::new(machine.id);
    // Every name this process has seen run signed. Never shrinks, so a read that misses a
    // row or copy frees no name.
    let mut kept = KeptNames::default();
    let mut certificates = CaddyCertificates::default();
    let mut retry = Doubling::between(WATCH_RETRY, WATCH_RETRY_MAX);
    let mut machine_rows = machines.watch();
    let mut down_check =
        tokio::time::interval_at(tokio::time::Instant::now() + DOWN_CHECK, DOWN_CHECK);
    down_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut changes = ChangeWatch::new(
        "ingress",
        || {
            let replicated = replicated.clone();
            async move {
                Ok(vec![
                    replicated.subscribe_container_changes().await?,
                    replicated.subscribe_certificate_changes().await?,
                    replicated.subscribe_signed_service_changes().await?,
                ])
            }
        },
        WatchPolicy {
            debounce: Some(Debounce {
                quiet: WATCH_DEBOUNCE,
                limit: WATCH_DEBOUNCE_LIMIT,
                settle_snapshots: true,
            }),
            refresh: WATCH_RESNAPSHOT,
            retry: WATCH_RETRY,
        },
        shutdown.clone(),
    );
    // The first wake is the subscriptions opening, so the first pass reads after they exist.
    if changes.next().await == Wake::Shutdown {
        return Ok(());
    }
    loop {
        reach.update_down(load_down().await);
        // Read each pass, since turning the role off or changing a Server's Region doesn't
        // restart the daemon.
        let facts = MachineFacts::of(&machine_rows.borrow_and_update(), &machine.id);
        let takes_ingress = facts.takes_ingress;
        if proxy == ProxyRow::Unread {
            match replicated.proxy_disabled(&machine.id).await {
                Ok(disabled) => {
                    proxy = if disabled {
                        ProxyRow::Disabled
                    } else {
                        ProxyRow::Serving
                    };
                }
                Err(error) => {
                    eprintln!(
                        "failed to read whether this Machine's Ingress Proxy is disabled: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    );
                    if wait_before_retry(&mut retry, &shutdown).await {
                        continue;
                    }
                    return Ok(());
                }
            }
        }
        // Names before Containers: a signed copy that lands after them is kept by its own
        // observation.
        let names = replicated.signed_services().await;
        let input = match (
            names,
            replicated.containers().await,
            replicated.certificate_state().await,
        ) {
            (Ok(names), Ok(mut containers), Ok(rows)) => {
                kept.keep(names);
                kept.keep_signed(&containers.observations);
                route_hints.merge(&mut containers.observations);
                let incomplete = containers.incomplete_ids.into_iter().collect();
                let containers = service_containers(containers.observations);
                let (routes, projection) = next_pass(
                    &machine,
                    &containers,
                    &incomplete,
                    &rows,
                    &facts.regions,
                    &reach,
                    &kept,
                );
                let projection = certificates.quarantine(projection);
                Ok((
                    newest_local_ingress(&machine, &containers),
                    serves_nothing(&machine.id, takes_ingress, &containers),
                    served(&projection, &routes),
                    projection,
                    routes,
                ))
            }
            (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                Err(io::Error::other(error))
            }
        };
        match input {
            Ok((caddy, no_caddy, served, projection, routes)) => {
                let acked = acked_copies(&projection, &routes);
                let input = CaddyInput {
                    projection,
                    caddy,
                    marker: Marker::fresh(),
                };
                let off = if takes_ingress {
                    None
                } else {
                    Some(connect().await)
                };
                if matches!(off, Some(Ok(None))) {
                    load = CaddyLoad::Unapplied;
                    let closed = if matches!(
                        caddy::read_closed(&config_file),
                        caddy::Closed::Yes | caddy::Closed::Unreadable
                    ) {
                        Ok(())
                    } else {
                        widen(&route_publishes, &AckedCopies::new());
                        let (path, config) = (config_file.clone(), caddy::closed_config(&machine));
                        off_runtime(move || caddy::write_config(&path, &config)).await
                    };
                    let written = match closed {
                        Err(error) => Err(error.to_string()),
                        Ok(()) if proxy == ProxyRow::Disabled => Ok(()),
                        Ok(()) => replicated
                            .publish_proxy(&machine.id, ProxyState::Disabled)
                            .await
                            .map_err(|error| ployz_core::error_chain::inline(&error)),
                    };
                    if let Err(error) = written {
                        eprintln!("failed to disable this Machine's Ingress Proxy: {error}");
                        if wait_before_retry(&mut retry, &shutdown).await {
                            continue;
                        }
                        return Ok(());
                    }
                    proxy = ProxyRow::Disabled;
                    settle(&route_publishes, &AckedCopies::new());
                    route_publishes.send_modify(|publishes| {
                        publishes.addresses = Some(BTreeMap::new());
                        publishes.with_door = Some(BTreeMap::new());
                        publishes.count += 1;
                    });
                    reach.keep(routes);
                    retry.reset();
                    let mut wakes = Wakes {
                        changes: &mut changes,
                        route_hints: &route_hints,
                        machine_rows: &mut machine_rows,
                        seen: &facts,
                        local: &machine.id,
                        down_check: &mut down_check,
                        reach: &mut reach,
                        load_down: &mut load_down,
                    };
                    // Caddy is closed and stays so until a row changes, so a quiet tick
                    // reads nothing.
                    if !wakes.next(Closed::Yes, &shutdown).await {
                        return Ok(());
                    }
                    continue;
                }
                if proxy == ProxyRow::Disabled {
                    match replicated
                        .publish_proxy(&machine.id, ProxyState::Serving)
                        .await
                    {
                        Ok(()) => {
                            proxy = ProxyRow::Serving;
                            continue;
                        }
                        Err(error) => {
                            eprintln!(
                                "failed to enable this Machine's Ingress Proxy: {error}",
                                error = ployz_core::error_chain::inline(&error),
                            );
                            if wait_before_retry(&mut retry, &shutdown).await {
                                continue;
                            }
                            return Ok(());
                        }
                    }
                }
                let connected = match off {
                    Some(connected) => connected,
                    None => connect().await,
                };
                let Attempt {
                    pass,
                    result,
                    settles,
                } = match connected {
                    Ok(Some(admin)) => match admin.marker().await {
                        Err(error) => Attempt {
                            pass: PassOutcome::Unanswered,
                            result: Err(ApplyError::BeforeServing(error)),
                            settles: acked,
                        },
                        Ok(live)
                            if load.skip(
                                &input,
                                Through::Admin {
                                    live: live.as_ref(),
                                },
                            ) =>
                        {
                            Attempt {
                                pass: PassOutcome::Cached { addresses: served },
                                result: Ok(()),
                                settles: acked,
                            }
                        }
                        Ok(_) => {
                            widen(&route_publishes, &acked);
                            let result = apply_caddy(
                                &input.projection,
                                &input.marker,
                                &config_file,
                                Some(&admin),
                            )
                            .await;
                            let applied = match &result {
                                Ok(()) => {
                                    certificates.accept(&input.projection);
                                    Applied::Ok
                                }
                                Err(ApplyError::AfterServing(_, file)) => {
                                    certificates.accept(&input.projection);
                                    Applied::AfterServing(*file)
                                }
                                Err(ApplyError::BeforeServing(caddy::Error::Admin(_))) => {
                                    route_publishes.send_if_modified(|publishes| {
                                        let known = publishes.evidence != RouteEvidence::Unknown;
                                        publishes.evidence = RouteEvidence::Unknown;
                                        known
                                    });
                                    Applied::BeforeServing(
                                        certificates.find_refused(&input.projection, &admin).await,
                                    )
                                }
                                Err(ApplyError::BeforeServing(
                                    caddy::Error::Http(_) | caddy::Error::Superseded,
                                )) => Applied::MayHaveLanded,
                                Err(ApplyError::BeforeServing(
                                    caddy::Error::Io(_)
                                    | caddy::Error::Json(_)
                                    | caddy::Error::Unconfirmed(_),
                                )) => Applied::BeforeServing(Probe::Unchanged),
                            };
                            let marker_after = read_marker_after(&admin).await;
                            let result = match result {
                                Ok(()) if marker_after.as_ref() != Some(&input.marker) => {
                                    Err(ApplyError::BeforeServing(caddy::Error::Unconfirmed(
                                        "Caddy restarted or took another load before its config file was written",
                                    )))
                                }
                                result => result,
                            };
                            let pass = PassOutcome::Loaded {
                                input,
                                addresses: served,
                                applied,
                                marker_after,
                            };
                            Attempt {
                                pass,
                                result,
                                settles: acked,
                            }
                        }
                    },
                    Ok(None)
                        if matches!(
                            caddy::read_closed(&config_file),
                            caddy::Closed::Yes | caddy::Closed::Unreadable
                        ) =>
                    {
                        Attempt {
                            pass: PassOutcome::Unanswered,
                            result: Err(ApplyError::BeforeServing(caddy::Error::Unconfirmed(
                                "Caddy's doors stay closed until its admin confirms a load",
                            ))),
                            settles: acked,
                        }
                    }
                    Ok(None)
                        if load.skip(
                            &input,
                            Through::File {
                                routes_bounded: route_publishes.borrow().evidence
                                    != RouteEvidence::Unknown,
                            },
                        ) =>
                    {
                        let validated = certificates.loaded_only(&input.projection);
                        Attempt {
                            pass: PassOutcome::Written { input },
                            result: Ok(()),
                            settles: acked_copies(&validated, &routes),
                        }
                    }
                    Ok(None) => {
                        let validated = certificates.loaded_only(&input.projection);
                        let settles = acked_copies(&validated, &routes);
                        widen(&route_publishes, &settles);
                        let applied =
                            apply_caddy::<A>(&validated, &input.marker, &config_file, None).await;
                        let pass = match applied {
                            Err(_) => PassOutcome::WriteFailed,
                            Ok(()) if matches!(connect().await, Ok(None)) => {
                                PassOutcome::Written { input }
                            }
                            Ok(()) => PassOutcome::CaddyStarted,
                        };
                        Attempt {
                            pass,
                            result: applied,
                            settles,
                        }
                    }
                    Err(error) => Attempt {
                        pass: PassOutcome::Unanswered,
                        result: Err(ApplyError::BeforeServing(error)),
                        settles: acked,
                    },
                };
                let through_admin = pass.through_admin();
                let derives_again = pass.derives_again();
                let no_caddy = no_caddy
                    && !matches!(pass, PassOutcome::Unanswered | PassOutcome::CaddyStarted);
                load = load.after(pass);
                let (public, with_door) = load
                    .claim(through_admin, no_caddy)
                    .map(|served| (Some(served.public), Some(served.with_door)))
                    .unwrap_or_default();
                route_publishes.send_if_modified(|publishes| {
                    let changed = publishes.addresses != public || publishes.with_door != with_door;
                    publishes.addresses = public;
                    publishes.with_door = with_door;
                    changed
                });
                if derives_again {
                    continue;
                }
                if let Err(error) = result {
                    eprintln!(
                        "failed to update Ingress Proxy configuration: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    );
                    if wait_before_retry(&mut retry, &shutdown).await {
                        continue;
                    }
                    return Ok(());
                }
                settle(&route_publishes, &settles);
                route_publishes.send_modify(|publishes| publishes.count += 1);
                reach.keep(routes);
                retry.reset();
            }
            Err(error) => {
                eprintln!(
                    "failed to rebuild ingress projection: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
            }
        }
        let mut wakes = Wakes {
            changes: &mut changes,
            route_hints: &route_hints,
            machine_rows: &mut machine_rows,
            seen: &facts,
            local: &machine.id,
            down_check: &mut down_check,
            reach: &mut reach,
            load_down: &mut load_down,
        };
        if !wakes.next(Closed::No, &shutdown).await {
            return Ok(());
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Closed {
    /// The last pass closed Caddy on a Machine that takes no ingress.
    Yes,
    No,
}

/// What wakes the next pass: a subscribed row, a route hint, a changed `MachineFacts`, a
/// changed Down set, or the resnapshot tick.
struct Wakes<'a, Open, LoadDown> {
    changes: &'a mut ChangeWatch<Open>,
    route_hints: &'a RouteHints,
    machine_rows: &'a mut watch::Receiver<MachinesSnapshot>,
    seen: &'a MachineFacts,
    local: &'a MachineId,
    down_check: &'a mut tokio::time::Interval,
    reach: &'a mut Reach,
    load_down: &'a mut LoadDown,
}

impl<Open, Opening, LoadDown, DownFuture> Wakes<'_, Open, LoadDown>
where
    Open: FnMut() -> Opening,
    Opening: Future<Output = Result<Vec<Subscription>, CorrosionError>>,
    LoadDown: FnMut() -> DownFuture,
    DownFuture: Future<Output = Result<BTreeSet<MachineId>, CorrosionError>>,
{
    /// Whether to run another pass; `false` on shutdown. A closed Caddy routes nothing,
    /// so it skips the tick and the Down check.
    async fn next(&mut self, closed: Closed, shutdown: &CancellationToken) -> bool {
        let open = closed == Closed::No;
        let mut view_open = true;
        loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => return false,
                wake = self.changes.next() => match wake {
                    Wake::Shutdown => return false,
                    Wake::Changed => return true,
                    Wake::Tick if open => return true,
                    Wake::Tick => {}
                },
                () = self.route_hints.notified() => return true,
                changed = self.machine_rows.changed(), if view_open => match changed {
                    Ok(()) => {
                        if MachineFacts::of(&self.machine_rows.borrow_and_update(), self.local)
                            != *self.seen
                        {
                            return true;
                        }
                    }
                    Err(_) => view_open = false,
                },
                _ = self.down_check.tick(), if open => {
                    if self.reach.update_down((self.load_down)().await) {
                        return true;
                    }
                }
            }
        }
    }
}

/// One watch pass: the route this proxy carries and acks, and what Caddy loads.
///
/// Caddy dials only the copies a client can reach now. The route keeps every copy
/// [`ployz_core::proxy_routes`] keeps, so the acks and the next pass match a proxy that
/// dialed them all. A copy not admitted signed whose name `kept` holds is left out, so it
/// neither publishes nor serves a hostname, even after every signed copy of its Service is
/// gone. A hostname no signed copy publishes is free for another Service to claim.
fn next_pass(
    machine: &Machine,
    containers: &[ServiceContainer],
    incomplete: &BTreeSet<ContainerId>,
    certificates: &BTreeMap<CertificateHost, CertificateRow>,
    regions: &BTreeMap<MachineId, Region>,
    reach: &Reach,
    kept: &KeptNames,
) -> (ProxyRoutes, IngressProjection) {
    let pass = reach.pass(containers, incomplete, kept);
    let projection = IngressProjection::derive_with_regions(
        machine,
        &pass.view,
        certificates,
        &pass.reachable,
        regions,
    );
    (pass.routes, projection)
}

fn acked_copies(projection: &IngressProjection, routes: &ProxyRoutes) -> AckedCopies {
    let owned: BTreeSet<_> = projection
        .sites
        .iter()
        .filter_map(|site| Some((&site.publication.as_ref()?.owner, &site.hostname)))
        .collect();
    let dialed = dials(projection, routes, Listeners::WithDoor);
    routes
        .iter()
        .map(|(service, route)| {
            let containers = route
                .iter()
                .map(ServingContainer::as_observation)
                .filter(|copy| {
                    !publishes_owned_hostname(copy, service, &owned)
                        || dialed
                            .get(service)
                            .is_some_and(|dials| dials.contains_key(&copy.container_id))
                })
                .map(|copy| copy.container_id)
                .collect();
            (service.clone(), containers)
        })
        .collect()
}

fn widen(route_publishes: &watch::Sender<PublishedRoutes>, next: &AckedCopies) {
    route_publishes.send_if_modified(|publishes| {
        let widened = publishes.evidence.clone().widened(next);
        let changed = widened != publishes.evidence;
        publishes.evidence = widened;
        changed
    });
}

fn settle(route_publishes: &watch::Sender<PublishedRoutes>, routes: &AckedCopies) {
    let settled = RouteEvidence::settled(routes);
    route_publishes.send_if_modified(|publishes| {
        let changed = publishes.evidence != settled;
        publishes.evidence = settled;
        changed
    });
}

fn publishes_owned_hostname(
    copy: &ContainerObservation,
    service: &QualifiedService,
    owned: &BTreeSet<(&QualifiedService, &IngressHost)>,
) -> bool {
    copy.resolved_spec.ports.iter().any(|port| {
        matches!(port, PortPublication::Ingress { hostname, .. }
            if owned.contains(&(service, hostname)))
    })
}

fn served(projection: &IngressProjection, routes: &ProxyRoutes) -> Served {
    Served {
        public: dials(projection, routes, Listeners::Public),
        with_door: dials(projection, routes, Listeners::WithDoor)
            .into_iter()
            .map(|(service, dialed)| (service, dialed.into_keys().collect()))
            .collect(),
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Listeners {
    Public,
    WithDoor,
}

fn dials(
    projection: &IngressProjection,
    routes: &ProxyRoutes,
    listeners: Listeners,
) -> RoutedAddresses {
    let proxied: BTreeSet<_> = projection
        .sites
        .iter()
        .filter_map(|site| {
            let owner = &site.publication.as_ref()?.owner;
            let endpoints = [HttpProtocol::Http, HttpProtocol::Https]
                .into_iter()
                .filter_map(|protocol| site.proxied(protocol))
                .chain(
                    (listeners == Listeners::WithDoor)
                        .then(|| site.door())
                        .flatten(),
                )
                .flatten();
            Some(endpoints.map(move |endpoint| (owner, endpoint.address)))
        })
        .flatten()
        .collect();
    routes
        .iter()
        .filter_map(|(service, route)| {
            let addresses: BTreeMap<_, _> = route
                .iter()
                .filter(|serving| proxied.contains(&(service, serving.address())))
                .map(|serving| (serving.as_observation().container_id, serving.address()))
                .collect();
            (!addresses.is_empty()).then(|| (service.clone(), addresses))
        })
        .collect()
}

/// A failed Caddy apply, split by whether Caddy already serves the new config, and after
/// it, whether the config file a restart reads holds it.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ApplyError {
    #[error(transparent)]
    BeforeServing(caddy::Error),
    #[error("{0}")]
    AfterServing(#[source] caddy::Error, CaddyFile),
}

/// Read back Caddy's running load marker after `apply_caddy`. A transient HTTP transport
/// error right after `POST /config/` (e.g., Caddy finishing its admin listener swap) is
/// retried once; any other error or marker mismatch stays unconfirmed.
async fn read_marker_after<A: CaddyAdmin>(admin: &A) -> Option<Marker> {
    for attempt in 0..2 {
        match admin.marker().await {
            Ok(marker) => return marker,
            Err(caddy::Error::Http(_)) if attempt == 0 => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Write shared certificate state and concretely reconcile Caddy. Without a running
/// Caddy, the new config serves once the config file Caddy starts from is written.
///
/// # Errors
///
/// Returns when certificate filesystem operations or Caddy reconciliation fail.
pub(crate) async fn apply_caddy<A: CaddyAdmin>(
    projection: &IngressProjection,
    marker: &Marker,
    config_file: &Path,
    admin: Option<&A>,
) -> Result<(), ApplyError> {
    let sites = Arc::new(projection.sites.clone());
    off_runtime({
        let (config_file, sites) = (config_file.to_owned(), Arc::clone(&sites));
        move || {
            write_certificate_files(
                &config_file,
                &sites,
                0o600,
                prepare_directory,
                set_ployz_group,
            )
        }
    })
    .await
    .map_err(|error| ApplyError::BeforeServing(error.into()))?;
    let config = caddy::load(projection, marker, admin)
        .await
        .map_err(ApplyError::BeforeServing)?;
    if admin.is_some() {
        crate::faults::apply(crate::faults::Point::Verb("Ingress.WriteConfig"), None).await;
    }
    off_runtime({
        let config_file = config_file.to_owned();
        move || caddy::write_config(&config_file, &config)
    })
    .await
    .map_err(|error| {
        if admin.is_some() {
            ApplyError::AfterServing(error, CaddyFile::Stale)
        } else {
            ApplyError::BeforeServing(error)
        }
    })?;
    off_runtime({
        let config_file = config_file.to_owned();
        move || remove_stale_certificate_files(&config_file, &sites)
    })
    .await
    .map_err(|error| ApplyError::AfterServing(error.into(), CaddyFile::Current))?;
    Ok(())
}

/// Runs file work that fsyncs on a blocking thread: on a slow disk one fsync takes a
/// tenth of a second, and a runtime worker held that long stops this daemon answering.
async fn off_runtime<T, E>(work: impl FnOnce() -> Result<T, E> + Send + 'static) -> Result<T, E>
where
    T: Send + 'static,
    E: From<io::Error> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|joined| E::from(io::Error::other(joined)))?
}

async fn wait_before_retry(retry: &mut Doubling, shutdown: &CancellationToken) -> bool {
    tokio::select! {
        () = tokio::time::sleep(retry.take()) => true,
        () = shutdown.cancelled() => false,
    }
}

#[cfg(test)]
#[path = "ingress_tests.rs"]
pub(crate) mod tests;
