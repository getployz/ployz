//! Run inside the independent DNS service. The QUIC endpoints are bound
//! only to management addresses on WireGuard. Absence never removes a peer.
use crate::{
    catalog::{self, Entries},
    cutover::{self, Plan},
};
use anyhow::{Context, Result, ensure};
use ployz_core::{
    ManagementAddress, MembershipEvidence, RttObservation, WireGuardPublicKey, management_address,
    rtt_statistics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    net::{IpAddr, SocketAddr},
    path::Path,
    time::{Duration, Instant},
};
use waypost::Node;

const UNREACHABLE: Duration = Duration::from_secs(20);
const SAMPLE: Duration = Duration::from_secs(1);
const REFRESH: Duration = Duration::from_millis(125);
const MAX_AGE: Duration = Duration::from_secs(5);

#[derive(Default, Serialize, Deserialize)]
pub struct Paths {
    pub membership: BTreeMap<ManagementAddress, MembershipEvidence>,
    pub rtts: Vec<RttObservation>,
}

impl Paths {
    pub fn read(path: &Path) -> Result<Self> {
        let file = fs::File::open(path)?;
        ensure!(
            file.metadata()?.modified()?.elapsed()? < MAX_AGE,
            "mesh sample expired"
        );
        Ok(serde_json::from_reader(file)?)
    }
}

fn address(peer: &cutover::Peer) -> ManagementAddress {
    management_address(WireGuardPublicKey(peer.member.public_key))
}

async fn sample(node: &Node, plan: &Plan, seen: &mut BTreeMap<String, Instant>) -> Paths {
    let mut paths = Paths::default();
    let live = node.peers(None).await;
    let rtt = node.rtts();
    for (id, peer) in &plan.peers {
        if id == node.name() {
            continue;
        }
        let at = seen.entry(id.clone()).or_insert_with(Instant::now);
        let state = if live.contains(id) {
            *at = Instant::now();
            MembershipEvidence::Up
        } else if at.elapsed() >= UNREACHABLE {
            MembershipEvidence::Down
        } else {
            MembershipEvidence::Suspect
        };
        paths.membership.insert(address(peer), state);
        if let Some(statistics) = rtt
            .get(id)
            .and_then(|d| rtt_statistics(&[d.as_secs_f64() * 1000.]))
        {
            paths.rtts.push(RttObservation {
                peer_id: id.clone(),
                address: peer.addr,
                machine: None,
                statistics,
                path: None,
                wireguard: None,
            });
        }
    }
    paths
}

pub async fn serve(dir: &Path, sample_path: &Path) -> Result<()> {
    let plan = Plan::load(dir)?;
    plan.verify_active(dir)?;
    let own = plan.own(dir)?;
    ensure!(
        plan.peers
            .values()
            .all(|peer| peer.addr == SocketAddr::new(IpAddr::V6(address(peer).0), 7570)),
        "pilot requires the dedicated WireGuard socket"
    );
    let store = dir.join("live/replicas");
    let mut db = catalog::connect(&dir.join(catalog::DATABASE))?;
    catalog::check_binding(dir, &plan, &db)?;
    let node = Node::bind(&store, &own.member.id, cutover::key(dir)?, own.addr).await?;
    catalog::resume(&db, &own.member, &node)?;
    let mut published = catalog::publish(&db, &own.member, &node)?;
    node.set_peers(
        plan.peers
            .iter()
            .map(|(id, p)| (id.clone(), (p.mesh, p.addr)))
            .collect(),
    )?;

    let mut seen = BTreeMap::new();
    let mut views: BTreeMap<String, Entries> = BTreeMap::new();
    let mut cursor = 0;
    let mut members = None;
    let mut tick = tokio::time::interval(REFRESH);
    let mut heartbeat = tokio::time::interval(SAMPLE);
    let mut dirty = BTreeSet::new();
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                let paths = sample(&node, &plan, &mut seen).await;
                cutover::write(sample_path, &serde_json::to_vec(&paths)?)?;
            }
            _ = tick.tick() => {
                for owner in std::mem::take(&mut dirty) {
                    let member = &plan.peers.get(&owner).context("unbound publication")?.member;
                    if let Err(error) = catalog::project(&mut db, member, views[&owner].clone()) {
                        if busy(&error) {
                            dirty.insert(owner);
                        } else {
                            eprintln!("retained the previous inventory of {owner}: {error}");
                        }
                    }
                }
                if catalog::revision(&db)? != published {
                    published = catalog::publish(&db, &own.member, &node)?;
                }
            }
            batch = node.changes(catalog::TOPIC, cursor, members.as_deref()) => {
                let batch = batch?;
                for change in batch.changes {
                    if change.owner == node.name() {
                        continue;
                    }
                    dirty.insert(change.owner.clone());
                    let rows = views.entry(change.owner).or_default();
                    if change.deleted {
                        rows.remove(&change.key);
                    } else {
                        rows.insert(change.key, change.value);
                    }
                }
                members = Some(batch.members);
                cursor = batch.cursor;
            }
        }
    }
}

fn busy(error: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    matches!(
        error
            .downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code),
        Some(DatabaseBusy | DatabaseLocked)
    )
}
