//! Ployz owns admission. The attached Waypost node sees only current peers.

pub(super) mod directory;
mod grant;
pub(crate) mod setting;
pub(super) use grant::Grant;

use super::{LocalMachineBody, LocalMachineRecord};
use iroh::SecretKey;
use ployz_core::{
    AdvertisedEndpoint, WAYPOST_PORT,
    authority::Member,
    private_fs::{Existing, create_private_dir},
};
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, SocketAddr},
    path::Path,
};

pub(super) fn key(record: &LocalMachineRecord) -> SecretKey {
    SecretKey::from_bytes(&record.waypost_secret.0)
}
#[cfg(test)]
pub(crate) fn endpoint_key(record: &LocalMachineRecord) -> SecretKey {
    key(record)
}
pub(super) fn owner(record: &LocalMachineRecord) -> Option<Member> {
    let machine = match &record.body {
        LocalMachineBody::Participating { machine, .. }
        | LocalMachineBody::Joining {
            machine,
            awaits_restrictions: false,
            ..
        } => machine,
        LocalMachineBody::Joining {
            awaits_restrictions: true,
            ..
        }
        | LocalMachineBody::Uninitialized { .. }
        | LocalMachineBody::Resetting { .. } => return None,
    };
    (!record.removes_member(machine.id, Some(machine.public_key))).then(|| Member::from(machine))
}
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    if dir.is_symlink() {
        return Err(io::Error::other("Waypost directory is a symbolic link"));
    }
    create_private_dir(dir, Existing::Tighten)?;
    Ok(())
}
pub(super) fn contact_addresses(
    public_ip: Option<IpAddr>,
    endpoints: &[AdvertisedEndpoint],
) -> impl Iterator<Item = SocketAddr> + '_ {
    let mut tried = HashSet::new();
    public_ip
        .into_iter()
        .chain(endpoints.iter().map(|ep| ep.0.ip()))
        .filter(move |ip| tried.insert(*ip))
        .map(|ip| SocketAddr::new(ip, WAYPOST_PORT))
}

mod visit;

use super::LocalMachine;
use crate::certificates::peer::{self, Exchange};
use directory::{binding, invalid};
use futures_util::{StreamExt, stream};
use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{QuicTransportConfig, presets},
    protocol::Router,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Minimum delay between membership refresh passes, kept whenever any peer
/// fails, times out, or supplies new facts.
const REFRESH_MIN: Duration = Duration::from_secs(1);
/// Maximum steady-state delay between membership refresh passes once every
/// peer answers cleanly with no new facts.
const REFRESH_MAX: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RefreshPass {
    /// Every peer answered cleanly and supplied no new facts.
    Steady,
    /// At least one peer supplied new facts.
    Changed,
    /// At least one peer visit failed, timed out, or had no valid binding.
    Incomplete,
}

impl RefreshPass {
    fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Incomplete, _) | (_, Self::Incomplete) => Self::Incomplete,
            (Self::Changed, _) | (_, Self::Changed) => Self::Changed,
            (Self::Steady, Self::Steady) => Self::Steady,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct RefreshBackoff(crate::backoff::Doubling);

impl RefreshBackoff {
    fn new() -> Self {
        Self(crate::backoff::Doubling::between(REFRESH_MIN, REFRESH_MAX))
    }

    fn delay_after(&mut self, pass: RefreshPass) -> Duration {
        match pass {
            RefreshPass::Steady => self.0.take(),
            RefreshPass::Changed | RefreshPass::Incomplete => {
                self.reset();
                REFRESH_MIN
            }
        }
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

/// Wakes [`Embedded::run`] when an authenticated active peer visits with a
/// history digest we have not seen from it yet, deduplicated per peer so
/// permanently unequal histories never ping-pong.
#[derive(Debug, Default)]
pub(super) struct PeerUpdates {
    seen: Mutex<BTreeMap<ployz_core::MachineId, directory::Id>>,
    notify: Notify,
}

impl PeerUpdates {
    pub(super) fn notice(
        &self,
        peer: ployz_core::MachineId,
        digest: directory::Id,
        active: &[ployz_core::Machine],
    ) {
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        seen.retain(|id, _| active.iter().any(|row| row.id == *id));
        if seen.insert(peer, digest) != Some(digest) {
            self.notify.notify_one();
        }
    }

    fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }
}

/// The endpoint, the one public observation and direct Ployz visits have the
/// same lifetime. No other process owns a directory or decides membership.
pub struct Embedded {
    local: LocalMachine,
    node: waypost::Node,
    ep: Endpoint,
    router: Router,
    exchange: Exchange,
    peer_updates: Arc<PeerUpdates>,
}

impl Embedded {
    #[must_use]
    pub fn eligible(record: &LocalMachineRecord) -> bool {
        owner(record).is_some()
    }

