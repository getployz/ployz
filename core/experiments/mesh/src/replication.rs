//! Run inside the independent DNS service. The QUIC endpoints are bound
//! only to management addresses on WireGuard. Absence never removes a peer.
use crate::{
    catalog,
    cutover::{self, Peer},
};
use anyhow::{Context, Result, ensure};
use ployz_core::{
    ManagementAddress, MembershipEvidence, RttObservation, WireGuardPublicKey, management_address,
    rtt_statistics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    time::{Duration, Instant},
};
use waypost::Node;

const SAMPLE: Duration = Duration::from_secs(1);
const REFRESH: Duration = Duration::from_millis(50);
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

fn address(peer: &Peer) -> ManagementAddress {
    management_address(WireGuardPublicKey(peer.member.public_key))
}

fn previous_outages(path: &Path) -> BTreeMap<ManagementAddress, Option<Instant>> {
    Paths::read(path)
        .unwrap_or_default()
        .membership
        .into_iter()
        .filter_map(|(addr, state)| (state == MembershipEvidence::Down).then_some((addr, None)))
        .collect()
}

fn caught_up(db: &mut rusqlite::Connection, node: &Node, peer: &Peer) -> Result<bool> {
    let Some(view) = node.view(&peer.member.id, catalog::TOPIC, 0)? else {
        return Ok(false);
    };
    Ok(catalog::project(db, &peer.member, view.entries)? != catalog::Applied::Pending)
}

async fn sample(
    db: &mut rusqlite::Connection,
    node: &Node,
    roster: &BTreeMap<String, Peer>,
    seen: &mut BTreeMap<ManagementAddress, Option<Instant>>,
) -> Paths {
    let mut paths = Paths::default();
    let live = node.peers(None).await;
    let rtt = node.rtts();
    for (id, peer) in roster {
        if id == node.name() {
            continue;
        }
        let at = seen
            .entry(address(peer))
            .or_insert_with(|| Some(Instant::now()));
        let down = at.is_none_or(|t| t.elapsed() >= MAX_AGE);
        let state = if live.contains(id) && (!down || caught_up(db, node, peer).unwrap_or(false)) {
            *at = Some(Instant::now());
            MembershipEvidence::Up
        } else if down {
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

pub async fn serve(
    dir: &Path,
    sample_path: &Path,
    stop: impl std::future::Future<Output = ()>,
) -> Result<()> {
    let mut db = catalog::connect(&dir.join(catalog::DATABASE))?;
    let owner = catalog::check_binding(dir, &db)?;
    let roster = catalog::members(&db)?;
    let own = roster
        .get(&owner)
        .context("this Machine is no longer a member")?;
    let writer = catalog::connect(&dir.join(catalog::DATABASE))?;
    let ep = waypost::direct::endpoint(cutover::key(dir)?, own.addr, None).await?;
    let node = match Node::attach_database(writer, &own.member.id, ep.clone()) {
        Ok(node) => node,
        Err(e) => {
            ep.close().await;
            return Err(e);
        }
    };
    let router = iroh::protocol::Router::builder(ep)
        .accept(waypost::ALPN, node.protocol())
        .spawn();
    let result = tokio::select! {
        () = stop => Ok(()),
        result = replicate(own, &mut db, &node, sample_path) => result,
    };
    router.shutdown().await?;
    result
}

fn publish(
    db: &rusqlite::Connection,
    node: &Node,
    own: &Peer,
) -> Result<(i64, BTreeMap<String, Peer>)> {
    let before = catalog::revision(db)?;
    let mut roster = catalog::members(db)?;
    catalog::publish(&own.member, node)?;
    if !roster.contains_key(node.name()) {
        roster.clear();
    }
    node.set_peers(
        roster
            .iter()
            .map(|(id, p)| (id.clone(), (p.mesh, p.addr)))
            .collect(),
    )?;
    Ok((before, roster))
}

async fn replicate(
    own: &Peer,
    db: &mut rusqlite::Connection,
    node: &Node,
    sample_path: &Path,
) -> Result<()> {
    let (mut published, mut roster) = publish(db, node, own)?;
    db.busy_timeout(Duration::ZERO)?;
    let mut seen = previous_outages(sample_path);
    let mut cursors = BTreeMap::<String, u64>::new();
    let mut tick = tokio::time::interval(REFRESH);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut heartbeat = tokio::time::interval(SAMPLE);
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                let paths = sample(db, node, &roster, &mut seen).await;
                cutover::write(sample_path, &serde_json::to_vec(&paths)?)?;
            }
            _ = tick.tick() => {
                for peer in roster.values().filter(|p| p.member.id != node.name()) {
                    let member = &peer.member;
                    let version = cursors.entry(member.id.clone()).or_default();
                    let Some(view) = node.view(&member.id, catalog::TOPIC, *version)? else {
                        continue;
                    };
                    if let Err(error) = catalog::project(db, member, view.entries) {
                        if busy(&error) {
                            continue;
                        }
                        eprintln!("retained the previous inventory of {}: {error}", member.id);
                    }
                    *version = view.version;
                }
                if catalog::revision(db)? != published {
                    (published,roster) = publish(db,node,own)?;
                    cursors.retain(|name,_|roster.contains_key(name));
                    seen.retain(|address_before,_|roster.values().any(|peer|address(peer)==*address_before));
                }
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
