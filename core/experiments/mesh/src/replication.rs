//! Run inside the independent DNS service. The QUIC endpoints are bound
//! only to management addresses on WireGuard. Absence never removes a peer.
use crate::{
    catalog,
    cutover::{self, Plan},
};
use anyhow::{Result, ensure};
use ployz_core::{
    ManagementAddress, MembershipEvidence, RttObservation, WireGuardPublicKey, management_address,
    rtt_statistics,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    net::{IpAddr, SocketAddr},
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

fn address(peer: &cutover::Peer) -> ManagementAddress {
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

fn caught_up(db: &mut rusqlite::Connection, node: &Node, peer: &cutover::Peer) -> Result<bool> {
    let Some(view) = node.view(&peer.member.id, catalog::TOPIC, 0)? else {
        return Ok(false);
    };
    Ok(catalog::project(db, &peer.member, view.entries)? != catalog::Applied::Pending)
}

async fn sample(
    db: &mut rusqlite::Connection,
    node: &Node,
    plan: &Plan,
    seen: &mut BTreeMap<ManagementAddress, Option<Instant>>,
) -> Paths {
    let mut paths = Paths::default();
    let live = node.peers(None).await;
    let rtt = node.rtts();
    for (id, peer) in &plan.peers {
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
    let plan = Plan::load(dir)?;
    plan.verify_active(dir)?;
    let own = plan.own(dir)?;
    ensure!(
        plan.peers
            .values()
            .all(|peer| peer.addr == SocketAddr::new(IpAddr::V6(address(peer).0), 7570)),
        "pilot requires the dedicated WireGuard socket"
    );
    let mut db = catalog::connect(&dir.join(catalog::DATABASE))?;
    catalog::check_binding(dir, &plan, &db)?;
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
        result = replicate(&plan, own, &mut db, &node, sample_path) => result,
    };
    router.shutdown().await?;
    result
}

async fn replicate(
    plan: &Plan,
    own: &cutover::Peer,
    db: &mut rusqlite::Connection,
    node: &Node,
    sample_path: &Path,
) -> Result<()> {
    let mut published = catalog::publish(&own.member, node)?;
    node.set_peers(
        plan.peers
            .iter()
            .map(|(id, p)| (id.clone(), (p.mesh, p.addr)))
            .collect(),
    )?;

    db.busy_timeout(Duration::ZERO)?;
    let mut seen = previous_outages(sample_path);
    let mut peers = plan
        .peers
        .values()
        .filter(|p| p.member.id != node.name())
        .map(|p| (&p.member, 0))
        .collect::<Vec<_>>();
    let mut tick = tokio::time::interval(REFRESH);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut heartbeat = tokio::time::interval(SAMPLE);
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                let paths = sample(db, node, plan, &mut seen).await;
                cutover::write(sample_path, &serde_json::to_vec(&paths)?)?;
            }
            _ = tick.tick() => {
                for (member, version) in &mut peers {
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
                    published = catalog::publish(&own.member, node)?;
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
