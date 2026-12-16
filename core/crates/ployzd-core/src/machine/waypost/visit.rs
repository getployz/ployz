//! Pull missing original evidence on the host's authenticated endpoint. A
//! resolution visit discloses only withdrawals of the other contender.

use std::{io, sync::Arc, time::Duration};

use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler},
};
use ployz_core::{MachineId, authority::Member};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    sync::{Semaphore, watch},
    time::timeout,
};

use super::{
    directory::{Directory, Fact, Id, MAX_BYTES, MAX_ITEM, MAX_ITEMS, binding, invalid},
    owner,
};
use crate::machine::{LocalMachine, LocalMachineRecord, RosterIdentity};

pub(super) const ALPN: &[u8] = b"ployz/members/1";
const IDLE: Duration = Duration::from_secs(10);
const HOLD: Duration = Duration::from_secs(25);
const INVENTORY: usize = MAX_ITEMS * 132 + 16;

#[derive(Debug)]
pub(super) struct Server {
    pub records: watch::Receiver<Arc<LocalMachineRecord>>,
    pub slots: Semaphore,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    installation: RosterIdentity,
    caller: Member,
    recipient: Member,
    resolution: Option<MachineId>,
    digest: Id,
}

impl Request {
    fn authorized(&self, record: &LocalMachineRecord) -> bool {
        record.roster() == Some(self.installation)
            && owner(record).as_ref() == Some(&self.recipient)
            && record
                .assignments()
                .iter()
                .any(|row| Member::from(row) == self.caller)
    }

    fn includes(&self, fact: &Fact) -> bool {
        self.resolution
            .is_none_or(|target| matches!(fact,Fact::Deny(report) if report.target.id==target))
    }
}

async fn send(tx: &mut SendStream, value: &impl Serialize, limit: usize) -> io::Result<()> {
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

async fn read<T: DeserializeOwned>(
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
        let request: Request = read(&mut rx, 4096, IDLE).await?;
        let mut records = self.records.clone();
        let initial = records.borrow_and_update().clone();
        if binding(&request.caller) != Some(conn.remote_id()) || !request.authorized(&initial) {
            return Err(invalid());
        }
        // A held request wakes on publication. Reconnecting repairs a missed final update.
        if request.resolution.is_none() && initial.history.digest() == request.digest {
            let _ = timeout(
                HOLD,
                records.wait_for(|r| {
                    r.directory_checkpoint != initial.directory_checkpoint || !request.authorized(r)
                }),
            )
            .await;
        }
        let record = records.borrow_and_update().clone();
        if !request.authorized(&record) {
            return Err(invalid());
        }
        let history = &record.history;
        let offer = async {
            let ids: Vec<Id> = if request.resolution.is_none() && history.digest() == request.digest
            {
                Vec::new()
            } else {
                history
                    .index
                    .iter()
                    .filter(|(_, i)| request.includes(&history.facts[**i]))
                    .map(|(id, _)| *id)
                    .collect()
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
                send(&mut tx, &history.facts[history.index[&id]], MAX_ITEM).await?;
            }
            tx.finish().map_err(io::Error::other)?;
            timeout(IDLE, tx.stopped())
                .await?
                .map_err(io::Error::other)?;
            Ok(())
        };
        tokio::select! {
            biased;
            _=records.wait_for(|r|!request.authorized(r))=>Err(invalid()),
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
    ids.len() <= MAX_ITEMS && ids.windows(2).all(|pair| pair[0] < pair[1])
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
    let conn = timeout(IDLE, ep.connect(addr, ALPN))
        .await?
        .map_err(io::Error::other)?;
    let (mut tx, mut rx) = timeout(IDLE, conn.open_bi())
        .await?
        .map_err(io::Error::other)?;
    let request = Request {
        installation: record.roster().ok_or_else(invalid)?,
        caller: owner(record).ok_or_else(invalid)?,
        recipient: source.clone(),
        resolution,
        // Wait on the source's last complete offer. A declined old proof
        // can leave two healthy peers with permanently different histories.
        digest: reviewed.unwrap_or_else(|| record.history.digest()),
    };
    send(&mut tx, &request, 4096).await?;
    let ids: Vec<Id> = read(&mut rx, INVENTORY, HOLD + IDLE).await?;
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
            let item: Fact = read(&mut rx, MAX_ITEM.min(remaining), IDLE).await?;
            if item.digest()? != id || !request.includes(&item) {
                return Err(invalid());
            }
            remaining = remaining
                .checked_sub(serde_json::to_vec(&item)?.len())
                .ok_or_else(invalid)?;
            items.push(item);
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
    // A held request with no changes clears the hint. The next visit
    // rechecks any omitted prerequisites even without a new announcement.
    *reviewed = offered;
    Ok(local.record().history.revision() != before)
}
