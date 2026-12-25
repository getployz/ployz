//! Pull missing original evidence on the host's authenticated endpoint.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Once},
    time::Duration,
};

use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler},
};
use ployz_core::{MachineId, authority::Member};
use ployz_decide::member_removal::{self, Standing, Visit};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};
use tokio::{
    sync::{Semaphore, watch},
    time::timeout,
};

use super::{
    PeerUpdates,
    directory::{Directory, Dispute, Fact, Id, MAX_BYTES, MAX_ITEM, MAX_ITEMS, binding, invalid},
    owner,
    setting::Value,
};
use crate::machine::{LocalMachine, LocalMachineRecord, RosterIdentity};

pub(super) const ALPN: &[u8] = b"ployz/members/1";
const IDLE: Duration = Duration::from_secs(10);
/// Upper bound a client waits for the server's inventory header, keeping compatibility
/// with peers that hold matching inventory requests for up to 25 seconds.
const REPLY_WAIT: Duration = Duration::from_secs(35);
const INVENTORY: usize = MAX_ITEMS * 132 + 16;

#[derive(Debug)]
pub(super) struct Server {
    pub records: watch::Receiver<Arc<LocalMachineRecord>>,
    pub slots: Semaphore,
    pub peer_updates: Arc<PeerUpdates>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    installation: RosterIdentity,
    caller: Member,
    recipient: Member,
    resolution: Option<MachineId>,
    contacts: BTreeSet<Id>,
    digest: Id,
}

impl Request {
    fn refusal<'r>(&self, record: &'r LocalMachineRecord) -> Option<&'r Fact> {
        record
            .history
            .facts
            .iter()
            .find(|f| matches!(f, Fact::Deny(d) if d.matches(&self.caller)))
    }

    fn scope(&self, record: &LocalMachineRecord) -> Option<Visit> {
        if record.roster() != Some(self.installation)
            || owner(record).as_ref() != Some(&self.recipient)
        {
            return None;
        }
        let matches = |row: &ployz_core::Machine| Member::from(row) == self.caller;
        let standing = if record.assignments().iter().any(matches) {
            Standing::Active
        } else if record.conflicts.iter().any(matches) {
            Standing::Disputed
        } else if self.refusal(record).is_some() {
            Standing::Removed
        } else {
            return None;
        };
        member_removal::visit(!record.assignments().is_empty(), standing, self.resolution)
    }

    fn restrictions(&self, record: &LocalMachineRecord, scope: Visit) -> io::Result<Directory> {
        let mut reply = Directory::default();
        if scope == Visit::Refusal {
            reply.push(self.refusal(record).ok_or_else(invalid)?.clone())?;
        } else if self.resolution.is_some() {
            for (_, item) in record.history.public() {
                if let Fact::Deny(d) = item
                    && (scope == Visit::Resolution(d.target.id)
                        || d.endpoint.is_some_and(|pin| {
                            self.contacts.contains(&pin.0) && Some(d.target.id) != self.resolution
                        }))
                {
                    reply.push(item.clone())?;
                }
            }
        } else {
            for rival in record.conflicts.iter().map(Member::from) {
                if member_removal::rivals(&self.caller, &rival) {
                    let report = Dispute::issue(record, self.caller.clone(), rival)?;
                    reply.push(Fact::Dispute(Box::new(report)))?;
                }
            }
        }
        if reply.facts.is_empty() {
            return Err(invalid());
        }
        Ok(reply)
    }

    fn includes(&self, fact: &Fact) -> bool {
        self.resolution.is_none_or(|target| {
            matches!(fact, Fact::Deny(d)
            if d.target.id == target || d.target.id == self.caller.id
                || d.endpoint.is_some_and(|pin| self.contacts.contains(&pin.0)))
        })
    }
}

pub(super) async fn send(
    tx: &mut SendStream,
    value: &impl Serialize,
    limit: usize,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > limit {
        return Err(invalid());
    }
    timeout(IDLE, async {
        tx.write_all(&(bytes.len() as u32).to_be_bytes())
            .await
            .map_err(io::Error::other)?;
        tx.write_all(&bytes).await.map_err(io::Error::other)
    })
    .await?
}