    /// # Errors
    /// Refuses a damaged history, an unavailable listener or a foreign cache.
    pub async fn start(local: LocalMachine) -> io::Result<Option<Self>> {
        let record = local.record();
        if !Self::eligible(&record) {
            return Ok(None);
        }
        local.resume_membership().await.map_err(io::Error::other)?;
        let ep = Endpoint::builder(presets::Minimal)
            .secret_key(key(&record))
            .clear_ip_transports()
            .bind_addr((std::net::Ipv4Addr::UNSPECIFIED, WAYPOST_PORT))
            .map_err(io::Error::other)?
            .bind_addr((std::net::Ipv6Addr::UNSPECIFIED, WAYPOST_PORT))
            .map_err(io::Error::other)?
            .transport_config(
                QuicTransportConfig::builder()
                    .max_idle_timeout(Some(
                        Duration::from_secs(15)
                            .try_into()
                            .map_err(io::Error::other)?,
                    ))
                    .keep_alive_interval(Duration::from_secs(5))
                    // The network plane already probes and caps WireGuard path MTU.
                    .mtu_discovery_config(None)
                    .build(),
            )
            .bind()
            .await
            .map_err(io::Error::other)?;
        Self::attach(local, ep).map(Some)
    }

    fn attach(local: LocalMachine, ep: Endpoint) -> io::Result<Self> {
        let dir = local.owner().data_dir().join("waypost");
        private_dir(&dir)?;
        let node = waypost::Node::attach_key(
            &dir,
            local.record().id().as_str(),
            ep.clone(),
            crate::owners::TOPIC,
            crate::owners::KEY,
        )
        .map_err(io::Error::other)?;
        // The report from before the restart is not a live observation. Withdraw
        // it before any peer can read it. A fresh report supersedes this.
        node.replace(crate::owners::TOPIC, &Default::default())
            .map_err(io::Error::other)?;
        let peer_updates = Arc::new(PeerUpdates::default());
        let server = visit::Server {
            records: local.owner().watch(),
            slots: tokio::sync::Semaphore::new(64),
            peer_updates: Arc::clone(&peer_updates),
        };
        let exchange = Exchange::new(local.owner().watch(), ep.clone());
        let router = Router::builder(ep.clone())
            .accept(waypost::ALPN, node.protocol())
            .accept(visit::ALPN, server)
            .accept(peer::ALPN, exchange.clone())
            .spawn();
        let embedded = Self {
            local,
            node,
            ep,
            router,
            exchange,
            peer_updates,
        };
        embedded.follow(&embedded.local.record())?;
        Ok(embedded)
    }

    #[must_use]
    pub fn node(&self) -> waypost::Node {
        self.node.clone()
    }

    #[must_use]
    pub fn exchange(&self) -> Exchange {
        self.exchange.clone()
    }

    fn follow(&self, record: &LocalMachineRecord) -> io::Result<()> {
        let mut peers = std::collections::BTreeMap::new();
        for row in record
            .assignments()
            .iter()
            .filter(|row| row.id != record.id())
        {
            let id = binding(&Member::from(row)).ok_or_else(invalid)?;
            peers.insert(
                row.id.to_string(),
                (
                    id,
                    SocketAddr::new(row.management_address().0.into(), WAYPOST_PORT),
                ),
            );
        }
        self.node.set_peers(peers).map_err(io::Error::other)
    }

