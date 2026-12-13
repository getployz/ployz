//! A Machine publishes its own observed rows. Accepted declarations survive
//! their author. Only the local daemon can issue a new declaration.
use crate::{
    cutover::{self, Plan},
    source::{Member, hash},
};
use anyhow::{Context, Result, bail, ensure};
use ployz_core::{
    CADDY_ADMIN_ENV, ContainerKind, ContainerObservation, DockerVolume, DockerVolumeName, Machine,
    MachineSubnet, QualifiedService, SIGNED_SERVICE_KEY_PREFIX, signed_service_key,
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::Duration,
};

pub const DATABASE: &str = "live/catalog.db";
pub const TOPIC: &str = "ployz.catalog.v1";
const INDEX: &str = "summary";

const SCHEMA: &str = include_str!("../../../crates/ployzd-core/src/corrosion/schema.sql");

pub type Entries = BTreeMap<String, String>;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Summary {
    binding: String,
    revision: i64,
    hash: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Register {
    revision: i64,
    writer: String,
    value: Option<Cell>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
enum Cell {
    Text(String),
    Integer(i64),
}

impl Cell {
    fn from_row(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<Option<Self>> {
        use rusqlite::types::ValueRef;
        match row.get_ref(column)? {
            ValueRef::Null => Ok(None),
            ValueRef::Integer(i) => Ok(Some(Self::Integer(i))),
            ValueRef::Text(_) => row.get(column).map(Self::Text).map(Some),
            v => Err(rusqlite::Error::InvalidColumnType(
                column,
                "value".into(),
                v.data_type(),
            )),
        }
    }
}

impl rusqlite::ToSql for Cell {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        match self {
            Self::Text(text) => text.to_sql(),
            Self::Integer(i) => i.to_sql(),
        }
    }
}

pub fn connect(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.pragma_update(None, "synchronous", "FULL")?;
    Ok(db)
}

fn identity(db: &Connection) -> Result<String> {
    Ok(db.query_row("SELECT id FROM local", [], |row| row.get(0))?)
}

/// Build exactly the database the pilot will open. A malformed row must
/// prevent a receipt while the operator can still abort.
pub(crate) fn stage(db: &Connection, plan: &Plan, owner: &str) -> Result<()> {
    db.execute_batch(SCHEMA)?;
    db.execute_batch(
            "INSERT INTO cluster SELECT key,value FROM old.cluster;
             INSERT INTO certificates SELECT hostname,body FROM old.certificates;
             INSERT INTO machines(id,info) SELECT id,info FROM old.machines;
             INSERT INTO containers(id,container,machine_id) SELECT id,container,machine_id FROM old.containers;
             INSERT INTO volumes SELECT machine_id,name,volume FROM old.volumes;
             CREATE TABLE removed AS SELECT id FROM old.machines__crsql_pks WHERE id NOT IN (SELECT id FROM machines);
             CREATE TABLE local(id TEXT PRIMARY KEY, binding TEXT NOT NULL, advertised TEXT, pending TEXT);
             CREATE TABLE versions(owner TEXT PRIMARY KEY, revision INTEGER NOT NULL, digest TEXT);
             CREATE TABLE facts(kind TEXT, name TEXT, writer TEXT NOT NULL, revision INTEGER NOT NULL, value,
                                PRIMARY KEY(kind,name));
             CREATE TRIGGER frozen_install AFTER INSERT ON machines BEGIN SELECT RAISE(ABORT,'fixed roster'); END;
             CREATE TRIGGER frozen_removal BEFORE DELETE ON machines BEGIN SELECT RAISE(ABORT,'fixed roster'); END;",
        )?;
    db.execute(
        "INSERT INTO local VALUES(?1,?2,NULL,NULL)",
        (owner, plan.digest()?),
    )?;
    db.execute("INSERT INTO versions VALUES(?1,1,NULL)", [owner])?;
    validate_import(db, plan)
}

/// The decision and its import stay immutable. Never recreate the live
/// catalog after it has started accepting writes.
pub fn provision(dir: &Path, plan: &Plan) -> Result<()> {
    plan.verify_active(dir)?;
    let owner = &plan.own(dir)?.member.id;
    let live = dir.join(DATABASE);
    let marker = dir.join("provisioned");
    let binding = hash(&fs::read(dir.join("decision.json"))?);
    if !live.try_exists()? {
        ensure!(
            !marker.try_exists()?,
            "lost catalog requires supervised recovery"
        );
        plan.verify_frozen(dir)?;
        let bytes = fs::read(dir.join("current.db"))?;
        plan.verify_frozen(dir)?;
        fs::create_dir_all(dir.join("live"))?;
        cutover::write(&live, &bytes)?;
    }
    let db = connect(&live)?;
    verify_binding(&db, owner, &plan.digest()?)?;
    if marker.try_exists()? {
        ensure!(
            fs::read_to_string(marker)? == binding,
            "different catalog binding"
        );
    } else {
        db.execute_batch("DROP TABLE IF EXISTS addresses; DROP TABLE IF EXISTS ingress_routes;")?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        cutover::write(&marker, binding.as_bytes())?;
    }
    Ok(())
}

fn binding(db: &Connection) -> Result<String> {
    Ok(db.query_row("SELECT binding FROM local", [], |r| r.get(0))?)
}

fn verify_binding(db: &Connection, owner: &str, expected: &str) -> Result<()> {
    ensure!(
        identity(db)? == owner && binding(db)? == expected,
        "catalog belongs to a different cutover"
    );
    Ok(())
}

pub fn check_binding(dir: &Path, plan: &Plan, db: &Connection) -> Result<()> {
    let binding = hash(&fs::read(dir.join("decision.json"))?);
    ensure!(
        fs::read_to_string(dir.join("provisioned"))? == binding,
        "unprovisioned catalog"
    );
    verify_binding(db, &plan.own(dir)?.member.id, &plan.digest()?)
}

fn machine(db: &Connection, owner: &str) -> Result<String> {
    Ok(
        db.query_row("SELECT info FROM machines WHERE id=?1", [owner], |row| {
            row.get(0)
        })?,
    )
}

fn check_copy(owner: &Member, key: &str, encoded: &str) -> Result<Option<String>> {
    let copy: ContainerObservation = serde_json::from_str(encoded)?;
    ensure!(
        copy.machine_id.as_str() == owner.id && copy.container_id.as_str() == key,
        "misaddressed container"
    );
    if let Some(address) = copy.address {
        ensure!(
            MachineSubnet::parse(&owner.subnet)?
                .container_hosts()
                .any(|ip| ip == address.0),
            "address outside its Machine"
        );
    }
    let spec = &copy.resolved_spec;
    ensure!(
        spec.container
            .environment
            .keys()
            .all(|key| key == CADDY_ADMIN_ENV)
            && spec
                .pre_deploy
                .as_ref()
                .is_none_or(|hook| hook.environment.is_empty()),
        "unredacted environment"
    );
    let mut redacted = spec.mount_graph.clone();
    redacted.redact_config_content();
    ensure!(redacted == spec.mount_graph, "unredacted config");
    Ok(
        (copy.kind == ContainerKind::ServiceContainer && copy.signed())
            .then(|| signed_service_key(&copy.identity())),
    )
}

fn check_volume(owner: &Member, key: &str, encoded: &str) -> Result<()> {
    DockerVolumeName::parse(key)?;
    if encoded == "{}" {
        return Ok(());
    }
    let volume: DockerVolume = serde_json::from_str(encoded).context("unreadable volume")?;
    ensure!(
        volume.id.machine_id.as_str() == owner.id && volume.id.name.as_str() == key,
        "misaddressed volume"
    );
    Ok(())
}

fn inventory(db: &Connection, member: &Member) -> Result<Entries> {
    let owner = &member.id;
    let mut rows = db
        .prepare(
            "SELECT 'c/'||id,container FROM containers WHERE machine_id=?1
         UNION ALL SELECT 'v/'||name,volume FROM volumes WHERE machine_id=?1",
        )?
        .query_map([owner], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Entries>>()?;
    rows.insert("machine".into(), machine(db, owner)?);
    for (key, value) in &rows {
        if let Some(id) = key.strip_prefix("c/") {
            if let Some(name) = check_copy(member, id, value)? {
                require_guard(db, &name)?;
            }
        } else if let Some(id) = key.strip_prefix("v/") {
            check_volume(member, id, value)?;
        }
    }
    Ok(rows)
}

fn validate_import(db: &Connection, plan: &Plan) -> Result<()> {
    let orphans: i64 = db.query_row(
        "SELECT count(*) FROM (SELECT machine_id FROM containers UNION SELECT machine_id FROM volumes)
         WHERE machine_id NOT IN (SELECT id FROM machines)",
        [],
        |r| r.get(0),
    )?;
    ensure!(orphans == 0, "unowned entries need operator review");
    for (owner, peer) in &plan.peers {
        let local: Machine = serde_json::from_str(&machine(db, owner)?)?;
        ensure!(
            local.runtime.management_identity.is_some() && !local.runtime.leaving,
            "every Machine needs a stable management identity"
        );
        inventory(db, &peer.member)?;
    }
    Ok(())
}

fn require_guard(db: &Connection, name: &str) -> Result<()> {
    ensure!(
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM cluster WHERE key=?1)",
            [name],
            |r| r.get::<_, bool>(0)
        )?,
        "missing signed-service protection"
    );
    Ok(())
}

type Facts = BTreeMap<(String, String), Cell>;
fn declarations(db: &Connection) -> Result<Facts> {
    Ok(db
        .prepare(
            "SELECT 'cluster',key,value FROM cluster
         UNION ALL SELECT 'certificate',hostname,body FROM certificates",
        )?
        .query_map([], |r| {
            Ok((
                (r.get(0)?, r.get(1)?),
                Cell::from_row(r, 2)?.ok_or(rusqlite::Error::InvalidQuery)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn bump(db: &Connection) -> Result<()> {
    ensure!(
        db.execute(
            "UPDATE versions SET revision=revision+1 WHERE owner=(SELECT id FROM local)",
            []
        )? == 1,
        "lost publication counter"
    );
    Ok(())
}

pub fn revision(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "SELECT revision FROM versions WHERE owner=(SELECT id FROM local)",
        [],
        |r| r.get(0),
    )?)
}

pub fn edit<T>(db: &mut Connection, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let owner = identity(&tx)?;
    let before = declarations(&tx)?;
    let activity = tx.total_changes();
    let result = f(&tx)?;
    if tx.total_changes() != activity {
        let after = declarations(&tx)?;
        let revision: i64 =
            tx.query_row("SELECT 1+coalesce(max(revision),0) FROM facts", [], |r| {
                r.get(0)
            })?;
        for key in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
            if before.get(key) == after.get(key) {
                continue;
            }
            let reg = Register {
                revision,
                writer: owner.clone(),
                value: after.get(key).cloned(),
            };
            check_declaration(&tx, &key.0, &key.1, &reg)?;
            if key.0 == "cluster"
                && receipt(&key.1)
                && let (Some(first @ Cell::Integer(at)), Some(Cell::Integer(next))) =
                    (before.get(key), reg.value.as_ref())
                && next > at
            {
                tx.execute("UPDATE cluster SET value=?1 WHERE key=?2", (first, &key.1))?;
                continue;
            }
            save(&tx, &key.0, &key.1, &reg)?;
        }
        bump(&tx)?;
    }
    tx.commit()?;
    Ok(result)
}

fn receipt(name: &str) -> bool {
    name.starts_with("session-signed/") || name.starts_with("session-version/")
}

fn check_declaration(db: &Connection, kind: &str, name: &str, reg: &Register) -> Result<()> {
    ensure!(
        reg.revision > 0
            && !name.is_empty()
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM machines WHERE id=?1)",
                [&reg.writer],
                |r| r.get::<_, bool>(0)
            )?,
        "unknown declaration writer"
    );
    match kind {
        "certificate" => {
            if let Some(value) = &reg.value {
                let Cell::Text(text) = value else {
                    bail!("certificate is not JSON")
                };
                let _: serde_json::Value = serde_json::from_str(text)?;
            }
        }
        "cluster" => {
            if let Some(service) = name.strip_prefix(SIGNED_SERVICE_KEY_PREFIX) {
                QualifiedService::parse(service)?;
                ensure!(
                    reg.value == Some(Cell::Integer(1)),
                    "cannot withdraw a signed service"
                );
            } else if receipt(name) {
                ensure!(
                    matches!(reg.value,Some(Cell::Integer(time)) if time>0),
                    "invalid receipt"
                );
            } else if let Some(proxy) = name.strip_prefix("proxy:") {
                ensure!(
                    proxy == reg.writer && matches!(reg.value, Some(Cell::Text(_))),
                    "only a proxy can publish its state"
                );
            } else {
                ensure!(
                    matches!(name, "name" | "doors") && matches!(reg.value, Some(Cell::Text(_))),
                    "declaration frozen in this rehearsal"
                );
            }
        }
        _ => bail!("unknown declaration"),
    }
    Ok(())
}

fn save(db: &Connection, kind: &str, name: &str, reg: &Register) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO facts VALUES(?1,?2,?3,?4,?5)",
        params![kind, name, reg.writer, reg.revision, reg.value],
    )?;
    Ok(())
}

