//! Translate a frozen replica locally and derive the address-only shadow inventory.
use anyhow::{Context, Result, ensure};
use ployz_core::{
    ContainerObservation, KeptNames, service_containers, serving_containers, signed_view,
};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(Serialize, Deserialize, Debug, Eq, PartialEq)]
pub struct Member {
    pub id: String,
    pub public_key: [u8; 32],
    pub subnet: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Address {
    pub namespace: String,
    pub service: String,
    pub ip: std::net::Ipv4Addr,
    pub signed: bool,
}

pub type Inventory = BTreeMap<String, Option<String>>;

pub fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn strings(db: &Connection, sql: &str) -> Result<Vec<String>> {
    Ok(db
        .prepare(sql)?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn readonly(path: &Path) -> Result<Connection> {
    let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    ensure!(
        strings(&source, "PRAGMA quick_check")? == ["ok"],
        "damaged snapshot"
    );
    Ok(source)
}

pub fn roster(path: &Path) -> Result<BTreeMap<String, Member>> {
    let db = readonly(path)?;
    let mut members = BTreeMap::new();
    for row in db
        .prepare("SELECT id, info FROM machines")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
    {
        let (id, info) = row?;
        let member: Member = serde_json::from_str(&info)?;
        ensure!(member.id == id, "different member in row");
        members.insert(id, member);
    }
    Ok(members)
}

const WITHDRAWALS: &str = "
    SELECT 'machine' AS kind, id AS name FROM machines__crsql_pks WHERE id NOT IN (SELECT id FROM machines)
    UNION SELECT 'cluster', key FROM cluster__crsql_pks WHERE key NOT IN (SELECT key FROM cluster)
    UNION SELECT 'certificate', hostname FROM certificates__crsql_pks WHERE hostname NOT IN (SELECT hostname FROM certificates)";

// Version clocks are local to each replica. The frozen recovery file keeps
// them. Agreement is over effective values, durable membership and deletions.
pub fn shared(path: &Path) -> Result<String> {
    let db = readonly(path)?;
    let removed = if db.table_exists(None, "withdrawals")? {
        "SELECT kind,name FROM withdrawals"
    } else {
        WITHDRAWALS
    };
    let withdrawals = format!("SELECT json_array(kind,name) FROM ({removed}) ORDER BY kind,name");
    let mut state = Vec::new();
    for sql in [
        "SELECT json_array(key,typeof(value),hex(value)) FROM cluster ORDER BY key",
        "SELECT json_array(hostname,hex(body)) FROM certificates ORDER BY hostname",
        "SELECT json_array(json_remove(info,'$.runtime'),json_extract(info,'$.runtime.management_identity')) FROM machines ORDER BY id",
        &withdrawals,
    ] {
        state.push(strings(&db, sql)?);
    }
    Ok(hash(&serde_json::to_vec(&state)?))
}

pub fn stage(source: &Path, path: &Path, id: &str) -> Result<()> {
    // All files here are private to the original server. No local key or raw
    // service spec goes into a receipt or publication.
    let mut db = Connection::open_in_memory()?;
    let uri = url::Url::from_file_path(source.canonicalize()?)
        .map_err(|_| anyhow::anyhow!("source must be an absolute path"))?;
    db.execute("ATTACH ?1 AS old", [format!("{uri}?mode=ro")])?;
    let tx = db.transaction()?;
    tx.execute_batch(
        "CREATE TABLE cluster AS SELECT * FROM old.cluster;
         CREATE TABLE certificates AS SELECT * FROM old.certificates;
         CREATE TABLE machines AS SELECT id, info FROM old.machines;
         CREATE TABLE addresses(id TEXT PRIMARY KEY, address TEXT NOT NULL);",
    )?;
    tx.execute_batch(&format!("CREATE TABLE withdrawals AS {WITHDRAWALS}"))?;
    let addresses = inventory(source, id)?;
    for (key, value) in &addresses {
        tx.execute("INSERT INTO addresses VALUES (?1,?2)", (key, value))?;
    }
    tx.commit()?;
    let image = db.serialize(rusqlite::MAIN_DB)?;
    fs::write(path, &*image)?;
    ensure!(
        shared(path)? == shared(source)?,
        "shared rows changed on import"
    );
    ensure!(
        roster(path)? == roster(source)?,
        "membership changed on import"
    );
    ensure!(seed(path)? == addresses, "inventory changed on import");
    Ok(())
}

pub fn seed(path: &Path) -> Result<Inventory> {
    let db = readonly(path)?;
    Ok(db
        .prepare("SELECT id,address FROM addresses")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn protections(path: &Path) -> Result<Vec<String>> {
    strings(
        &readonly(path)?,
        "SELECT key FROM cluster WHERE key LIKE 'signed-service:%'",
    )
}

pub fn inventory(path: &Path, id: &str) -> Result<Inventory> {
    let db = readonly(path)?;
    let mut kept = KeptNames::default();
    let guards = strings(&db, "SELECT key FROM cluster")?;
    kept.keep_keys(guards.iter().map(String::as_str));
    let mut copies = Vec::new();
    let mut owners = BTreeSet::new();
    for row in db
        .prepare("SELECT id, machine_id, container FROM containers")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
    {
        let (key, owner, text) = row?;
        let copy: ContainerObservation =
            serde_json::from_str(&text).context("unreadable copy, keep the old baseline")?;
        ensure!(
            copy.machine_id.to_string() == owner && copy.container_id.to_string() == key,
            "misattributed copy"
        );
        if owner == id {
            owners.insert(copy.container_id);
        }
        copies.push(copy);
    }
    kept.keep_signed(&copies);
    let services = service_containers(copies);
    let admitted = signed_view(&services, &kept);
    let mut inventory = Inventory::new();
    for serving in serving_containers(&admitted) {
        let copy = serving.as_observation();
        if owners.contains(&copy.container_id) {
            let addr = Address {
                namespace: copy.namespace.to_string(),
                service: copy.resolved_spec.name.to_string(),
                ip: serving.address().0,
                signed: copy.signed(),
            };
            inventory.insert(
                copy.container_id.to_string(),
                Some(serde_json::to_string(&addr)?),
            );
        }
    }
    Ok(inventory)
}