    async fn refresh(
        &self,
        record: &LocalMachineRecord,
        reviewed: &mut [Option<directory::Id>],
    ) -> RefreshPass {
        let active = !record.assignments().is_empty();
        let mut targets: Vec<_> = record.rivals().map(Some).collect();
        if targets.is_empty() {
            targets.push(None);
        }
        let targets = &targets;
        let pass = Mutex::new(RefreshPass::Steady);
        let pass_ref = &pass;
        stream::iter(record.journal_active.iter().zip(reviewed))
            .for_each_concurrent(8, |(row, hint)| async move {
                if row.id == record.id() {
                    return;
                }
                let source = Member::from(row);
                let Some(pin) = binding(&source) else {
                    let mut guard = pass_ref
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    *guard = guard.combine(RefreshPass::Incomplete);
                    return;
                };
                let mut address = EndpointAddr::new(pin);
                if active {
                    address = address.with_ip_addr(SocketAddr::new(
                        row.management_address().0.into(),
                        WAYPOST_PORT,
                    ));
                }
                for addr in contact_addresses(row.public_ip, &row.advertised_endpoints) {
                    address = address.with_ip_addr(addr);
                }
                let mut outcome = RefreshPass::Steady;
                for &target in targets {
                    let pull = visit::pull(
                        &self.local,
                        record,
                        &self.ep,
                        source.clone(),
                        address.clone(),
                        target,
                        hint,
                    );
                    let step = match tokio::time::timeout(Duration::from_secs(90), pull).await {
                        Ok(Ok(true)) => RefreshPass::Changed,
                        Ok(Ok(false)) => RefreshPass::Steady,
                        Ok(Err(error)) => {
                            tracing::debug!(%error, peer=%row.id,"could not refresh membership");
                            RefreshPass::Incomplete
                        }
                        Err(_) => {
                            tracing::debug!(peer=%row.id,"membership visit timed out");
                            RefreshPass::Incomplete
                        }
                    };
                    outcome = outcome.combine(step);
                }
                let mut guard = pass_ref
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *guard = guard.combine(outcome);
            })
            .await;
        pass.into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// # Errors
    /// A failed pin replacement stops service instead of retaining a stale peer.
    pub async fn run(self, shutdown: CancellationToken) -> io::Result<()> {
        let mut records = self.local.owner().watch();
        let result = loop {
            let record = records.borrow_and_update().clone();
            if !Self::eligible(&record) {
                break Ok(());
            }
            if let Err(error) = self.follow(&record) {
                break Err(error);
            }
            let revision = record.directory_checkpoint;
            let mut reviewed = vec![None; record.journal_active.len()];
            tokio::select! {
                biased;
                ()=shutdown.cancelled()=>break Ok(()),
                changed=records.wait_for(|r|r.directory_checkpoint!=revision || !Self::eligible(r) || r.removed_members()!=record.removed_members() || r.journal_active != record.journal_active)=>{
                    if changed.is_err(){break Ok(());}
                }
                () = self.ep.closed() => {
                    tracing::warn!("Waypost listener closed while the Server is active, requesting a restart");
                    self.local.owner().request_restart();
                    break Ok(());
                }
                ()=async {
                    let mut backoff = RefreshBackoff::new();
                    let mut live_peers = self.node.peers(None).await;
                    loop {
                        let pass = self.refresh(&record, &mut reviewed).await;
                        let delay = backoff.delay_after(pass);
                        tokio::select! {
                            () = tokio::time::sleep(delay) => {}
                            () = self.peer_updates.notified() => {
                                backoff.reset();
                            }
                            updated = self.node.peers(Some(live_peers.clone())) => {
                                live_peers = updated;
                                backoff.reset();
                            }
                        }
                    }
                }, if !record.removes_member(record.id(), None) && record.journal_active.iter().any(|r| r.id != record.id()) => {}
            }
        };
        let _ = self.node.set_peers(Default::default());
        self.router.shutdown().await.map_err(io::Error::other)?;
        result
    }
}

#[cfg(test)]
mod tests;
