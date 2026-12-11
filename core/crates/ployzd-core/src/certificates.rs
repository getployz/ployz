//! Obtain and renew certificates for https Ingress Hostnames.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use futures_util::future::join_all;
use http_body_util::BodyExt;
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, BytesResponse, ChallengeType,
    ExternalAccountKey, HttpClient, Identifier, NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use ployz_core::{
    ACME_CHALLENGE_PREFIX, CertificateHold, CertificateHost, CertificateKeyType, CertificatePolicy,
    ClusterRoute, ContainerObservation, HeldDoor, HostnameProbe, HttpProtocol, IngressHost,
    IssuanceFailure, Machine, MachineId, VerifyAnswer, hostname_verdict, issuance_failure_clock,
    issuance_gate, published_hostnames, refusal_reason, resolve_certificate_policy,
    resolve_ingress_addresses,
};
use ployz_decide::issuance::{
    Held, Issuance, IssuanceAction, Pass, Prev, RETRY_INTERVAL, action_due, issued, machine_rank,
    records_refusal, step, wake,
};
use reqwest::{Client, redirect::Policy};
use thiserror::Error;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{
    corrosion::{
        AcmeWrite, CertificateChallenge, CertificateMaterial, CertificateRow, ChangeWatch,
        Debounce, MachineView, REFRESH_INTERVAL, ReplicatedStore, ViewedMachines, Wake,
        WatchPolicy, published_cover,
    },
    filesystem::{atomic_write, set_ployz_group},
};

pub(crate) const DIRECTORY_ENV: &str = "PLOYZ_ACME_DIRECTORY";
const ACCOUNT_FILE: &str = "account.json";
const CHALLENGE_POLL: Duration = Duration::from_millis(200);
const RESUBSCRIBE_INTERVAL: Duration = Duration::from_secs(1);
/// A pass reads the whole containers table, so a Deploy's burst of row changes is one
/// pass after it goes quiet, as Ingress waits, not one pass per row.
const WATCH_QUIET: Duration = Duration::from_millis(50);
/// Longest a steady stream of changes can defer a pass.
const WATCH_DEBOUNCE_LIMIT: Duration = Duration::from_secs(2);

/// Instant `fraction` of the certificate's own lifetime has elapsed.
#[must_use]
pub(crate) fn renewal_window(
    not_before: SystemTime,
    not_after: SystemTime,
    fraction: f64,
) -> Option<SystemTime> {
    let lifetime = not_after.duration_since(not_before).ok()?;
    if lifetime.is_zero() {
        return None;
    }
    Some(saturating_add(not_before, lifetime.mul_f64(fraction)))
}

fn renew_at(
    material: &CertificateMaterial,
    machine_id: &MachineId,
    fraction: f64,
) -> Option<SystemTime> {
    let (not_before, not_after) = material_validity(material.certificate())?;
    let window_start = renewal_window(not_before, not_after, fraction)?;
    let remaining = not_after.duration_since(window_start).ok()?;
    Some(saturating_add(
        window_start,
        machine_jitter(machine_id, remaining.div_f64(RENEWAL_JITTER_DIVISOR)),
    ))
}

/// Machines spread their first renewal over one tenth of the window, so each keeps the rest to retry before expiry.
const RENEWAL_JITTER_DIVISOR: f64 = 10.0;

/// Jitter in `[0, span)` from the Machine identity.
#[must_use]
pub(crate) fn machine_jitter(machine_id: &MachineId, span: Duration) -> Duration {
    if span.is_zero() {
        return Duration::ZERO;
    }
    let seed = machine_id
        .as_str()
        .as_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let nanos = span.as_nanos().saturating_mul(u128::from(seed)) / (u128::from(u64::MAX) + 1);
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

fn material_validity(pem: &str) -> Option<(SystemTime, SystemTime)> {
    let (_, pem) = x509_parser::pem::parse_x509_pem(pem.as_bytes()).ok()?;
    let cert = pem.parse_x509().ok()?;
    let validity = cert.validity();
    Some((
        asn1_to_system(validity.not_before)?,
        asn1_to_system(validity.not_after)?,
    ))
}

fn asn1_to_system(time: x509_parser::time::ASN1Time) -> Option<SystemTime> {
    let secs = time.timestamp();
    if secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(secs).ok()?))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs()))
    }
}

