//! Pull missing original evidence on the host's authenticated endpoint. A
//! resolution visit discloses only withdrawals of the other contender.

use std::{io, sync::Arc, time::Duration};

use iroh::{
    Endpoint, EndpointAddr,
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler},
};
use ployz_core::{MachineId, authority::Member};
use ployz_decide::member_removal::{self, Standing, Visit};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    sync::{Semaphore, watch},
    time::timeout,
};

use super::{
    directory::{Directory, Dispute, Fact, Id, MAX_BYTES, MAX_ITEM, MAX_ITEMS, binding, invalid},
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
        } else {
            Standing::Removed
        };
        member_removal::visit(!record.assignments().is_empty(), standing, self.resolution)
    }

    fn warnings(&self, record: &LocalMachineRecord) -> io::Result<Directory> {
        let mut warnings = Directory::default();
        for rival in record.conflicts.iter().map(Member::from) {
            if member_removal::rivals(&self.caller, &rival) {
                let report = Dispute::issue(record, self.caller.clone(), rival)?;
                warnings.push(Fact::Dispute(Box::new(report)))?;
            }
        }
        Ok(warnings)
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
        if binding(&request.caller) != Some(conn.remote_id()) {
            return Err(invalid());
        }
        // A held request wakes on publication. Reconnecting repairs a missed final update.
        let initial_scope = request.scope(&initial).ok_or_else(invalid)?;
        if initial_scope == Visit::Inventory && initial.history.digest() == request.digest {
            let _ = timeout(
                HOLD,
                records.wait_for(|r| {
                    r.directory_checkpoint != initial.directory_checkpoint
                        || request.scope(r) != Some(initial_scope)
                }),
            )
            .await;
        }
        let record = records.borrow_and_update().clone();
        let scope = request.scope(&record).ok_or_else(invalid)?;
        let warnings;
        let history = if scope == Visit::Conflict {
            warnings = request.warnings(&record)?;
            &warnings
        } else {
            record.history.as_ref()
        };
        let offer = async {
            let ids: Vec<Id> = match scope {
                Visit::Conflict => history.index.keys().copied().collect(),
                Visit::Inventory if history.digest() == request.digest => Vec::new(),
                Visit::Inventory | Visit::Resolution(_) => history
                    .public()
                    .filter(|(_, item)| request.includes(item))
                    .map(|(id, _)| *id)
                    .collect(),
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
                let item = &history.facts[history.index[&id]];
                let signature = match item {
                    Fact::Deny(report) if report.author != request.recipient => {
                        Some(super::key(&record).sign(&report.reaffirmation(&request.recipient)?))
                    }
                    _ => None,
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
            let (item, signature): (Fact, Option<iroh::Signature>) =
                read(&mut rx, MAX_ITEM.min(remaining), IDLE).await?;
            if item.digest()? != id || !request.includes(&item) {
                return Err(invalid());
            }
            remaining = remaining
                .checked_sub(serde_json::to_vec(&(&item, signature))?.len())
                .ok_or_else(invalid)?;
            items.push((item, signature));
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
