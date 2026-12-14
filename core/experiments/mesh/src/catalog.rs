//! A Machine publishes its own observed rows. Accepted declarations survive
//! their author. Only the local daemon can issue a new declaration.
use crate::{
    cutover::{self, Plan},
    source::{Member, hash},
};
use anyhow::{Context, Result, bail, ensure};
use ployz_core::{
    CADDY_ADMIN_ENV, ContainerKind, ContainerObservation, DockerVolume, DockerVolumeName, Machine,
    MachineSubnet, QualifiedService, SIGNED_SERVICE_KEY_PREFIX, SealingPublicKey,
    authority::{RecordDigest, bucket},
    signed_service_key,
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
    types::{FromSql, FromSqlError, FromSqlResult, Value, ValueRef},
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

impl FromSql for Cell {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value {
            ValueRef::Integer(i) => Ok(Self::Integer(i)),
            ValueRef::Text(_) => String::column_result(value).map(Self::Text),
            ValueRef::Null | ValueRef::Real(_) | ValueRef::Blob(_) => {
                Err(FromSqlError::InvalidType)
            }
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

pub(crate) fn stage(db: &Connection, plan: &Plan, owner: &str) -> Result<()> {
    initialize(db, owner, &plan.digest()?)?;
    db.execute_batch(
        "INSERT INTO cluster SELECT key,value FROM old.cluster;
         INSERT INTO certificates SELECT hostname,body FROM old.certificates;
         INSERT INTO machines(id,info) SELECT id,info FROM old.machines;
         INSERT INTO containers(id,container,machine_id) SELECT id,container,machine_id FROM old.containers;
         INSERT INTO volumes SELECT machine_id,name,volume FROM old.volumes;
         INSERT INTO removed SELECT id FROM old.machines__crsql_pks WHERE id NOT IN (SELECT id FROM machines);
         INSERT OR IGNORE INTO removed SELECT value FROM old.cluster
            WHERE key LIKE 'forgotten:%' AND typeof(value)='text';
         INSERT OR IGNORE INTO removed SELECT substr(key,14) FROM old.cluster
            WHERE key LIKE 'forgotten-id:%';"
    )?;
    for (id, peer) in &plan.peers {
        db.execute(
            "INSERT INTO members(id,mesh,allocation) SELECT id,?2,info FROM machines WHERE id=?1",
            (id, peer.mesh.to_string()),
        )?;
    }
    validate_import(db, plan)
}

fn initialize(db: &Connection, owner: &str, installation: &str) -> Result<()> {
    db.execute_batch(SCHEMA)?;
    membership_schema(db)?;
    db.execute_batch(
        "CREATE TRIGGER require_retirement BEFORE DELETE ON machines
         WHEN NOT EXISTS (SELECT 1 FROM removed WHERE id=old.id)
         BEGIN SELECT RAISE(ABORT,'a Machine must be retired'); END;",
    )?;
    db.execute(
        "INSERT INTO local VALUES(?1,?2,NULL)",
        (owner, installation),
    )?;
    db.execute("INSERT INTO versions VALUES(?1,1,NULL)", [owner])?;
    Ok(())
}

pub fn membership_schema(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE members(id TEXT PRIMARY KEY, mesh TEXT NOT NULL UNIQUE, allocation TEXT NOT NULL);
         CREATE TABLE removed(id TEXT PRIMARY KEY);
         CREATE TABLE local(id TEXT PRIMARY KEY, binding TEXT NOT NULL, advertised TEXT);
         CREATE TABLE versions(owner TEXT PRIMARY KEY, revision INTEGER NOT NULL, digest TEXT);
         CREATE TABLE facts(kind TEXT, name TEXT, writer TEXT NOT NULL, revision INTEGER NOT NULL, value,
                            PRIMARY KEY(kind,name));
         CREATE TRIGGER retire AFTER INSERT ON removed BEGIN
             DELETE FROM containers WHERE machine_id=new.id;
             DELETE FROM volumes WHERE machine_id=new.id;
             DELETE FROM machines WHERE id=new.id;
             DELETE FROM cluster WHERE key='proxy:'||new.id;
             DELETE FROM facts WHERE kind='cluster' AND name='proxy:'||new.id;
         END;"
    )
}

fn removed(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM removed WHERE id=?1)",
        [id],
        |row| row.get(0),
    )?)
}

fn insert_member(db: &Connection, machine: &Machine, mesh: iroh::EndpointId) -> Result<()> {
    let id = machine.id.as_str();
    let info = serde_json::to_string(machine)?;
    db.execute(
        "INSERT INTO members VALUES(?1,?2,?3)",
        (id, mesh.to_string(), &info),
    )?;
    db.execute("INSERT INTO machines(id,info) VALUES(?1,?2)", (id, &info))?;
    Ok(())
}

