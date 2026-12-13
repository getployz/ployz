use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Serialize, Deserialize, Debug, Eq, PartialEq)]
pub struct Member {
    pub id: String,
    pub public_key: [u8; 32],
    pub subnet: String,
}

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

pub(crate) fn stage(
    source: &Path,
    path: &Path,
    id: &str,
    plan: &crate::cutover::Plan,
) -> Result<()> {
    // All files here are private to the original server. No local key or raw
    // service spec goes into a receipt or publication.
    let mut db = Connection::open_in_memory()?;
    let uri = url::Url::from_file_path(source.canonicalize()?)
        .map_err(|_| anyhow::anyhow!("source must be an absolute path"))?;
    db.execute("ATTACH ?1 AS old", [format!("{uri}?mode=ro")])?;
    let tx = db.transaction()?;
    crate::catalog::stage(&tx, plan, id)?;
    tx.execute_batch(&format!("CREATE TABLE withdrawals AS {WITHDRAWALS}"))?;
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
    Ok(())
}
