//! Hand one Machine's current certificate to another over the private mesh.
//!
//! Both ends check the same facts before and through the whole transfer: each
//! is a current certificate holder at its exact binding, the host is wanted,
//! and the offer is the source's current one at the local policy revision.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use iroh::{
    Endpoint, EndpointAddr, EndpointId,
    endpoint::{Connection, RecvStream},
    protocol::{AcceptError, ProtocolHandler},
};
use ployz_core::{CertificateHost, IngressHost, Machine, WAYPOST_PORT, authority::Member};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Semaphore, watch},
    time::timeout,
};
use zeroize::Zeroizing;

use crate::machine::LocalMachineRecord;

pub(crate) const ALPN: &[u8] = b"ployz/tls/1";
const MAX_REQUEST: usize = 1024;
const MAX_BUNDLE: usize = 256 * 1024;
const IDLE: Duration = Duration::from_secs(10);
const TRANSFER: Duration = Duration::from_secs(30);

/// A certificate this Machine serves and will hand to peers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    /// The host's policy revision when this round started. Binds ACME too.
    pub generation: u64,
    pub fingerprint: [u8; 32],
    pub manual: bool,
    /// Unix seconds, for selection only. The receiver revalidates the chain.
    pub expires: i64,
}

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
    offers: BTreeMap<CertificateHost, Offer>,
    bundles: BTreeMap<CertificateHost, Arc<Zeroizing<Vec<u8>>>>,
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

/// Facts both ends need: both hold certificates, both are eligible here, the
/// host is wanted here and the offer is from this Machine's current policy round.
fn shared(
    record: &LocalMachineRecord,
    serving: &Serving,
    peer: ployz_core::MachineId,
    host: &CertificateHost,
    offer: &Offer,
) -> bool {
    let holders = record.certificate_holders();
    let own = record.id();
    own != peer
        && holders.contains(&own)
        && holders.contains(&peer)
        && serving.eligible.contains(&own)
        && serving.eligible.contains(&peer)
        && serving.wanted.contains(host)
        && record
            .certificate_policy_revision(host)
            .is_ok_and(|revision| revision == offer.generation)
}

fn serves(
    record: &LocalMachineRecord,
    serving: &Serving,
    caller: EndpointId,
    request: &Request,
) -> bool {
    let mut rows = record
        .assignments()
        .iter()
        .filter(|row| pin(row) == Some(caller));
    let (Some(row), None) = (rows.next(), rows.next()) else {
        return false;
    };
    shared(record, serving, row.id, &request.host, &request.offer)
        && serving.offers.get(&request.host) == Some(&request.offer)
        && serving.bundles.contains_key(&request.host)
}

fn fetches(
    record: &LocalMachineRecord,
    serving: &Serving,
    source: &Machine,
    host: &CertificateHost,
    offer: &Offer,
) -> bool {
    let source_member = Member::from(source);
    record
        .assignments()
        .iter()
        .any(|row| Member::from(row) == source_member)
        && shared(record, serving, source.id, host, offer)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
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

    pub fn watch(&self) -> watch::Receiver<Public> {
        self.0.public.subscribe()
    }

    /// Replace what this Machine offers and wants. Anything left out stops
    /// being served at once, including transfers already under way.
    pub fn publish(
        &self,
        eligible: BTreeSet<ployz_core::MachineId>,
        wanted: BTreeSet<CertificateHost>,
        public: Public,
        mut bundles: BTreeMap<CertificateHost, Arc<Zeroizing<Vec<u8>>>>,
    ) {
        let fits = serde_json::to_vec(&public)
            .is_ok_and(|bytes| bytes.len() <= crate::owners::CERTIFICATE_HINTS_LIMIT);
        if !fits {
            // Serve nothing, and leave the last hints as they were: an empty
            // list would read to peers as a clear.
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
            return;
        }
        bundles.retain(|host, bundle| {
            wanted.contains(host) && public.offers.contains_key(host) && bundle.len() <= MAX_BUNDLE
        });
        self.0.serving.send_replace(Serving {
            eligible,
            wanted,
            offers: public.offers.clone(),
            bundles,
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
        let pin = pin(source)
            .filter(|_| offer.expires > now())
            .ok_or_else(refused)?;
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
        let bundle = tokio::select! {
            biased;
            () = self.revoked(allowed) => return Err(refused()),
            result = timeout(TRANSFER, transfer) => result??,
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
        let allowed = |record: &LocalMachineRecord, serving: &Serving| {
            serves(record, serving, caller, &request)
        };
        let result = tokio::select! {
            biased;
            () = self.revoked(allowed) => Err(refused()),
            result = timeout(TRANSFER, async {
                let bundle = self.0.serving.borrow().bundles.get(&request.host).cloned();
                let bundle = bundle.ok_or_else(refused)?;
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