/// Install an approved binding once. Repeating the original confirmation
/// leaves the Machine's own observations untouched.
pub fn admit(tx: &Transaction<'_>, machine: &Machine, mesh: iroh::EndpointId) -> Result<bool> {
    let id = machine.id.as_str();
    if removed(tx, id)? {
        return Ok(false);
    }
    let mut rows = tx.prepare(
        "SELECT machines.id, machines.info, members.mesh FROM machines LEFT JOIN members USING(id)",
    )?;
    for row in rows.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })? {
        let (other, info, bound) = row?;
        let held: Member = serde_json::from_str(&info)?;
        if other == id {
            ensure!(
                held.public_key == machine.public_key.0
                    && held.subnet == machine.subnet.to_string()
                    && bound.is_none_or(|key| key == mesh.to_string()),
                "cannot replace an admitted Machine"
            );
            return Ok(false);
        }
        ensure!(
            held.subnet != machine.subnet.to_string(),
            "Machine subnet already in use"
        );
        ensure!(
            held.public_key != machine.public_key.0,
            "Machine key already in use"
        );
    }
    insert_member(tx, machine, mesh)?;
    Ok(true)
}

/// Sent only inside the join capsule encrypted for the new Machine.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Invitation {
    binding: String,
    issuer: iroh::EndpointId,
    assigned: iroh::SecretKey,
}

impl Invitation {
    pub fn from_cluster(dir: &Path) -> Result<Self> {
        Ok(Self::new(
            fs::read_to_string(dir.join("provisioned"))?,
            cutover::key(dir)?.public(),
        ))
    }

    #[must_use]
    pub fn new(binding: String, issuer: iroh::EndpointId) -> Self {
        Self {
            binding,
            issuer,
            assigned: iroh::SecretKey::generate(),
        }
    }

    #[must_use]
    pub fn endpoint(&self) -> iroh::EndpointId {
        self.assigned.public()
    }

    pub fn install(
        &self,
        dir: &Path,
        owner: &Machine,
        bootstrap: &[Machine],
    ) -> Result<ployz_core::MachineId> {
        let approval = owner
            .join_approval
            .as_ref()
            .context("missing join approval")?
            .open()?;
        let [issuer] = approval.admitting_machines.as_slice() else {
            bail!("expected a single admitting Machine");
        };
        let admitting = bootstrap
            .iter()
            .find(|peer| peer.id == *issuer)
            .context("the admitting Machine is absent from the approved bootstrap")?;
        let db = Connection::open_in_memory()?;
        initialize(&db, owner.id.as_str(), &self.binding)?;
        insert_member(&db, owner, self.endpoint())?;
        insert_member(&db, admitting, self.issuer)?;
        db.execute(
            "INSERT INTO cluster VALUES('network',?1),('sealing_public_key',?2)",
            (approval.network.to_string(), approval.cluster.to_string()),
        )?;
        install(dir, &db, &self.assigned)?;
        Ok(*issuer)
    }
}

pub fn found(
    dir: &Path,
    owner: &Machine,
    network: &str,
    sealing: ployz_core::Sealing,
) -> Result<()> {
    let secret = iroh::SecretKey::generate();
    let db = Connection::open_in_memory()?;
    initialize(&db, owner.id.as_str(), &hash(secret.public().as_bytes()))?;
    insert_member(&db, owner, secret.public())?;
    let (name, key) = match sealing {
        ployz_core::Sealing::Held { public_key } => ("sealing_public_key", public_key),
        ployz_core::Sealing::AwaitsRecovery { public_key } => {
            ("sealing_awaits_recovery", public_key)
        }
        ployz_core::Sealing::NeedsAccess => bail!("a founder must know the Cluster key"),
    };
    db.execute(
        "INSERT INTO cluster VALUES('network',?1),(?2,?3)",
        (network, name, key.to_string()),
    )?;
    install(dir, &db, &secret)
}

