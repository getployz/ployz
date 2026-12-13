//! Shadow only. The lab binds a loopback port and answers fully qualified A queries.
use crate::{
    cutover::{self, Plan},
    source::{self, Address, Inventory},
};
use anyhow::{Context, Result, ensure};
use hickory_proto::{
    op::{Message, MessageType, OpCode, ResponseCode},
    rr::{RData, Record, RecordType, rdata::A},
};
use ployz_core::{MachineSubnet, QualifiedService, SIGNED_SERVICE_KEY_PREFIX};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
    path::Path,
};
use tokio::{
    net::UdpSocket,
    signal::unix::{SignalKind, signal},
};
use waypost::{Changes, Node};

const COPIES: &str = "addresses";
const PROTECTED: &str = "signed";
type View = BTreeMap<String, BTreeSet<Ipv4Addr>>;

fn validate(plan: &Plan, owner: &str, address: &Address) -> Result<QualifiedService> {
    let member = &plan.peers.get(owner).context("unbound publication")?.member;
    let subnet = MachineSubnet::parse(&member.subnet)?;
    ensure!(
        subnet.container_hosts().any(|ip| ip == address.ip),
        "address outside its Machine"
    );
    Ok(QualifiedService::parse(format!(
        "{}/{}",
        address.namespace, address.service
    ))?)
}

fn observe(node: &Node, plan: &Plan, entries: &Inventory) -> Result<()> {
    for value in entries.values().flatten() {
        let address: Address = serde_json::from_str(value)?;
        validate(plan, node.name(), &address)?;
    }
    node.observe(COPIES, entries)?;
    Ok(())
}

fn project(node: &Node, plan: &Plan, copies: &Changes, protected: &Changes) -> Result<View> {
    let mut kept = BTreeSet::new();
    for row in &protected.changes {
        kept.insert(QualifiedService::parse(&row.key)?);
    }
    let mut addresses = Vec::new();
    for row in &copies.changes {
        let address: Address = serde_json::from_str(&row.value)?;
        let name = validate(plan, &row.owner, &address)?;
        if address.signed {
            kept.insert(name.clone());
        }
        addresses.push((name, address));
    }
    // A name kept by a receiver survives the loss of the original publisher.
    for name in &kept {
        node.set(PROTECTED, &name.to_string(), "1")?;
    }
    let mut view = View::new();
    for (name, address) in addresses {
        if address.signed || !kept.contains(&name) {
            view.entry(format!("{}.internal.", name.dns_name()))
                .or_default()
                .insert(address.ip);
        }
    }
    Ok(view)
}

fn answer(packet: &[u8], view: &View) -> Option<Vec<u8>> {
    let message = Message::from_vec(packet).ok()?;
    let [query] = message.queries.as_slice() else {
        return None;
    };
    if message.metadata.message_type != MessageType::Query
        || message.metadata.op_code != OpCode::Query
    {
        return None;
    }
    let mut reply = Message::response(message.metadata.id, OpCode::Query);
    reply.queries.push(query.clone());
    if let Some(addresses) = view.get(&query.name.to_utf8().to_ascii_lowercase()) {
        if query.query_type == RecordType::A {
            reply.answers.extend(
                addresses
                    .iter()
                    .map(|ip| Record::from_rdata(query.name.clone(), 0, RData::A(A(*ip)))),
            );
        }
    } else {
        reply.metadata.response_code = ResponseCode::NXDomain;
    }
    reply.to_vec().ok()
}

fn refresh(node: &Node, plan: &Plan, dir: &Path) -> Result<()> {
    let batch: BTreeMap<String, Option<Address>> = cutover::read(&dir.join("observed.json"))?;
    let entries = batch
        .into_iter()
        .map(|(key, address)| Ok((key, address.map(|a| serde_json::to_string(&a)).transpose()?)))
        .collect::<Result<_>>()?;
    observe(node, plan, &entries)
}