pub(super) async fn read<T: DeserializeOwned>(
    rx: &mut RecvStream,
    limit: usize,
    wait: Duration,
) -> io::Result<T> {
    let mut length = [0; 4];
    timeout(wait, rx.read_exact(&mut length))
        .await?
        .map_err(io::Error::other)?;
    let len = u32::from_be_bytes(length) as usize;
    if len == 0 || len > limit {
        return Err(invalid());
    }
    let mut bytes = vec![0; len];
    timeout(IDLE, rx.read_exact(&mut bytes))
        .await?
        .map_err(io::Error::other)?;
    Ok(serde_json::from_slice(&bytes)?)
}

impl Server {
    async fn serve(&self, conn: &Connection) -> io::Result<()> {
        let _slot = self.slots.try_acquire().map_err(io::Error::other)?;
        let (mut tx, mut rx) = timeout(IDLE, conn.accept_bi())
            .await?
            .map_err(io::Error::other)?;
        let request: Request = read(&mut rx, INVENTORY + 4096, IDLE).await?;
        if request.contacts.len() > MAX_ITEMS {
            return Err(invalid());
        }
        let mut records = self.records.clone();
        let record = records.borrow_and_update().clone();
        if binding(&request.caller) != Some(conn.remote_id()) {
            return Err(invalid());
        }
        let scope = request.scope(&record).ok_or_else(invalid)?;
        if scope == Visit::Inventory
            && record.history.digest() != request.digest
            && request.digest != Directory::default().digest()
        {
            self.peer_updates
                .notice(request.caller.id, request.digest, record.assignments());
        }
        let restricted;
        let history = if scope == Visit::Inventory {
            record.history.as_ref()
        } else {
            restricted = request.restrictions(&record, scope)?;
            &restricted
        };
        let offer = async {
            let ids: Vec<Id> = if scope != Visit::Inventory {
                history.index.keys().copied().collect()
            } else if history.digest() == request.digest {
                Vec::new()
            } else {
                history.public().map(|(id, _)| *id).collect()
            };
            send(&mut tx, &ids, INVENTORY).await?;
            let wanted: Vec<Id> = read(&mut rx, INVENTORY, IDLE).await?;
            if !ordered(&wanted) {
                return Err(invalid());
            }
            for id in wanted {
                if ids.binary_search(&id).is_err() {
                    return Err(invalid());
                }
                let item = history.get(&id).ok_or_else(invalid)?;
                let signature = match item {
                    Fact::Deny(report) if report.author != request.recipient => {
                        Some(super::key(&record).sign(&report.reaffirmation(&request.recipient)?))
                    }
                    Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) | Fact::Setting(_) => None,
                };
                send(&mut tx, &(item, signature), MAX_ITEM).await?;
            }
            tx.finish().map_err(io::Error::other)?;
            timeout(IDLE, tx.stopped())
                .await?
                .map_err(io::Error::other)?;
            Ok(())
        };
        tokio::select! {
            biased;
            _ = records.wait_for(|r| request.scope(r) != Some(scope)) => Err(invalid()),
            result=offer=>result,
        }
    }
}

impl ProtocolHandler for Server {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        tokio::select! {
            _=conn.closed()=>{},
            result=timeout(Duration::from_secs(90),self.serve(&conn))=>{
                if !matches!(result,Ok(Ok(()))) {conn.close(0u8.into(),b"visit ended");}
            }
        }
        Ok(())
    }
}

fn ordered(ids: &[Id]) -> bool {
    ids.len() <= MAX_ITEMS && ids.is_sorted_by(|left, right| left < right)
}

/// The fact offered as `id`, or `None` for a setting of a kind only a newer release knows.
/// Such a setting is left out and everything else in the offer lands. It is never stored, so
/// each later visit asks for it again and this Server takes it once it is upgraded. Anything
/// else this release can't read refuses the offer: it may be what ends someone's trust.
fn offered_fact(raw: &RawValue, id: Id) -> io::Result<Option<Fact>> {
    let error = match serde_json::from_str::<Fact>(raw.get()) {
        Ok(item) if item.digest()? == id => return Ok(Some(item)),
        Ok(_) => return Err(invalid()),
        Err(error) => error,
    };
    if Id::from(Sha256::digest(raw.get())) != id || !newer_setting(raw) {
        return Err(error.into());
    }
    static TOLD: Once = Once::new();
    TOLD.call_once(|| {
        tracing::warn!("another Server holds a Cluster setting this release can't read; upgrade this Server to use it");
    });
    Ok(None)
}