fn install(dir: &Path, db: &Connection, key: &iroh::SecretKey) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;

    let path = dir.join(DATABASE);
    let owner = identity(db)?;
    let parent = dir.parent().context("missing enrollment directory")?;
    ensure!(
        !dir.join("plan.json").try_exists()?,
        "conversion in progress"
    );
    if path.try_exists()? {
        let old = connect(&path)?;
        let untouched = old.query_row(
            "SELECT id=?1 AND advertised IS NULL FROM local",
            [&owner],
            |r| r.get::<_, bool>(0),
        )?;
        ensure!(
            untouched && revision(&old)? == 1,
            "cannot replace a live catalog"
        );
    }
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir.join("live"))?;
    cutover::write(&dir.join("identity"), &key.to_bytes())?;
    cutover::write(&dir.join("provisioned"), binding(db)?.as_bytes())?;
    cutover::write(&path, &db.serialize(rusqlite::MAIN_DB)?)?;
    let live = connect(&path)?;
    live.pragma_update(None, "journal_mode", "WAL")?;
    ensure!(check_binding(dir, &live)? == owner, "wrong local identity");
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// The decision and its import stay immutable. Never recreate the live
/// catalog after it has started accepting writes.
pub(crate) fn provision(dir: &Path, plan: &Plan) -> Result<()> {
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
    if !marker.try_exists()? {
        db.pragma_update(None, "journal_mode", "WAL")?;
        ensure!(
            db.execute(
                "UPDATE local SET binding=?1 WHERE id=?2 AND binding IN (?1,?3)",
                (&binding, owner, plan.digest()?)
            )? == 1,
            "catalog belongs to a different cutover"
        );
        cutover::write(&marker, binding.as_bytes())?;
    }
    ensure!(
        check_binding(dir, &db)? == *owner && self::binding(&db)? == binding,
        "different catalog binding"
    );
    Ok(())
}

fn binding(db: &Connection) -> Result<String> {
    Ok(db.query_row("SELECT binding FROM local", [], |r| r.get(0))?)
}

pub fn check_binding(dir: &Path, db: &Connection) -> Result<String> {
    let owner = identity(db)?;
    let held: String = db.query_row("SELECT mesh FROM members WHERE id=?1", [&owner], |r| {
        r.get(0)
    })?;
    ensure!(
        binding(db)? == fs::read_to_string(dir.join("provisioned"))?
            && held == cutover::key(dir)?.public().to_string(),
        "unprovisioned catalog"
    );
    Ok(owner)
}

pub(crate) fn members(db: &Connection) -> Result<BTreeMap<String, cutover::Peer>> {
    db.prepare_cached("SELECT id,mesh,allocation FROM members JOIN machines USING(id)")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .map(|row| {
            let (id, mesh, allocation) = row?;
            let member: Member = serde_json::from_str(&allocation)?;
            ensure!(id == member.id, "wrong Machine in membership");
            let ip =
                ployz_core::management_address(ployz_core::WireGuardPublicKey(member.public_key));
            Ok((
                id,
                cutover::Peer {
                    member,
                    mesh: mesh.parse()?,
                    addr: (ip.0, 7570).into(),
                },
            ))
        })
        .collect()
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
    declarations(db).context("unreadable declaration in the import")?;
    for id in db
        .prepare("SELECT id FROM removed")?
        .query_map([], |r| r.get::<_, String>(0))?
    {
        ployz_core::MachineId::parse(&id?).context("malformed retired Machine ID")?;
    }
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
        check_inventory(db, &peer.member)?;
    }
    Ok(())
}

fn check_inventory(db: &Connection, member: &Member) -> Result<()> {
    for (key, value) in inventory(db, member)? {
        check_frame(&member.id, key, value)?;
    }
    Ok(())
}

fn check_frame(owner: &str, key: String, value: String) -> Result<()> {
    waypost::Change {
        owner: owner.to_owned(),
        topic: TOPIC.to_owned(),
        key,
        value,
        version: u64::MAX,
        deleted: false,
    }
    .check_size()
    .with_context(|| format!("oversize publication on Machine {owner}"))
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

type Declarations = BTreeMap<(String, String), Value>;

fn declarations(db: &Connection) -> Result<Declarations> {
    Ok(db
        .prepare_cached(
            "SELECT 'cluster',key,value FROM cluster
             UNION ALL SELECT 'certificate',hostname,body FROM certificates",
        )?
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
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
    Ok(db
        .prepare_cached("SELECT revision FROM versions WHERE owner=(SELECT id FROM local)")?
        .query_row([], |r| r.get(0))?)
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
        for key @ (kind, name) in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
            let previous = before.get(key);
            let value = after.get(key);
            if previous == value {
                continue;
            }
            if kind == "cluster"
                && let Some(id) = name.strip_prefix("proxy:")
                && removed(&tx, id)?
            {
                ensure!(value.is_none(), "retired proxy");
                continue;
            }
            if kind == "cluster" && name == "sealing_public_key" {
                let (None, Some(Value::Text(key))) = (previous, value) else {
                    bail!("cannot replace the Cluster's published key")
                };
                SealingPublicKey::try_from(key.clone())?;
                continue;
            }
            let reg = Register {
                revision,
                writer: owner.clone(),
                value: value.map(|v| Cell::column_result(v.into())).transpose()?,
            };
            check_declaration(&tx, kind, name, &reg)?;
            if kind == "cluster"
                && receipt(name)
                && let (Some(Value::Integer(first)), Some(Cell::Integer(next))) =
                    (previous, reg.value.as_ref())
                && next > first
            {
                tx.execute("UPDATE cluster SET value=?1 WHERE key=?2", (first, name))?;
            } else {
                save(&tx, kind, name, &reg)?;
            }
        }
        if !removed(&tx, &owner)? {
            check_inventory(&tx, &serde_json::from_str(&machine(&tx, &owner)?)?)?;
        }
        bump(&tx)?;
    }
    tx.commit()?;
    Ok(result)
}