pub async fn serve(plan: &Plan, dir: &Path) -> Result<()> {
    plan.verify_active(dir)?;
    let own = plan.own(dir)?;
    let mut reload = signal(SignalKind::hangup())?;
    let dns = UdpSocket::bind("127.0.0.1:15153").await?;
    let store = dir.join("waypost");
    let seeded = dir.join("seeded");
    let active = dir.join("current.db");
    ensure!(
        !seeded.try_exists()? || store.join("owners.db").try_exists()?,
        "lost replica requires a new identity"
    );
    let node = Node::bind(&store, &own.member.id, cutover::key(dir)?, own.addr).await?;
    if seeded.try_exists()? {
        ensure!(
            node.get(node.name(), "installed", "seed")?.is_some(),
            "unrecognized replica"
        );
    } else {
        for key in source::protections(&active)? {
            let name = QualifiedService::parse(
                key.strip_prefix(SIGNED_SERVICE_KEY_PREFIX)
                    .context("bad key")?,
            )?;
            node.set(PROTECTED, &name.to_string(), "1")?;
        }
        observe(&node, plan, &source::seed(&active)?)?;
        node.set("installed", "seed", "1")?;
        cutover::write(&seeded, b"1")?;
    }
    node.set_peers(
        plan.peers
            .iter()
            .map(|(id, p)| (id.clone(), (p.mesh, p.addr)))
            .collect(),
    )?;
    let mut packet = [0; 2048];
    loop {
        // At this fleet size, rebuild the small answer table after a wake.
        let copies = node.changes(COPIES, 0, None).await?;
        let protected = node.changes(PROTECTED, 0, None).await?;
        let view = project(&node, plan, &copies, &protected)?;
        cutover::write(&dir.join("answers.json"), &serde_json::to_vec(&view)?)?;
        loop {
            tokio::select! {
                update = node.changes(COPIES, copies.cursor, Some(&copies.members)) => { update?; break; },
                update = node.changes(PROTECTED, protected.cursor, Some(&protected.members)) => { update?; break; },
                Some(()) = reload.recv() => {
                    match refresh(&node, plan, dir) {
                        Ok(()) => { cutover::write(&dir.join("observed.ok"), b"accepted")?; break; },
                        Err(error) => eprintln!("keeping the last inventory: {error}"),
                    }
                }
                received = dns.recv_from(&mut packet) => {
                    let (len, client) = received?;
                    if let Some(bytes) = answer(&packet[..len], &view) {
                        dns.send_to(&bytes, client).await?;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cutover::Peer, source::Member};
    use iroh::SecretKey;
    use serde_json::json;

    #[tokio::test]
    async fn a_rejected_batch_cannot_retire_a_working_unsigned_name() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let key = SecretKey::generate();
        let id = "11".repeat(16);
        let peer = Peer {
            mesh: key.public(),
            addr: "127.0.0.1:0".parse()?,
            member: Member {
                id: id.clone(),
                public_key: [1; 32],
                subnet: "10.210.0.0/24".into(),
            },
        };
        let node = Node::bind(dir.path(), &id, key, peer.addr).await?;
        let plan = Plan {
            customer: SecretKey::generate().public(),
            peers: BTreeMap::from([(id, peer)]),
        };
        let address = |ip: &str, signed: bool| {
            Some(
                json!({
                    "service": "web", "namespace": "lab", "ip": ip, "signed": signed
                })
                .to_string(),
            )
        };
        observe(
            &node,
            &plan,
            &Inventory::from([("web".into(), address("10.210.0.5", false))]),
        )?;
        let batch = Inventory::from([
            ("a".into(), address("10.210.0.6", true)),
            ("b".into(), address("10.99.0.7", false)),
        ]);
        assert!(observe(&node, &plan, &batch).is_err());
        let view = project(
            &node,
            &plan,
            &node.changes(COPIES, 0, None).await?,
            &node.changes(PROTECTED, 0, None).await?,
        )?;
        assert_eq!(
            view.get("web.lab.internal."),
            Some(&BTreeSet::from(["10.210.0.5".parse()?]))
        );
        Ok(())
    }
}