fn saturating_add(time: SystemTime, duration: Duration) -> SystemTime {
    time.checked_add(duration).unwrap_or(time)
}

/// A hostname's `Issuance` and the instant its rank delay started, which a hold or a refusal
/// ends. The loop keeps one per wanted hostname.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Host {
    issuance: Issuance,
    since: Instant,
}

impl Host {
    /// How long the rank delay has run.
    fn orderable_for(self, now: Instant) -> Duration {
        now.saturating_duration_since(self.since)
    }
}

/// What the row holds that scheduling reads: material, and when this Machine renews it.
fn held(row: Option<&CertificateRow>, machine_id: &MachineId, policy: &CertificatePolicy) -> Held {
    match row.and_then(CertificateRow::material) {
        None => Held::Nothing,
        Some(material) => Held::Material {
            renew_at: renew_at(material, machine_id, policy.renew_at_lifetime_fraction()),
        },
    }
}

/// The next state of a hostname this pass probed. `prev` is its state after this Machine's
/// last pass.
fn advance(prev: Option<Host>, now: Instant, pass: Pass<'_>) -> Host {
    let stepped = step(
        prev.map(|host| Prev {
            issuance: host.issuance,
            orderable_for: host.orderable_for(now),
        }),
        pass,
    );
    let since = match prev {
        Some(host) if stepped.keeps_since => host.since,
        Some(_) | None => now,
    };
    Host {
        issuance: stepped.issuance,
        since,
    }
}

/// Addresses the ordering Machine must see the challenge on before validation.
///
/// Direct: the resolved ingress Machines. Via a proxy: every resolved proxy address.
#[must_use]
pub(crate) fn challenge_probe_addresses(
    resolved: &[IpAddr],
    ingress_ips: &BTreeSet<IpAddr>,
    route: ClusterRoute,
) -> Vec<SocketAddr> {
    resolved
        .iter()
        .copied()
        .filter(|address| route == ClusterRoute::ViaProxy || ingress_ips.contains(address))
        .map(|address| SocketAddr::new(address, 80))
        .collect()
}

/// Which Servers hold the Public Door open, from their running door Containers, and
/// which hold it closed for the Tunnel Door. A Server with both, mid-switch, is open.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DoorStanding {
    pub(crate) public: BTreeSet<MachineId>,
    pub(crate) closed: BTreeSet<MachineId>,
}

pub(crate) fn door_standing(observations: &[ContainerObservation]) -> DoorStanding {
    let mut standing = DoorStanding::default();
    for observation in observations
        .iter()
        .filter(|observation| observation.runtime.may_serve())
    {
        match observation.door() {
            Some(HeldDoor::Public) => {
                standing.public.insert(observation.machine_id);
            }
            Some(HeldDoor::Closed) => {
                standing.closed.insert(observation.machine_id);
            }
            Some(HeldDoor::Tunnel) | None => {}
        }
    }
    standing
        .closed
        .retain(|machine_id| !standing.public.contains(machine_id));
    standing
}

/// The Machines that take part in ordering: every one but those with the Public Door
/// closed, which Let's Encrypt can't reach.
pub(crate) fn ordering_machines<'m>(
    machines: &'m [Machine],
    standing: &'m DoorStanding,
) -> impl Iterator<Item = &'m MachineId> {
    machines
        .iter()
        .map(|machine| &machine.id)
        .filter(|machine_id| !standing.closed.contains(machine_id))
}

fn ingress_challenge_ips(
    machines: &[Machine],
    observations: &[ContainerObservation],
) -> BTreeSet<IpAddr> {
    let ingress: BTreeSet<_> = observations
        .iter()
        .filter(|observation| observation.is_system_ingress() && observation.runtime.may_serve())
        .map(|observation| observation.machine_id)
        .collect();
    let standing = door_standing(observations);
    machines
        .iter()
        .filter(|machine| ingress.contains(&machine.id) && !standing.closed.contains(&machine.id))
        .flat_map(machine_challenge_ips)
        .collect()
}