fn newer_setting(raw: &RawValue) -> bool {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    enum Newer {
        Setting(Body),
    }
    #[derive(Deserialize)]
    struct Body {
        value: BTreeMap<String, serde::de::IgnoredAny>,
    }
    let Ok(Newer::Setting(body)) = serde_json::from_str(raw.get()) else {
        return false;
    };
    let mut kinds = body.value.keys();
    kinds
        .next()
        .is_some_and(|kind| kinds.next().is_none() && !Value::knows(kind))
}

struct CloseOnDrop(Connection);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close(0u8.into(), b"visit done");
    }
}

pub(super) async fn pull(
    local: &LocalMachine,
    record: &LocalMachineRecord,
    ep: &Endpoint,
    source: Member,
    addr: EndpointAddr,
    resolution: Option<MachineId>,
    reviewed: &mut Option<Id>,
) -> io::Result<bool> {
    if !record.contact(&source, resolution) || binding(&source) != Some(addr.id) {
        return Err(invalid());
    }
    let conn = CloseOnDrop(
        timeout(IDLE, ep.connect(addr, ALPN))
            .await?
            .map_err(io::Error::other)?,
    );
    let (mut tx, mut rx) = timeout(IDLE, conn.0.open_bi())
        .await?
        .map_err(io::Error::other)?;
    let request = Request {
        installation: record.roster().ok_or_else(invalid)?,
        caller: owner(record).ok_or_else(invalid)?,
        recipient: source.clone(),
        resolution,
        contacts: record
            .journal_active
            .iter()
            .filter(|m| resolution.is_some() && m.id != source.id)
            .map(|m| m.waypost_key.0)
            .collect(),
        // Wait on the source's last complete offer. A declined old proof
        // can leave two healthy peers with permanently different histories.
        digest: reviewed.unwrap_or_else(|| record.history.digest()),
    };
    send(&mut tx, &request, INVENTORY + 4096).await?;
    let ids: Vec<Id> = read(&mut rx, INVENTORY, REPLY_WAIT).await?;
    if !ordered(&ids) {
        return Err(invalid());
    }
    let offered =
        (resolution.is_none() && !ids.is_empty()).then(|| Directory::inventory(ids.iter()));
    let wanted: Vec<_> = ids
        .into_iter()
        .filter(|id| !record.history.index.contains_key(id))
        .collect();
    send(&mut tx, &wanted, INVENTORY).await?;
    tx.finish().map_err(io::Error::other)?;
    let mut items = Vec::new();
    let received = async {
        let mut remaining = MAX_BYTES;
        for id in wanted {
            let (raw, signature): (Box<RawValue>, Option<iroh::Signature>) =
                read(&mut rx, MAX_ITEM.min(remaining), IDLE).await?;
            remaining = remaining
                .checked_sub(serde_json::to_vec(&(&raw, signature))?.len())
                .ok_or_else(invalid)?;
            match offered_fact(&raw, id)? {
                Some(item) if request.includes(&item) => items.push((item, signature)),
                None if resolution.is_none() => {}
                Some(_) | None => return Err(invalid()),
            }
        }
        timeout(IDLE, rx.read_to_end(0))
            .await?
            .map_err(io::Error::other)?;
        Ok::<_, io::Error>(())
    }
    .await;
    let before = record.history.revision();
    if !items.is_empty() {
        local
            .receive_facts(source, before, resolution, items, received.is_ok())
            .await
            .map_err(io::Error::other)?;
    }
    received?;
    // A matching digest clears the hint, so the next visit rechecks any
    // omitted prerequisites even without a new announcement.
    *reviewed = offered;
    Ok(local.record().history.revision() != before)
}
