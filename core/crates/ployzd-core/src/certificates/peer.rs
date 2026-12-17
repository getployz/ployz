//! Hand one Machine's current certificate to another over the private mesh.
//!
//! Both ends ask `ployz_decide::certificate_transfer` before and through the
//! whole transfer, and the source picks the pair in the same step. It reads the
//! pair's key from disk only for the transfer.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime},
};

use iroh::{
    Endpoint, EndpointAddr, EndpointId,
    endpoint::{Connection, RecvStream},
    protocol::{AcceptError, ProtocolHandler},
};
use ployz_core::{CertificateHost, IngressHost, Machine, WAYPOST_PORT, authority::Member};
pub use ployz_decide::certificate_transfer::Offer;
use ployz_decide::certificate_transfer::{self as decide, Facts};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Semaphore, watch},
    time::timeout,
};
use zeroize::Zeroizing;

use crate::{
    certificates::{
        material::{Expect, Fingerprint, Installed, Installs, Source, Trust},
        round,
    },
    machine::LocalMachineRecord,
};

pub(crate) const ALPN: &[u8] = b"ployz/tls/1";
const MAX_REQUEST: usize = 1024;
const MAX_BUNDLE: usize = 256 * 1024;
const IDLE: Duration = Duration::from_secs(10);
const TRANSFER: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    pub token: String,
    pub key_authorization: String,
}

/// What this Machine alone originated. It grants nothing.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Public {
    pub offers: BTreeMap<CertificateHost, Offer>,
    pub challenges: BTreeMap<IngressHost, Challenge>,
}

#[derive(Default)]
struct Serving {
    eligible: BTreeSet<ployz_core::MachineId>,
    wanted: BTreeSet<CertificateHost>,
    served: BTreeMap<CertificateHost, (Offer, Installed)>,
    pairs: Option<Arc<Pairs>>,
}

/// Reads installed pairs back as fresh input. It cannot write or remove them.
pub(crate) struct Pairs {
    pub(crate) installs: Installs,
    pub(crate) trust: Trust,
}

/// What a transfer of `offer` for `host` must carry.
pub(crate) fn expect<'a>(host: &'a CertificateHost, offer: &Offer) -> Expect<'a> {
    Expect {
        host,
        source: if offer.manual {
            Source::Manual
        } else {
            Source::Acme
        },
        generation: offer.generation,
        fingerprint: Some(Fingerprint(offer.fingerprint)),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    host: CertificateHost,
    offer: Offer,
}

#[derive(Clone)]
pub struct Exchange(Arc<Inner>);

struct Inner {
    records: watch::Receiver<Arc<LocalMachineRecord>>,
    ep: Endpoint,
    public: watch::Sender<Public>,
    serving: watch::Sender<Serving>,
    slots: Semaphore,
    #[cfg(test)]
    routes: std::sync::Mutex<BTreeMap<ployz_core::MachineId, SocketAddr>>,
}

impl std::fmt::Debug for Exchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Exchange").finish_non_exhaustive()
    }
}

fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "the certificate transfer is no longer authorized",
    )
}

fn pin(row: &Machine) -> Option<EndpointId> {
    let id = EndpointId::from_bytes(&row.waypost_key.0).ok()?;
    (!id.as_verifying_key().is_weak() && row.public_key.0 != [0; 32]).then_some(id)
}

fn facts(
    record: &LocalMachineRecord,
    serving: &Serving,
    peer: ployz_core::MachineId,
    bound: bool,
    host: &CertificateHost,
) -> Facts {
    let holders = record.certificate_holders();
    let own = record.id();
    Facts {
        bound: bound && own != peer,
        roles: [own, peer]
            .iter()
            .all(|id| holders.contains(id) && serving.eligible.contains(id)),
        wanted: serving.wanted.contains(host),
        policy: round(record, host).ok(),
    }
}

/// The exact pair to send `caller`, while it may have it.
fn serves<'a>(
    record: &LocalMachineRecord,
    serving: &'a Serving,
    caller: EndpointId,
    request: &Request,
) -> Option<&'a Installed> {
    let mut rows = record
        .assignments()
        .iter()
        .filter(|row| pin(row) == Some(caller));
    let (Some(row), None) = (rows.next(), rows.next()) else {
        return None;
    };
    let facts = facts(record, serving, row.id, true, &request.host);
    decide::chosen(
        &facts,
        serving.served.get(&request.host),
        &request.offer,
        SystemTime::now(),
    )
}