fn receipt(name: &str) -> bool {
    name.starts_with("session-signed/") || name.starts_with("session-version/")
}

const BUCKET: &str = "backup_bucket/";

#[must_use]
pub fn backup_key(generation: u64, digest: RecordDigest) -> String {
    format!("{BUCKET}{generation:020}/{digest}")
}

fn check_bucket(db: &Connection, name: &str, reg: &Register) -> Result<()> {
    let Some(Cell::Text(text)) = &reg.value else {
        bail!("an installed backup record cannot be withdrawn")
    };
    let cluster: String = db.query_row(
        "SELECT value FROM cluster WHERE key='sealing_public_key'",
        [],
        |r| r.get(0),
    )?;
    let installed = bucket::installed(
        &serde_json::from_str(text)?,
        SealingPublicKey::try_from(cluster)?,
    )?;
    ensure!(
        name == backup_key(installed.record.generation, installed.digest),
        "backup destination differs from its approval"
    );
    Ok(())
}

fn check_declaration(db: &Connection, kind: &str, name: &str, reg: &Register) -> Result<()> {
    ensure!(
        reg.revision > 0
            && !name.is_empty()
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM members WHERE id=?1 UNION ALL SELECT 1 FROM removed WHERE id=?1)",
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
            } else if name.starts_with(BUCKET) {
                check_bucket(db, name, reg)?;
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
    check_frame(
        &identity(db)?,
        format!("f/{kind}/{name}"),
        serde_json::to_string(reg)?,
    )?;
    db.execute(
        "INSERT OR REPLACE INTO facts VALUES(?1,?2,?3,?4,?5)",
        params![kind, name, reg.writer, reg.revision, reg.value],
    )?;
    Ok(())
}

fn retain(db: &Connection, kind: &str, name: &str, new: &Register) -> Result<bool> {
    if kind == "cluster"
        && let Some(id) = name.strip_prefix("proxy:")
        && removed(db, id)?
    {
        return Ok(false);
    }
    check_declaration(db, kind, name, new)?;
    let already_admitted_earlier = kind == "cluster"
        && receipt(name)
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM cluster WHERE key=?1 AND value<?2)",
            (name, &new.value),
            |r| r.get::<_, bool>(0),
        )?;
    if already_admitted_earlier {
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
                    value: r.get(2)?,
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
    let view = read_snapshot(&tx, member)?;
    tx.commit()?;
    Ok(view)
}

fn read_snapshot(tx: &Transaction<'_>, member: &Member) -> Result<(i64, Entries)> {
    let owner = identity(tx)?;
    ensure!(member.id == owner, "publishing as a different Machine");
    let mut entries = if removed(tx, &owner)? {
        Entries::new()
    } else {
        inventory(tx, member)?
    };
    for id in tx
        .prepare("SELECT id FROM removed")?
        .query_map([], |r| r.get::<_, String>(0))?
    {
        entries.insert(format!("r/{}", id?), String::new());
    }
    for row in tx
        .prepare("SELECT kind,name,writer,revision,value FROM facts")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                Register {
                    writer: r.get(2)?,
                    revision: r.get(3)?,
                    value: r.get(4)?,
                },
            ))
        })?
    {
        let (kind, name, reg) = row?;
        entries.insert(format!("f/{kind}/{name}"), serde_json::to_string(&reg)?);
    }
    let revision = revision(tx)?;
    let binding = binding(tx)?;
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
    let mut applied = Applied::Published;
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
            applied = Applied::Same;
        }
    }
    if hash(&serde_json::to_vec(entries)?) != summary.hash {
        return Ok(Applied::Pending);
    }
    Ok(applied)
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
    ensure!(
        !removed(&tx, owner)? && !removed(&tx, &identity(&tx)?)?,
        "retired Machine"
    );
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
    let mut learned = false;
    for key in entries.keys() {
        if let Some(id) = key.strip_prefix("r/") {
            ployz_core::MachineId::parse(id)?;
            learned |= tx.execute("INSERT OR IGNORE INTO removed VALUES(?1)", [id])? != 0;
        }
    }
    for (key, value) in &entries {
        if let Some(id) = key.strip_prefix("f/") {
            let (kind, name) = id.split_once('/').context("unnamed declaration")?;
            learned |= retain(&tx, kind, name, &serde_json::from_str(value)?)?;
        }
    }
    if !removed(&tx, owner)? && !removed(&tx, &identity(&tx)?)? {
        apply_inventory(&tx, peer, &entries)?;
        tx.execute(
            "INSERT OR REPLACE INTO versions VALUES(?1,?2,?3)",
            params![owner, summary.revision, summary.hash],
        )?;
    }
    if learned {
        bump(&tx)?;
    }
    tx.commit()?;
    Ok(Applied::Published)
}