fn retain(db: &Connection, kind: &str, name: &str, new: &Register) -> Result<bool> {
    check_declaration(db, kind, name, new)?;
    // The witness may have been imported before there were any versioned facts.
    if kind == "cluster"
        && receipt(name)
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM cluster WHERE key=?1 AND value<?2)",
            (name, &new.value),
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(false);
    }
    let previous = db
        .query_row(
            "SELECT revision,writer,value FROM facts WHERE kind=?1 AND name=?2",
            (kind, name),
            |r| {
                Ok(Register {
                    revision: r.get(0)?,
                    writer: r.get(1)?,
                    value: Cell::from_row(r, 2)?,
                })
            },
        )
        .optional()?;
    if let Some(old) = previous {
        if (new.revision, &new.writer) == (old.revision, &old.writer) {
            ensure!(
                new.value == old.value,
                "conflicting declaration at one version"
            );
            return Ok(false);
        }
        if !(kind == "cluster" && receipt(name) && new.value != old.value)
            && (new.revision, &new.writer) < (old.revision, &old.writer)
        {
            return Ok(false);
        }
    }
    match (kind, &new.value) {
        ("certificate", Some(value)) => db.execute(
            "INSERT OR REPLACE INTO certificates VALUES(?1,?2)",
            (name, value),
        )?,
        ("certificate", None) => {
            db.execute("DELETE FROM certificates WHERE hostname=?1", [name])?
        }
        ("cluster", Some(value)) => db.execute(
            "INSERT OR REPLACE INTO cluster VALUES(?1,?2)",
            (name, value),
        )?,
        _ => bail!("declaration cannot be withdrawn"),
    };
    save(db, kind, name, new)?;
    Ok(true)
}