fn fetches(
    record: &LocalMachineRecord,
    serving: &Serving,
    source: &Machine,
    host: &CertificateHost,
    offer: &Offer,
) -> bool {
    let source_member = Member::from(source);
    let bound = record
        .assignments()
        .iter()
        .any(|row| Member::from(row) == source_member);
    decide::transfer(
        &facts(record, serving, source.id, bound, host),
        offer,
        SystemTime::now(),
    )
}

/// How long a transfer of `offer` may run from `now`: never past its expiry,
/// and `None` once it has expired.
fn budget(offer: &Offer, now: SystemTime) -> Option<Duration> {
    let left = decide::remaining(offer, now);
    (!left.is_zero()).then(|| left.min(TRANSFER))
}

impl Exchange {
    pub(crate) fn new(records: watch::Receiver<Arc<LocalMachineRecord>>, ep: Endpoint) -> Self {
        Self(Arc::new(Inner {
            records,
            ep,
            public: watch::Sender::new(Public::default()),
            serving: watch::Sender::new(Serving::default()),
            slots: Semaphore::new(16),
            #[cfg(test)]
            routes: Default::default(),
        }))
    }

    #[must_use]
    pub fn watch(&self) -> watch::Receiver<Public> {
        self.0.public.subscribe()
    }

    /// Replace what this Machine offers and wants, with the pairs `pairs` reads.
    /// Anything left out stops being served at once, including transfers already
    /// under way.
    pub(crate) fn publish(
        &self,
        eligible: BTreeSet<ployz_core::MachineId>,
        wanted: BTreeSet<CertificateHost>,
        public: Public,
        installed: BTreeMap<CertificateHost, Installed>,
        pairs: Arc<Pairs>,
    ) {
        let fits = serde_json::to_vec(&public)
            .is_ok_and(|bytes| bytes.len() <= crate::owners::CERTIFICATE_HINTS_LIMIT);
        if !fits {
            tracing::warn!(
                offers = public.offers.len(),
                challenges = public.challenges.len(),
                "certificate offers exceed the published size, serving none"
            );
            self.0.serving.send_replace(Serving {
                eligible,
                wanted,
                ..Serving::default()
            });
            // Serve nothing. Keep only the last hints that still hold: an empty
            // list would read to peers as a clear, and a withdrawn one must go.
            self.0.public.send_if_modified(|current| {
                let offers = decide::withhold(&mut current.offers, &public.offers);
                let challenges = decide::withhold(&mut current.challenges, &public.challenges);
                offers || challenges
            });
            return;
        }
        let served = installed
            .into_iter()
            .filter(|(host, _)| wanted.contains(host))
            .filter_map(|(host, installed)| {
                let offer = public.offers.get(&host)?.clone();
                Some((host, (offer, installed)))
            })
            .collect();
        self.0.serving.send_replace(Serving {
            eligible,
            wanted,
            served,
            pairs: Some(pairs),
        });
        self.0.public.send_if_modified(|current| {
            let changed = *current != public;
            *current = public;
            changed
        });
    }

    /// # Errors
    /// Refuses unless `source` is a current holder at its exact binding
    /// offering `offer` for a wanted host, for the whole transfer. The caller
    /// still validates the bytes and its own policy before adopting them.
    pub async fn fetch(
        &self,
        source: &Machine,
        host: &CertificateHost,
        offer: &Offer,
    ) -> io::Result<Zeroizing<Vec<u8>>> {
        let pin = pin(source).ok_or_else(refused)?;
        let allowed = |record: &LocalMachineRecord, serving: &Serving| {
            fetches(record, serving, source, host, offer)
        };
        let transfer = async {
            let addr = EndpointAddr::new(pin).with_ip_addr(self.route(source));
            let conn = self
                .0
                .ep
                .connect(addr, ALPN)
                .await
                .map_err(io::Error::other)?;
            let (mut tx, mut rx) = conn.open_bi().await.map_err(io::Error::other)?;
            let request = serde_json::to_vec(&Request {
                host: host.clone(),
                offer: offer.clone(),
            })?;
            tx.write_all(
                &u32::try_from(request.len())
                    .map_err(io::Error::other)?
                    .to_be_bytes(),
            )
            .await
            .map_err(io::Error::other)?;
            tx.write_all(&request).await.map_err(io::Error::other)?;
            tx.finish().map_err(io::Error::other)?;
            let len = read_len(&mut rx, MAX_BUNDLE).await?;
            let mut bundle = Zeroizing::new(vec![0; len]);
            rx.read_exact(&mut bundle).await.map_err(io::Error::other)?;
            rx.read_to_end(0).await.map_err(io::Error::other)?;
            Ok::<_, io::Error>(bundle)
        };
        let budget = budget(offer, SystemTime::now()).ok_or_else(refused)?;
        let bundle = tokio::select! {
            biased;
            () = self.revoked(allowed) => return Err(refused()),
            result = timeout(budget, transfer) => result??,
        };
        if !allowed(&self.0.records.borrow(), &self.0.serving.borrow()) {
            return Err(refused());
        }
        Ok(bundle)
    }