fn apply_inventory(tx: &Transaction<'_>, peer: &Member, entries: &Entries) -> Result<()> {
    let owner = &peer.id;
    let info = entries.get("machine").context("missing Machine")?;
    let previous: Machine = serde_json::from_str(&machine(tx, owner)?)?;
    let updated: Machine = serde_json::from_str(info)?;
    ensure!(
        serde_json::from_str::<Member>(info)? == *peer
            && previous.runtime.management_identity == updated.runtime.management_identity
            && previous.join_approval == updated.join_approval,
        "a publication cannot change a binding"
    );
    tx.execute("UPDATE machines SET info=?2 WHERE id=?1", (owner, info))?;
    tx.execute("DELETE FROM containers WHERE machine_id=?1", [owner])?;
    tx.execute("DELETE FROM volumes WHERE machine_id=?1", [owner])?;
    let mut guards = BTreeSet::new();
    for (key, value) in entries {
        if key == "machine" {
            continue;
        }
        let (kind, id) = key.split_once('/').context("unknown row")?;
        match kind {
            "r" | "f" => {}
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
            _ => bail!("unknown topic entry"),
        }
    }
    for guard in guards {
        require_guard(tx, &guard)?;
    }
    Ok(())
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
            if table == "machines" && verb == "INSERT" {
                db.execute_batch(
                    "CREATE TEMP TRIGGER admitted_identity BEFORE INSERT ON main.machines
                     WHEN new.id IS NOT (SELECT id FROM local)
                       AND NOT EXISTS (SELECT 1 FROM members WHERE id=new.id AND allocation=new.info
                         AND NOT EXISTS (SELECT 1 FROM removed WHERE id=new.id))
                     BEGIN SELECT RAISE(ABORT,'another Machine owns this row'); END;",
                )?;
                continue;
            }
            db.execute_batch(&format!(
                "CREATE TEMP TRIGGER guard_{table}_{verb}_{row} BEFORE {verb} ON main.{table}
                 WHEN {row}.{column} IS NOT (SELECT id FROM local)
                   AND NOT ('{verb}' = 'DELETE' AND EXISTS (SELECT 1 FROM removed WHERE id={row}.{column}))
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
         BEGIN SELECT RAISE(ABORT,'a publication cannot change a binding'); END;")?;
    Ok(())
}

/// Keep the advertised head and the owner sequence in one commit.
pub fn publish(member: &Member, node: &waypost::Node) -> Result<i64> {
    ensure!(member.id == node.name(), "misbound replica");
    node.publish(TOPIC, |tx, current| {
        let advertised: Option<String> =
            tx.query_row("SELECT advertised FROM local", [], |r| r.get(0))?;
        let actual = current.get(INDEX);
        ensure!(
            actual == advertised.as_ref(),
            "restored store requires supervised recovery"
        );
        let (version, entries) = read_snapshot(tx, member)?;
        let summary = entries.get(INDEX).context("publication has no summary")?;
        if actual != Some(summary) {
            if let Some(record) = actual {
                let previous: Summary = serde_json::from_str(record)?;
                ensure!(
                    previous.binding == binding(tx)? && previous.revision < version,
                    "different publication at an old revision"
                );
            }
            tx.execute("UPDATE local SET advertised=?1", [summary])?;
        }
        Ok((version, entries))
    })
}

#[cfg(test)]
#[path = "catalog_model.rs"]
mod model;

#[cfg(test)]
#[path = "publication_model.rs"]
mod publication_model;