pub fn snapshot(db: &Connection, member: &Member) -> Result<(i64, Entries)> {
    let tx = db.unchecked_transaction()?;
    let owner = identity(&tx)?;
    ensure!(member.id == owner, "publishing as a different Machine");
    let mut entries = inventory(&tx, member)?;
    for row in tx
        .prepare("SELECT kind,name,writer,revision,value FROM facts")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                Register {
                    writer: r.get(2)?,
                    revision: r.get(3)?,
                    value: Cell::from_row(r, 4)?,
                },
            ))
        })?
    {
        let (kind, name, reg) = row?;
        entries.insert(format!("f/{kind}/{name}"), serde_json::to_string(&reg)?);
    }
    let revision = revision(&tx)?;
    let binding = binding(&tx)?;
    tx.commit()?;
    let summary = Summary {
        binding,
        revision,
        hash: hash(&serde_json::to_vec(&entries)?),
    };
    entries.insert(INDEX.to_owned(), serde_json::to_string(&summary)?);
    Ok((revision, entries))
}

#[derive(Eq, PartialEq, Debug)]
pub enum Applied {
    Pending,
    Same,
    Published,
}

fn assess(summary: &Summary, held: Option<(i64, String)>, entries: &Entries) -> Result<Applied> {
    if let Some((revision, digest)) = held {
        ensure!(
            summary.revision >= revision,
            "restored owner needs a new identity"
        );
        if summary.revision == revision {
            ensure!(
                digest == summary.hash,
                "different inventory at one generation"
            );
            return Ok(Applied::Same);
        }
    }
    if hash(&serde_json::to_vec(entries)?) != summary.hash {
        return Ok(Applied::Pending);
    }
    Ok(Applied::Published)
}