    /// Returns once `allowed` stops holding, checking it first.
    async fn revoked(&self, allowed: impl Fn(&LocalMachineRecord, &Serving) -> bool) {
        let mut records = self.0.records.clone();
        let mut serving = self.0.serving.subscribe();
        loop {
            if !allowed(&records.borrow_and_update(), &serving.borrow_and_update()) {
                return;
            }
            tokio::select! {
                changed = records.changed() => if changed.is_err() { return },
                changed = serving.changed() => if changed.is_err() { return },
            }
        }
    }

    /// Reach `id` at `addr`, a loopback endpoint, instead of its mesh address.
    #[cfg(test)]
    pub(crate) fn route_for_test(&self, id: ployz_core::MachineId, addr: SocketAddr) {
        self.0.routes.lock().unwrap().insert(id, addr);
    }

    fn route(&self, source: &Machine) -> SocketAddr {
        #[cfg(test)]
        if let Some(addr) = self.0.routes.lock().unwrap().get(&source.id) {
            return *addr;
        }
        SocketAddr::new(source.management_address().0.into(), WAYPOST_PORT)
    }

    async fn serve(&self, conn: &Connection) -> io::Result<()> {
        let _slot = self.0.slots.try_acquire().map_err(|_| refused())?;
        let caller = conn.remote_id();
        let (mut tx, mut rx) = timeout(IDLE, conn.accept_bi())
            .await?
            .map_err(io::Error::other)?;
        let len = read_len(&mut rx, MAX_REQUEST).await?;
        let mut request = vec![0; len];
        timeout(IDLE, rx.read_exact(&mut request))
            .await?
            .map_err(io::Error::other)?;
        let request: Request = serde_json::from_slice(&request)?;
        let (installed, pairs) = {
            let serving = self.0.serving.borrow();
            let installed = serves(&self.0.records.borrow(), &serving, caller, &request)
                .ok_or_else(refused)?
                .clone();
            (installed, serving.pairs.clone().ok_or_else(refused)?)
        };
        // Read with nothing borrowed. A pair pruned since is refused here.
        let expect = expect(&request.host, &request.offer);
        let bundle = (pairs.installs)
            .read(&installed, &expect, &pairs.trust, SystemTime::now())
            .ok()
            .map(|material| material.to_transfer())
            .filter(|bundle| bundle.len() <= MAX_BUNDLE)
            .ok_or_else(refused)?;
        let allowed = |record: &LocalMachineRecord, serving: &Serving| {
            serves(record, serving, caller, &request) == Some(&installed)
        };
        let budget = budget(&request.offer, SystemTime::now()).ok_or_else(refused)?;
        let result = tokio::select! {
            biased;
            () = self.revoked(allowed) => Err(refused()),
            result = timeout(budget, async {
                let len = u32::try_from(bundle.len()).map_err(io::Error::other)?;
                tx.write_all(&len.to_be_bytes()).await.map_err(io::Error::other)?;
                tx.write_all(&bundle).await.map_err(io::Error::other)?;
                tx.finish().map_err(io::Error::other)?;
                tx.stopped().await.map_err(io::Error::other)?;
                Ok(())
            }) => result.unwrap_or_else(|elapsed| Err(elapsed.into())),
        };
        if result.is_err() {
            let _ = tx.reset(0u8.into());
        }
        result
    }
}

async fn read_len(rx: &mut RecvStream, limit: usize) -> io::Result<usize> {
    let mut len = [0; 4];
    timeout(IDLE, rx.read_exact(&mut len))
        .await?
        .map_err(io::Error::other)?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "certificate transfer frame out of bounds",
        ));
    }
    Ok(len)
}

impl ProtocolHandler for Exchange {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        if self.serve(&conn).await.is_err() {
            conn.close(1u8.into(), b"refused");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