fn machine_challenge_ips(machine: &Machine) -> impl Iterator<Item = IpAddr> {
    machine.public_ip.into_iter().chain(
        machine
            .advertised_endpoints
            .iter()
            .map(|endpoint| endpoint.0.ip()),
    )
}

fn authorization_status(status: AuthorizationStatus) -> &'static str {
    match status {
        AuthorizationStatus::Pending => "pending",
        AuthorizationStatus::Valid => "valid",
        AuthorizationStatus::Invalid => "invalid",
        AuthorizationStatus::Revoked => "revoked",
        AuthorizationStatus::Expired => "expired",
        AuthorizationStatus::Deactivated => "deactivated",
    }
}

fn order_status(status: OrderStatus) -> &'static str {
    match status {
        OrderStatus::Pending => "pending",
        OrderStatus::Ready => "ready",
        OrderStatus::Processing => "processing",
        OrderStatus::Valid => "valid",
        OrderStatus::Invalid => "invalid",
    }
}

#[derive(Debug, Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Store(#[from] crate::corrosion::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("ACME request failed")]
    Acme(#[from] instant_acme::Error),
    #[error("certificate authority did not issue material")]
    MissingMaterial,
    #[error("certificate authority returned invalid or mismatched certificate material")]
    InvalidMaterial,
    #[error("certificate authority returned an invalid HTTP-01 challenge")]
    InvalidChallenge,
    #[error("HTTP-01 challenge was not served by the Ingress Proxy")]
    ChallengeNotServed,
    #[error("authorization for {hostname} is {}", authorization_status(*status))]
    Authorization {
        hostname: IngressHost,
        status: AuthorizationStatus,
    },
    #[error("order for {hostname} is {}", order_status(*status))]
    Order {
        hostname: IngressHost,
        status: OrderStatus,
    },
    #[error("no HTTP-01 challenge for {0}")]
    NoHttp01(IngressHost),
    #[error("certificate key type {0} is not supported")]
    UnsupportedKeyType(String),
    #[error("certificate key")]
    Key(#[from] rcgen::Error),
    #[error("external account binding hmac_key is not base64")]
    InvalidEab,
}

/// Built-in directory, or `PLOYZ_ACME_DIRECTORY`. Empty disables issuance.
#[must_use]
pub(crate) fn directory_from_env(value: Option<&str>) -> Option<String> {
    match value {
        Some("") => None,
        Some(url) => Some(url.to_owned()),
        None => Some(instant_acme::LetsEncrypt::Production.url().to_owned()),
    }
}

#[must_use]
pub fn directory_url() -> Option<String> {
    directory_from_env(std::env::var(DIRECTORY_ENV).ok().as_deref())
}

/// https Ingress Hostnames on Service Containers that ACME must serve: hostnames
/// with published material, or under a published wildcard, are not wanted.
/// The daemon does not know a Cluster Domain.
#[must_use]
pub(crate) fn wanted_certificate_hosts<'a>(
    observations: impl IntoIterator<Item = &'a ContainerObservation>,
    rows: &BTreeMap<CertificateHost, CertificateRow>,
) -> BTreeSet<IngressHost> {
    published_hostnames(observations)
        .filter(|(_, _, protocol)| *protocol == HttpProtocol::Https)
        .map(|(hostname, ..)| hostname)
        .filter(|hostname| published_cover(hostname, rows).is_none())
        .collect()
}