/// Different entries can arrive separately. Keep the last complete projection
/// until the authenticated owner's summary describes the entire batch.
pub fn project(db: &mut Connection, peer: &Member, mut entries: Entries) -> Result<Applied> {
    let owner = &peer.id;
    ensure!(identity(db)? != *owner, "local echo");
    let Some(header) = entries.remove(INDEX) else {
        return Ok(Applied::Pending);
    };
    let summary: Summary = serde_json::from_str(&header)?;
    ensure!(summary.revision > 0, "invalid generation");
    ensure!(summary.binding == binding(db)?, "different cutover");
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let held = tx
        .query_row(
            "SELECT revision,digest FROM versions WHERE owner=?1",
            [owner],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let assessment = assess(&summary, held, &entries)?;
    if assessment != Applied::Published {
        return Ok(assessment);
    }
    let info = entries.remove("machine").context("missing Machine")?;
    let previous: Machine = serde_json::from_str(&machine(&tx, owner)?)?;
    let updated: Machine = serde_json::from_str(&info)?;
    ensure!(
        serde_json::from_str::<Member>(&info)? == *peer
            && previous.runtime.management_identity == updated.runtime.management_identity
            && previous.join_approval == updated.join_approval
            && !updated.runtime.leaving,
        "a publication cannot change a binding"
    );
    tx.execute("UPDATE machines SET info=?2 WHERE id=?1", (owner, &info))?;
    tx.execute("DELETE FROM containers WHERE machine_id=?1", [owner])?;
    tx.execute("DELETE FROM volumes WHERE machine_id=?1", [owner])?;
    let mut guards = BTreeSet::new();
    let mut learned = false;
    for (key, value) in &entries {
        let (kind, id) = key.split_once('/').context("unknown row")?;
        match kind {
            "c" => {
                if let Some(name) = check_copy(peer, id, value)? {
                    guards.insert(name);
                }
                tx.execute(
                    "INSERT INTO containers(id,container,machine_id) VALUES(?1,?2,?3)",
                    (id, value, owner),
                )?;
            }
            "v" => {
                check_volume(peer, id, value)?;
                tx.execute("INSERT INTO volumes VALUES(?1,?2,?3)", (owner, id, value))?;
            }
            "f" => {
                let (kind, name) = id.split_once('/').context("unnamed declaration")?;
                learned |= retain(&tx, kind, name, &serde_json::from_str(value)?)?;
            }
            _ => bail!("unknown topic entry"),
        }
    }
    for guard in guards {
        require_guard(&tx, &guard)?;
    }
    if learned {
        bump(&tx)?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO versions VALUES(?1,?2,?3)",
        params![owner, summary.revision, summary.hash],
    )?;
    tx.commit()?;
    Ok(Applied::Published)
}

/// Limit the daemon connection to its owner. The projection connection can
/// update other owners only after an entire authenticated batch validates.
pub fn only_local_writes(db: &Connection) -> Result<()> {
    for (table, column) in [
        ("machines", "id"),
        ("containers", "machine_id"),
        ("volumes", "machine_id"),
    ] {
        for (verb, row) in [
            ("INSERT", "new"),
            ("UPDATE", "new"),
            ("UPDATE", "old"),
            ("DELETE", "old"),
        ] {
            db.execute_batch(&format!(
                "CREATE TEMP TRIGGER guard_{table}_{verb}_{row} BEFORE {verb} ON main.{table}
                 WHEN {row}.{column} IS NOT (SELECT id FROM local)
                 BEGIN SELECT RAISE(ABORT,'another Machine owns this row'); END;"
            ))?;
        }
    }
    db.execute_batch(
        "CREATE TEMP TRIGGER pinned_identity BEFORE UPDATE ON main.machines
         WHEN json_extract(new.info,'$.id') IS NOT old.id
           OR json_extract(new.info,'$.public_key') IS NOT json_extract(old.info,'$.public_key')
           OR json_extract(new.info,'$.subnet') IS NOT json_extract(old.info,'$.subnet')
           OR json_extract(new.info,'$.runtime.management_identity') IS NOT json_extract(old.info,'$.runtime.management_identity')
           OR json_extract(new.info,'$.join_approval') IS NOT json_extract(old.info,'$.join_approval')
           OR json_extract(new.info,'$.runtime.leaving')
         BEGIN SELECT RAISE(ABORT,'a publication cannot change a binding'); END;")?;
    Ok(())
}

/// Reserve the exact batch before exposing any of it to peers. An edit
/// during a crash must not get a sequence number the peer has already seen.
pub fn publication(db: &Connection, member: &Member) -> Result<(i64, Entries)> {
    let (version, entries) = snapshot(db, member)?;
    let last: Option<String> = db.query_row("SELECT advertised FROM local", [], |r| r.get(0))?;
    if let Some(record) = &last {
        if record == &entries[INDEX] {
            return Ok((version, entries));
        }
        let previous: Summary = serde_json::from_str(record)?;
        ensure!(
            previous.binding == binding(db)? && previous.revision < version,
            "different publication at an old revision"
        );
    }
    ensure!(
        db.execute(
            "UPDATE local SET pending=?1 WHERE pending IS NULL AND advertised IS ?2",
            (serde_json::to_string(&entries)?, last),
        )? == 1,
        "interrupted publication requires replay"
    );
    Ok((version, entries))
}

fn complete(db: &Connection, entries: &Entries) -> Result<()> {
    ensure!(
        db.execute(
            "UPDATE local SET advertised=?1,pending=NULL WHERE pending=?2",
            (&entries[INDEX], serde_json::to_string(entries)?)
        )? == 1,
        "concurrent replica writer"
    );
    Ok(())
}

fn consistent<T: Eq>(last: Option<T>, reserved: Option<T>, actual: Option<T>) -> bool {
    actual == last || (reserved.is_some() && actual == reserved)
}

fn checkpoint(
    db: &Connection,
    member: &Member,
    node: &waypost::Node,
) -> Result<(Option<String>, Option<Entries>)> {
    ensure!(
        member.id == node.name() && identity(db)? == member.id,
        "misbound replica"
    );
    let (advertised, pending): (Option<String>, Option<String>) =
        db.query_row("SELECT advertised,pending FROM local", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    let actual = node.get(node.name(), TOPIC, INDEX)?.map(|c| c.value);
    let intent: Option<Entries> = pending.as_deref().map(serde_json::from_str).transpose()?;
    ensure!(
        consistent(
            advertised.as_ref(),
            intent.as_ref().and_then(|rows| rows.get(INDEX)),
            actual.as_ref(),
        ),
        "restored store requires supervised recovery"
    );
    Ok((actual, intent))
}

/// Called before opening a peer connection. Replacing with the same bytes
/// is a no-op if the crash came just after Waypost accepted the batch.
pub fn resume(db: &Connection, member: &Member, node: &waypost::Node) -> Result<()> {
    if let (_, Some(entries)) = checkpoint(db, member, node)? {
        node.replace(TOPIC, &entries)?;
        complete(db, &entries)?;
    }
    Ok(())
}

pub fn publish(db: &Connection, member: &Member, node: &waypost::Node) -> Result<i64> {
    let (actual, pending) = checkpoint(db, member, node)?;
    ensure!(pending.is_none(), "interrupted publication requires replay");
    let (version, entries) = publication(db, member)?;
    if actual.as_ref() != entries.get(INDEX) {
        node.replace(TOPIC, &entries)?;
        complete(db, &entries)?;
    }
    Ok(version)
}
#[cfg(test)]
#[path = "catalog_model.rs"]
mod model;

#[cfg(test)]
#[path = "publication_model.rs"]
mod publication_model;