/// Passes on a container or certificate change, a changed Certificate Policy, or when the
/// next hostname's clock or renewal comes due. With nothing due it waits for a change.
pub async fn run(
    store: ReplicatedStore,
    machines: MachineView,
    data_dir: PathBuf,
    directory_default: Option<String>,
    machine_id: MachineId,
    shutdown: CancellationToken,
) {
    let account_dir = data_dir.join("acme");
    let mut hosts = BTreeMap::new();
    let mut changes = ChangeWatch::new(
        "certificate",
        || {
            let store = store.clone();
            async move {
                Ok(vec![
                    store.subscribe_container_changes().await?,
                    store.subscribe_certificate_changes().await?,
                ])
            }
        },
        WatchPolicy {
            debounce: Some(Debounce {
                quiet: WATCH_QUIET,
                limit: WATCH_DEBOUNCE_LIMIT,
                settle_snapshots: true,
            }),
            refresh: REFRESH_INTERVAL,
            retry: RESUBSCRIBE_INTERVAL,
        },
        shutdown.clone(),
    );
    // The first wake is the subscription opening, so the first pass reads after it exists.
    if changes.next().await != Wake::Changed {
        return;
    }
    loop {
        // No subscription covers the policy, so a refresh tick compares it with this read.
        let policy = store.certificate_policy().await.ok();
        let wait = match issue_wanted(
            &store,
            &machines,
            &directory_default,
            &account_dir,
            &machine_id,
            &mut hosts,
        )
        .await
        {
            Ok(wait) => wait,
            Err(error) => {
                eprintln!(
                    "failed to obtain certificates: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                Some(RETRY_INTERVAL)
            }
        };
        // The next ACME work item is a wake of its own, so a refresh tick, which only
        // checks the subscription and the policy, does not restart this sleep.
        let due = async {
            match wait {
                Some(wait) => tokio::time::sleep(wait).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(due);
        loop {
            tokio::select! {
                woke = changes.next() => match woke {
                    Wake::Changed => break,
                    Wake::Tick => {
                        if store
                            .certificate_policy()
                            .await
                            .is_ok_and(|read| Some(read) != policy)
                        {
                            break;
                        }
                    }
                    Wake::Shutdown => return,
                },
                () = &mut due => break,
                () = shutdown.cancelled() => return,
            }
        }
    }
}

/// What a pass reads before it decides any hostname.
struct PassInputs {
    policy: CertificatePolicy,
    directory: String,
    wanted: BTreeSet<IngressHost>,
    rows: BTreeMap<CertificateHost, CertificateRow>,
    machine_ids: Vec<MachineId>,
    cluster: Vec<IpAddr>,
    verify_client: HostnameProbe,
    rank: usize,
}

/// The pass's reads, or `None` when it stops before deciding any hostname: the Certificate
/// Policy is refused, which every Machine records for every wanted hostname, it has no
/// directory, no hostname is wanted, every Server uses the Tunnel Door, which every Machine
/// records the same way, or this Machine's Public Door is closed.
async fn read_pass(
    store: &ReplicatedStore,
    machines: &MachineView,
    directory_default: &Option<String>,
    machine_id: &MachineId,
) -> Result<Option<PassInputs>, Error> {
    let policy = match resolve_certificate_policy(
        store.certificate_policy().await?.as_deref(),
        &CertificatePolicy::built_in(directory_default.clone()),
    ) {
        Ok(policy) => policy,
        Err(refusal) => {
            let containers = store.containers().await?;
            let rows = store.certificate_state().await?;
            for hostname in wanted_certificate_hosts(containers.observations.iter(), &rows) {
                let write = store
                    .record_certificate_error(&hostname, refusal.reason())
                    .await?;
                note_acme_write(&hostname, write, "record the certificate policy refusal");
            }
            return Ok(None);
        }
    };
    let Some(directory) = policy.directory_url().map(str::to_owned) else {
        return Ok(None);
    };
    let containers = store.containers().await?;
    let rows = store.certificate_state().await?;
    let wanted = wanted_certificate_hosts(containers.observations.iter(), &rows);
    if wanted.is_empty() {
        return Ok(None);
    }
    let standing = door_standing(&containers.observations);
    if standing.public.is_empty() && !standing.closed.is_empty() {
        for hostname in &wanted {
            let write = store
                .record_certificate_error(hostname, CertificateHold::TunnelServes.sentence())
                .await?;
            note_acme_write(hostname, write, "record why no certificate is ordered");
        }
        return Ok(None);
    }
    if standing.closed.contains(machine_id) {
        return Ok(None);
    }
    let machines = viewed(machines)?;
    let verify_client = HostnameProbe::new(Duration::from_secs(2).min(policy.probe_timeout()))?;
    let rank = machine_rank(
        machine_id,
        ordering_machines(&machines.observations, &standing),
    );
    Ok(Some(PassInputs {
        policy,
        directory,
        wanted,
        rows,
        machine_ids: ordering_machines(&machines.observations, &standing)
            .copied()
            .collect(),
        cluster: cluster_addresses(&machines.observations),
        verify_client,
        rank,
    }))
}

/// The Machines as the view last read them.
fn viewed(machines: &MachineView) -> Result<std::sync::Arc<ViewedMachines>, Error> {
    machines.current().ok_or_else(|| {
        Error::Io(io::Error::new(
            io::ErrorKind::NotConnected,
            "the Machine view has not read the store yet",
        ))
    })
}

/// How long until the next pass is due, or `None` when only a change can make one due.
async fn issue_wanted(
    store: &ReplicatedStore,
    machines: &MachineView,
    directory_default: &Option<String>,
    account_dir: &Path,
    machine_id: &MachineId,
    hosts: &mut BTreeMap<IngressHost, Host>,
) -> Result<Option<Duration>, Error> {
    // A read Err returns with `hosts` as it was, so an error does not cost a delay already
    // earned. A pass the policy or a missing directory stops is a blocked pass, as a hold is.
    let Some(PassInputs {
        policy,
        directory,
        wanted,
        rows,
        machine_ids,
        cluster,
        verify_client,
        rank,
    }) = read_pass(store, machines, directory_default, machine_id).await?
    else {
        hosts.clear();
        return Ok(None);
    };
    hosts.retain(|hostname, _| wanted.contains(hostname));
    let now = Instant::now();
    let wall = SystemTime::now();
    let mut to_order = Vec::new();
    for hostname in &wanted {
        let row = rows.get(hostname.as_str());
        let held = held(row, machine_id, &policy);
        let host = match issued(held, rank, wall, &policy) {
            Some(issuance) => Host {
                issuance,
                since: now,
            },
            None => {
                let addresses = resolve_ingress_addresses(hostname, 80)
                    .await
                    .into_iter()
                    .map(|address| SocketAddr::new(address, 80))
                    .collect::<Vec<_>>();
                let answers = verify_answers(&verify_client, hostname, &addresses).await;
                let verdict = hostname_verdict(&answers, &machine_ids, &cluster);
                let gate = issuance_gate(
                    row.and_then(CertificateRow::clock),
                    verdict,
                    wall,
                    policy.backoff_base(),
                    policy.backoff_cap(),
                );
                let prev = hosts.get(hostname).copied();
                advance(
                    prev,
                    now,
                    Pass {
                        gate,
                        held,
                        rank,
                        wall,
                        policy: &policy,
                    },
                )
            }
        };
        hosts.insert(hostname.clone(), host);
        match host.issuance {
            Issuance::Refused { refusal, clock } if records_refusal(rank) => {
                let reason = refusal_reason(hostname, refusal, &cluster);
                let tried = row.and_then(CertificateRow::material);
                let recorded = match tried {
                    Some(tried) => {
                        store
                            .record_renewal_failure(hostname, tried, reason, clock)
                            .await
                    }
                    None => store.record_order_failure(hostname, reason, clock).await,
                };
                match recorded {
                    Ok(write) => note_failure_write(
                        hostname,
                        write,
                        "record certificate refusal",
                        tried.is_some(),
                    ),
                    Err(error) => eprintln!(
                        "failed to record certificate refusal for {hostname}: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    ),
                }
            }
            Issuance::Order(route) | Issuance::Renew(route) => {
                to_order.push((hostname, route));
            }
            Issuance::Issued { .. }
            | Issuance::Waiting
            | Issuance::Held(_)
            | Issuance::Refused { .. } => {}
        }
    }
    if !to_order.is_empty() {
        account(&directory, &policy, account_dir).await?;
        let results = join_all(to_order.iter().map(|(hostname, route)| {
            obtain(
                store,
                machines,
                hostname,
                *route,
                &policy,
                account_dir,
                rank,
                machine_id,
            )
        }))
        .await;
        for ((hostname, _), result) in to_order.iter().zip(results) {
            if let Err(error) = result {
                eprintln!(
                    "failed to obtain certificate for {hostname}: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                let clock = issuance_failure_clock(
                    rows.get(hostname.as_str()).and_then(CertificateRow::clock),
                    IssuanceFailure::Authority,
                    wall,
                    policy.backoff_base(),
                    policy.backoff_cap(),
                );
                let tried = rows
                    .get(hostname.as_str())
                    .and_then(CertificateRow::material);
                let reason = ployz_core::error_chain::inline(&error);
                let recorded = match tried {
                    Some(tried) => {
                        store
                            .record_renewal_failure(hostname, tried, reason, clock)
                            .await
                    }
                    None => store.record_order_failure(hostname, reason, clock).await,
                };
                match recorded {
                    Ok(write) => note_failure_write(
                        hostname,
                        write,
                        "record certificate authority failure",
                        tried.is_some(),
                    ),
                    Err(record_error) => eprintln!(
                        "failed to record certificate authority failure for {hostname}: {record_error}"
                    ),
                }
            }
        }
    }
    let now = Instant::now();
    let wall = SystemTime::now();
    Ok(hosts
        .values()
        .map(|host| wake(host.issuance, rank, host.orderable_for(now), wall, &policy))
        .min())
}

fn cluster_addresses(machines: &[Machine]) -> Vec<IpAddr> {
    machines
        .iter()
        .filter_map(|machine| machine.public_ip)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[expect(clippy::too_many_arguments, reason = "one order's reads and identity")]
async fn obtain(
    store: &ReplicatedStore,
    machines: &MachineView,
    hostname: &IngressHost,
    route: ClusterRoute,
    policy: &CertificatePolicy,
    account_dir: &Path,
    rank: usize,
    machine_id: &MachineId,
) -> Result<(), Error> {
    let row = store.certificate_row(hostname).await?;
    let held = held(Some(&row), machine_id, policy);
    if held != Held::Nothing
        && action_due(held, rank, Duration::ZERO, SystemTime::now(), policy).0
            == IssuanceAction::Nothing
    {
        return Ok(());
    }
    let probe_timeout = policy.probe_timeout();
    let material = order_certificate(hostname, policy, account_dir, |challenge| {
        let store = store.clone();
        let machines = machines.clone();
        let hostname = hostname.clone();
        async move {
            let write = store
                .publish_certificate_challenge(&hostname, &challenge)
                .await?;
            note_acme_write(&hostname, write, "publish the HTTP-01 challenge");
            let resolved = resolve_ingress_addresses(&hostname, 80).await;
            let machines = viewed(&machines)?;
            let containers = store.containers().await?;
            let ingress_ips =
                ingress_challenge_ips(&machines.observations, &containers.observations);
            let addresses = challenge_probe_addresses(&resolved, &ingress_ips, route);
            wait_for_http01(&hostname, &challenge, &addresses, route, probe_timeout).await
        }
    })
    .await?;
    let write = store
        .publish_certificate(hostname, &material, route)
        .await?;
    note_acme_write(hostname, write, "record the certificate issued");
    Ok(())
}

/// Says on stderr that an ACME write was given up because the row kept changing. A write that
/// landed, or was kept, needs no word.
fn note_acme_write(hostname: &impl Display, write: AcmeWrite, what: &str) {
    if let Some(line) = unwritten(hostname, write, what, false) {
        eprintln!("{line}");
    }
}

/// `note_acme_write` for a failure record, whose no-material guard also moves when the row
/// stopped holding the `tried` material as ACME material.
fn note_failure_write(hostname: &impl Display, write: AcmeWrite, what: &str, tried: bool) {
    if let Some(line) = unwritten(hostname, write, what, tried) {
        eprintln!("{line}");
    }
}

fn unwritten(hostname: &impl Display, write: AcmeWrite, what: &str, tried: bool) -> Option<String> {
    match write {
        AcmeWrite::Changed | AcmeWrite::Kept => None,
        AcmeWrite::Moved if tried => Some(format!(
            "did not {what} for {hostname}: its row no longer holds the failed material as ACME material"
        )),
        AcmeWrite::Moved => Some(format!(
            "did not {what} for {hostname}: its row changed on every attempt"
        )),
    }
}

/// Order one certificate. `present` publishes the HTTP-01 answer before validation.
///
/// # Errors
///
/// Returns if the directory, account, challenge presentation, or issuance fails.
pub(crate) async fn order_certificate<F, Fut>(
    hostname: &IngressHost,
    policy: &CertificatePolicy,
    account_dir: &Path,
    mut present: F,
) -> Result<CertificateMaterial, Error>
where
    F: FnMut(CertificateChallenge) -> Fut,
    Fut: Future<Output = Result<(), Error>>,
{
    let directory = policy.directory_url().ok_or(Error::MissingMaterial)?;
    let account = account(directory, policy, account_dir).await?;
    let identifiers = [Identifier::Dns(hostname.as_str().to_owned())];
    let mut order = account
        .new_order(&NewOrder::new(identifiers.as_slice()))
        .await?;
    let mut authorizations = order.authorizations();
    while let Some(result) = authorizations.next().await {
        let mut authz = result?;
        match authz.status {
            AuthorizationStatus::Pending => {}
            AuthorizationStatus::Valid => continue,
            status @ (AuthorizationStatus::Invalid
            | AuthorizationStatus::Revoked
            | AuthorizationStatus::Expired
            | AuthorizationStatus::Deactivated) => {
                return Err(Error::Authorization {
                    hostname: hostname.clone(),
                    status,
                });
            }
        }
        let mut challenge = authz
            .challenge(ChallengeType::Http01)
            .ok_or_else(|| Error::NoHttp01(hostname.clone()))?;
        let presented = CertificateChallenge::parse(
            challenge.token.clone(),
            challenge.key_authorization().as_str(),
        )
        .map_err(|_| Error::InvalidChallenge)?;
        present(presented).await?;
        challenge.set_ready().await?;
    }
    let status = order.poll_ready(&RetryPolicy::default()).await?;
    if status != OrderStatus::Ready {
        return Err(Error::Order {
            hostname: hostname.clone(),
            status,
        });
    }
    let private_key = match policy.key_type() {
        CertificateKeyType::EcdsaP256 => order.finalize().await?,
        key_type @ (CertificateKeyType::EcdsaP384
        | CertificateKeyType::Rsa2048
        | CertificateKeyType::Unrecognized(_)) => {
            let (pem, csr) = certificate_request(hostname, key_type)?;
            order.finalize_csr(&csr).await?;
            pem
        }
    };
    let certificate = order.poll_certificate(&RetryPolicy::default()).await?;
    CertificateMaterial::parse(certificate, private_key).map_err(|_| Error::InvalidMaterial)
}

fn certificate_request(
    hostname: &IngressHost,
    key_type: &CertificateKeyType,
) -> Result<(String, Vec<u8>), Error> {
    let key = match key_type {
        CertificateKeyType::EcdsaP256 => {
            rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        }
        CertificateKeyType::EcdsaP384 => {
            rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384)
        }
        CertificateKeyType::Rsa2048 => rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256),
        CertificateKeyType::Unrecognized(kind) => {
            return Err(Error::UnsupportedKeyType(kind.clone()));
        }
    }?;
    let mut params = rcgen::CertificateParams::new(vec![hostname.as_str().to_owned()])?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    let csr = params.serialize_request(&key)?;
    Ok((key.serialize_pem(), csr.der().as_ref().to_vec()))
}

fn eab_key(policy: &CertificatePolicy) -> Result<Option<ExternalAccountKey>, Error> {
    let Some(eab) = policy.eab() else {
        return Ok(None);
    };
    let key = eab.to_hmac_key_bytes().map_err(|_| Error::InvalidEab)?;
    Ok(Some(ExternalAccountKey::new(eab.kid().to_owned(), &key)))
}

fn stored_directory(bytes: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Stored {
        directory: Option<String>,
    }
    serde_json::from_slice::<Stored>(bytes)
        .ok()
        .and_then(|stored| stored.directory)
}

async fn account(
    directory: &str,
    policy: &CertificatePolicy,
    account_dir: &Path,
) -> Result<Account, Error> {
    let http: Box<dyn HttpClient> = Box::new(ReqwestAcmeClient::new()?);
    let path = account_dir.join(ACCOUNT_FILE);
    if path.exists() {
        let bytes = std::fs::read(&path)?;
        if stored_directory(&bytes).as_deref() == Some(directory) {
            let credentials: AccountCredentials = serde_json::from_slice(&bytes)?;
            return Ok(Account::builder_with_http(http)
                .from_credentials(credentials)
                .await?);
        }
    }
    std::fs::create_dir_all(account_dir)?;
    let eab = eab_key(policy)?;
    let (account, credentials) = Account::builder_with_http(http)
        .create(
            &NewAccount {
                contact: &[],
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            directory.to_owned(),
            eab.as_ref(),
        )
        .await?;
    atomic_write(&path, &serde_json::to_vec(&credentials)?, 0o600)?;
    set_ployz_group(&path)?;
    Ok(account)
}

/// Fetch the verify path from each address with `hostname` as `Host`, without following redirects.
pub(crate) async fn verify_answers(
    probe: &HostnameProbe,
    hostname: &IngressHost,
    addresses: &[SocketAddr],
) -> Vec<(IpAddr, VerifyAnswer)> {
    join_all(
        addresses
            .iter()
            .map(|address| async move { (address.ip(), probe.answer(hostname, *address).await) }),
    )
    .await
}

async fn wait_for_http01(
    hostname: &IngressHost,
    challenge: &CertificateChallenge,
    addresses: &[SocketAddr],
    route: ClusterRoute,
    probe_timeout: Duration,
) -> Result<(), Error> {
    if addresses.is_empty() {
        return Err(Error::ChallengeNotServed);
    }
    let probe = HostnameProbe::new(Duration::from_secs(2).min(probe_timeout))?;
    let deadline = Instant::now() + probe_timeout;
    loop {
        let answered = join_all(addresses.iter().map(|address| {
            let client = probe.client();
            async move { challenge_is_served(client, hostname, challenge, *address).await }
        }))
        .await;
        // Every ingress Machine must serve it; any one proxy address shows the proxy forwards it.
        let served = match route {
            ClusterRoute::Direct => answered.iter().all(|served| *served),
            ClusterRoute::ViaProxy => answered.iter().any(|served| *served),
        };
        if served {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::ChallengeNotServed);
        }
        tokio::time::sleep(CHALLENGE_POLL).await;
    }
}

async fn challenge_is_served(
    client: &Client,
    hostname: &IngressHost,
    challenge: &CertificateChallenge,
    address: SocketAddr,
) -> bool {
    let url = format!(
        "http://{address}{ACME_CHALLENGE_PREFIX}{}",
        challenge.token()
    );
    let Ok(response) = client
        .get(url)
        .header(reqwest::header::HOST, hostname.as_str())
        .send()
        .await
    else {
        return false;
    };
    response.status().is_success()
        && response.text().await.ok().as_deref() == Some(challenge.response())
}

struct ReqwestAcmeClient {
    client: Client,
}

impl ReqwestAcmeClient {
    fn new() -> Result<Self, Error> {
        Ok(Self {
            client: ployz_core::http_client_builder()
                .redirect(Policy::none())
                .no_proxy()
                .timeout(Duration::from_secs(30))
                .build()?,
        })
    }
}

impl HttpClient for ReqwestAcmeClient {
    fn request(
        &self,
        req: http::Request<instant_acme::BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, instant_acme::Error>> + Send>> {
        let client = self.client.clone();
        Box::pin(async move {
            let (parts, body) = req.into_parts();
            let body = body
                .collect()
                .await
                .map_err(|error| instant_acme::Error::Other(Box::new(error)))?
                .to_bytes();
            let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
                .map_err(|error| instant_acme::Error::Other(Box::new(error)))?;
            let mut request = client.request(method, parts.uri.to_string());
            for (name, value) in &parts.headers {
                request = request.header(name.as_str(), value.as_bytes());
            }
            let response = request
                .body(body)
                .send()
                .await
                .map_err(|error| instant_acme::Error::Other(Box::new(error)))?;
            let status = response.status().as_u16();
            let headers = response.headers().clone();
            let body = response
                .bytes()
                .await
                .map_err(|error| instant_acme::Error::Other(Box::new(error)))?;
            let mut builder = http::Response::builder().status(status);
            for (name, value) in &headers {
                builder = builder.header(name.as_str(), value.as_bytes());
            }
            let response = builder
                .body(http_body_util::Full::new(body))
                .map_err(|error| instant_acme::Error::Other(Box::new(error)))?;
            Ok(BytesResponse::from(response))
        })
    }
}

#[cfg(test)]
#[path = "certificates_tests.rs"]
mod tests;
