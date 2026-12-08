use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::Write as _,
    os::unix::fs::{self as unix_fs, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    sync::{Arc, Weak},
};

use chrono::{DateTime, SecondsFormat, Utc};
use hex::encode as hex_encode;
use ployz_core::{
    Admission, ConfigMount, ConfigSpec, ContainerId, ContainerKind, ContainerRun, CopyRotation,
    DeploymentLogId, DockerVolumeName, KeptVolume, Namespace, QualifiedService,
    ResolvedServiceSpec, SlotKey, VolumeGen,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::{Mutex, OwnedMutexGuard, watch};

mod batons;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS containers (
    id           TEXT NOT NULL PRIMARY KEY,
    service_spec TEXT NOT NULL CHECK (json_valid(service_spec))
);
CREATE TABLE IF NOT EXISTS volume_floors (
    name  TEXT NOT NULL PRIMARY KEY,
    floor INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS volume_cut_stops (
    name   TEXT NOT NULL PRIMARY KEY,
    floor  INTEGER NOT NULL,
    holder TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS volume_forgotten (
    name   TEXT NOT NULL PRIMARY KEY,
    origin TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS rotations (
    id       TEXT NOT NULL PRIMARY KEY,
    rotation TEXT NOT NULL CHECK (json_valid(rotation))
);
CREATE TABLE IF NOT EXISTS stops (
    id  TEXT NOT NULL PRIMARY KEY,
    run TEXT NOT NULL CHECK (json_valid(run))
);
CREATE TABLE IF NOT EXISTS creations (
    slot TEXT NOT NULL PRIMARY KEY,
    id   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS admitted (
    id          TEXT NOT NULL PRIMARY KEY,
    admitted_by TEXT NOT NULL CHECK (json_valid(admitted_by))
);
CREATE TABLE IF NOT EXISTS replacements (
    id       TEXT NOT NULL PRIMARY KEY,
    replaces TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS handoffs (
    id      TEXT NOT NULL PRIMARY KEY,
    run     TEXT NOT NULL CHECK (json_valid(run)),
    service TEXT NOT NULL CHECK (json_valid(service)),
    slot    TEXT NOT NULL CHECK (json_valid(slot))
);
CREATE TABLE IF NOT EXISTS refused_runs (
    run     TEXT NOT NULL CHECK (json_valid(run)),
    service TEXT NOT NULL CHECK (json_valid(service)),
    PRIMARY KEY (run, service)
);
CREATE TABLE IF NOT EXISTS batons (
    birth  TEXT NOT NULL PRIMARY KEY CHECK (json_valid(birth)),
    record TEXT NOT NULL CHECK (json_valid(record))
);
CREATE TABLE IF NOT EXISTS births (
    origin TEXT NOT NULL PRIMARY KEY,
    entry  TEXT NOT NULL CHECK (json_valid(entry))
);
CREATE TABLE IF NOT EXISTS kept_volumes (
    name      TEXT NOT NULL PRIMARY KEY,
    namespace TEXT NOT NULL,
    service   TEXT NOT NULL,
    container TEXT NOT NULL,
    path      TEXT NOT NULL,
    kept_at   INTEGER NOT NULL,
    created   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS restored_copies (
    id TEXT NOT NULL PRIMARY KEY
);
";
/// The tables keyed by a Container's Docker ID, which move and are dropped with it.
const ID_TABLES: [&str; 6] = [
    SPEC_TABLE,
    "rotations",
    "stops",
    "admitted",
    "replacements",
    "handoffs",
];
const SPEC_TABLE: &str = "containers";
static TEMPORARY_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

const KEPT_COLUMNS: &str = "name, namespace, service, container, path, kept_at, created";

/// A Kept Volume as this Machine recorded it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeptRecord {
    pub volume: KeptVolume,
    /// Docker's `CreatedAt` for the exact Volume kept. A Volume made later under its name
    /// carries another, and is not the one kept.
    pub created: DateTime<Utc>,
}

/// `time` as the `created` column holds it.
fn stored_created(time: &DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// One `kept_volumes` row as SQLite holds it.
struct KeptRow {
    name: String,
    namespace: String,
    service: String,
    container: String,
    path: String,
    kept_at: i64,
    created: String,
}

impl KeptRow {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            name: row.get(0)?,
            namespace: row.get(1)?,
            service: row.get(2)?,
            container: row.get(3)?,
            path: row.get(4)?,
            kept_at: row.get(5)?,
            created: row.get(6)?,
        })
    }

    /// The row as a record; `None` when a column this store wrote no longer parses.
    fn parse(self) -> Option<KeptRecord> {
        Some(KeptRecord {
            volume: KeptVolume {
                name: DockerVolumeName::parse(self.name).ok()?,
                namespace: Namespace::parse(self.namespace).ok()?,
                service: ployz_core::ServiceName::parse(self.service).ok()?,
                container: ContainerId::parse(self.container).ok()?,
                path: ployz_core::ContainerPath::parse(self.path).ok()?,
                kept_at: self.kept_at,
                size_bytes: None,
            },
            created: DateTime::parse_from_rfc3339(&self.created)
                .ok()?
                .with_timezone(&Utc),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handoff {
    pub old: ContainerId,
    pub run: DeploymentLogId,
    pub service: QualifiedService,
    pub slot: SlotKey,
}

impl Handoff {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String, String)> {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    }

    fn parse((old, run, service, slot): (String, String, String, String)) -> Option<Self> {
        Some(Self {
            old: ContainerId::parse(old).ok()?,
            run: serde_json::from_str(&run).ok()?,
            service: serde_json::from_str(&service).ok()?,
            slot: serde_json::from_str(&slot).ok()?,
        })
    }
}

fn handoffs(
    connection: &Connection,
    query: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Handoff>, Error> {
    let mut statement = connection.prepare(query)?;
    let rows = statement
        .query_map(params, Handoff::read)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows.into_iter().filter_map(Handoff::parse).collect())
}

/// The namespace, kind and creation key a keyed create reserved. A container-level
/// restore keeps a Container's labels and so its slot, but mints a new Docker ID.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CreationSlot(String);

impl CreationSlot {
    pub(crate) fn new(namespace: &Namespace, kind: ContainerKind, key: &str) -> Self {
        Self(serde_json::to_string(&(namespace, kind, key)).expect("creation slot serializes"))
    }
}

/// A creation slot's claim, held.
pub(super) type SlotClaim = OwnedMutexGuard<()>;

#[derive(Clone)]
pub struct MachineSpecStore {
    path: PathBuf,
    floors: Arc<Mutex<()>>,
    /// Held by an in-place update of a running Container (its limits or placement) from
    /// its read of the stored spec through Docker's update and the spec's write, so two
    /// updates never act on the same stale read.
    updates: Arc<Mutex<()>>,
    /// Writes queue here, one at a time, rather than in SQLite's busy wait, which gives
    /// up after its timeout: on a slow disk, a few writes beside each other outlast it.
    writes: Arc<Mutex<()>>,
    rotations: watch::Sender<()>,
    /// The materialized config files a create mounts before its spec names them, each
    /// with how many creates pin it. Config GC holds this across its read and its deletes.
    pins: Arc<std::sync::Mutex<BTreeMap<String, usize>>>,
    /// Each creation slot's claim. A create holds it from before it reads the slot until
    /// its spec is written or it gives up, so a second create of the slot and a read of
    /// it wait for that create to end, and a listing that
    /// finds it held leaves the slot's Container and records alone. A slot's claim lives
    /// while someone holds or waits for it.
    slots: Arc<std::sync::Mutex<BTreeMap<CreationSlot, Weak<Mutex<()>>>>>,
    /// How many reads and writes under the floor lock have begun on a blocking thread.
    #[cfg(test)]
    floor_writes: watch::Sender<usize>,
    /// Never used: keeps SQLite from checkpointing the WAL each time a call's own
    /// connection closes as the last one.
    _open: Arc<std::sync::Mutex<Connection>>,
}

/// The floor lock, held. Each Volume's floor is the newest lane `gen` this Machine
/// accepted; it is read and raised only through this.
///
/// A read or write under it holds the lock too until its blocking thread ends, so a caller
/// that stops waiting frees the lock only once the database has the write: a key change
/// that takes the lock next never returns before a raise it admitted lands.
pub struct FloorTurn<'a> {
    store: &'a MachineSpecStore,
    held: Arc<OwnedMutexGuard<()>>,
}

impl MachineSpecStore {
    /// The store's file name in the daemon's data directory.
    pub const FILE: &str = "machine.db";

    pub async fn open(path: impl Into<PathBuf>) -> Result<Self, Error> {
        let path = path.into();
        let init_path = path.clone();
        let open = blocking(move || initialize(&init_path)).await?;
        Ok(Self {
            path,
            floors: Arc::new(Mutex::new(())),
            updates: Arc::default(),
            writes: Arc::new(Mutex::new(())),
            rotations: watch::Sender::new(()),
            pins: Arc::default(),
            slots: Arc::default(),
            #[cfg(test)]
            floor_writes: watch::Sender::new(0),
            _open: Arc::new(std::sync::Mutex::new(open)),
        })
    }

    /// Runs `work` on a blocking thread over a connection of its own.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let path = self.path.clone();
        blocking(move || work(&mut connect(&path)?)).await
    }

    /// [`Self::run`] for work that writes, after the writes queued before it. The turn
    /// is held until the blocking thread ends, so a caller that stops waiting frees it
    /// only once the database has the write.
    async fn write<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let turn = Arc::clone(&self.writes).lock_owned().await;
        self.run(move |connection| {
            let _turn = turn;
            work(connection)
        })
        .await
    }

    /// The JSON column `query` selects for `container_id`, decoded; `None` when the
    /// Container has no row.
    async fn decoded<T: DeserializeOwned>(
        &self,
        query: &'static str,
        container_id: &ContainerId,
    ) -> Result<Option<T>, Error> {
        let container_id = container_id.to_string();
        let encoded = self
            .run(move |connection| {
                connection
                    .query_row(query, [container_id], |row| row.get::<_, String>(0))
                    .optional()
                    .map_err(Error::from)
            })
            .await?;
        encoded
            .map(|encoded| serde_json::from_str(&encoded).map_err(Error::from))
            .transpose()
    }

    /// Who admitted the Container, `None` when this Machine kept no admission for it.
    pub(crate) async fn admitted_by(
        &self,
        container_id: &ContainerId,
    ) -> Result<Option<crate::machine::AdmittedBy>, Error> {
        let kept: Option<serde_json::Value> = self
            .decoded(
                "SELECT admitted_by FROM admitted WHERE id = ?1",
                container_id,
            )
            .await?;
        // A build from before floors, never released, kept no Service or time with an
        // admission, which reads as none kept.
        Ok(kept.and_then(|kept| serde_json::from_value(kept).ok()))
    }

    /// The Container this Machine recorded as made to take `container_id`'s place, if any.
    pub async fn replaced_by(
        &self,
        container_id: &ContainerId,
    ) -> Result<Option<ContainerId>, Error> {
        let container_id = container_id.to_string();
        let replacement = self
            .run(move |connection| {
                connection
                    .query_row(
                        "SELECT id FROM replacements WHERE replaces = ?1",
                        [container_id],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(Error::from)
            })
            .await?;
        // A row this store wrote holds a Docker ID; one that doesn't parse names nothing.
        Ok(replacement.and_then(|id| ContainerId::parse(id).ok()))
    }

    /// The Kept Volumes this Machine recorded, oldest first, unmeasured. A row that no
    /// longer reads as one is left out.
    pub async fn kept_volumes(&self) -> Result<Vec<KeptRecord>, Error> {
        self.run(|connection| {
            let mut statement = connection.prepare(&format!(
                "SELECT {KEPT_COLUMNS} FROM kept_volumes ORDER BY kept_at, name"
            ))?;
            let rows = statement.query_map([], KeptRow::read)?;
            let mut kept = Vec::new();
            for row in rows {
                kept.extend(row?.parse());
            }
            Ok(kept)
        })
        .await
    }

    /// Drop `record`, once Docker no longer has the Volume it names. Only that exact
    /// record goes, so a newer record of the same name stays, and no lock is needed.
    pub async fn forget_kept(&self, record: &KeptRecord) -> Result<(), Error> {
        let (name, created) = (
            record.volume.name.to_string(),
            stored_created(&record.created),
        );
        self.write(move |connection| {
            connection.execute(
                "DELETE FROM kept_volumes WHERE name = ?1 AND created = ?2",
                params![name, created],
            )?;
            Ok(())
        })
        .await
    }

    /// This Machine's record of a copy's rotation, `None` when it never left Pending.
    pub async fn rotation(
        &self,
        container_id: &ContainerId,
    ) -> Result<Option<CopyRotation>, Error> {
        self.decoded("SELECT rotation FROM rotations WHERE id = ?1", container_id)
            .await
    }

    /// A Container's spec, its rotation and how it was admitted, read over one
    /// connection. `None` when it has no spec. A Container with no admission this build
    /// can read reads [`Admission::Free`]: one this Machine can't show was signed is
    /// never treated as signed.
    pub async fn spec_and_rotation(
        &self,
        container_id: &ContainerId,
    ) -> Result<Option<(ResolvedServiceSpec, Option<CopyRotation>, Admission)>, Error> {
        let container_id = container_id.to_string();
        let (spec, rotation, admitted) = self
            .run(move |connection| {
                let read = |query: &str| {
                    connection
                        .query_row(query, [&container_id], |row| row.get::<_, String>(0))
                        .optional()
                };
                let spec = read("SELECT service_spec FROM containers WHERE id = ?1")?;
                let (rotation, admitted) = match spec {
                    Some(_) => (
                        read("SELECT rotation FROM rotations WHERE id = ?1")?,
                        read("SELECT admitted_by FROM admitted WHERE id = ?1")?,
                    ),
                    None => (None, None),
                };
                Ok((spec, rotation, admitted))
            })
            .await?;
        let Some(spec) = spec else {
            return Ok(None);
        };
        let admission = admitted
            .and_then(|admitted| serde_json::from_str::<crate::machine::AdmittedBy>(&admitted).ok())
            .map_or(Admission::Free, |admitted| admitted.name_admission());
        Ok(Some((
            serde_json::from_str(&spec)?,
            rotation
                .map(|rotation| serde_json::from_str(&rotation))
                .transpose()?,
            admission,
        )))
    }

    pub async fn rotations(
        &self,
        container_ids: Vec<ContainerId>,
    ) -> Result<BTreeMap<ContainerId, CopyRotation>, Error> {
        let encoded = self
            .run(move |connection| {
                let mut statement =
                    connection.prepare("SELECT rotation FROM rotations WHERE id = ?1")?;
                let mut encoded = Vec::new();
                for container_id in container_ids {
                    if let Some(rotation) = statement
                        .query_row([container_id.to_string()], |row| row.get::<_, String>(0))
                        .optional()?
                    {
                        encoded.push((container_id, rotation));
                    }
                }
                Ok(encoded)
            })
            .await?;
        encoded
            .into_iter()
            .map(|(container_id, encoded)| Ok((container_id, serde_json::from_str(&encoded)?)))
            .collect()
    }

    /// Whether a spec of Service `service_id` that no `creations` row names, names a
    /// Container `present` lacks. Call it after [`Self::adopt_restored`], which already
    /// moved a slot's own restore source.
    pub(super) async fn holds_absent(
        &self,
        present: Vec<ContainerId>,
        service_id: String,
    ) -> Result<bool, Error> {
        let absent = self
            .run(move |connection| {
                let present = present
                    .iter()
                    .map(ContainerId::as_str)
                    .collect::<HashSet<_>>();
                let mut statement = connection.prepare(
                    "SELECT id, service_spec FROM containers WHERE NOT EXISTS \
                 (SELECT 1 FROM creations WHERE creations.id = containers.id)",
                )?;
                let rows = statement
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows
                    .into_iter()
                    .filter(|(id, _)| !present.contains(id.as_str()))
                    .map(|(_, spec)| spec)
                    .collect::<Vec<_>>())
            })
            .await?;
        for encoded in absent {
            let spec: ResolvedServiceSpec = serde_json::from_str(&encoded)?;
            if spec.service_id.as_str() == service_id {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The slots in `listed` that [`Self::record_creations`] would change: one whose
    /// record doesn't name the Container a reconcile leaves it with, or whose Container
    /// looks restored. Read only, with no slot claimed, so a listing that would change
    /// nothing waits on no create and writes nothing.
    pub(super) async fn unrecorded_slots(
        &self,
        listed: Vec<(ContainerId, Option<CreationSlot>)>,
    ) -> Result<Vec<CreationSlot>, Error> {
        self.run(move |connection| {
            let transaction = connection.transaction()?;
            let present = listed
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<HashSet<_>>();
            let mut unrecorded = Vec::new();
            for (id, slot) in &listed {
                let Some(slot) = slot else {
                    continue;
                };
                if creation_change(&transaction, &present, id, &slot.0)?.is_some() {
                    unrecorded.push(slot.clone());
                }
            }
            Ok(unrecorded)
        })
        .await
    }

    /// Those of `container_ids` with a spec and no recorded rotation.
    pub(super) async fn unrotated(
        &self,
        container_ids: Vec<ContainerId>,
    ) -> Result<Vec<ContainerId>, Error> {
        self.run(move |connection| {
            let mut statement = connection.prepare(
                "SELECT EXISTS (SELECT 1 FROM containers WHERE id = ?1) AND NOT EXISTS (SELECT 1 FROM rotations WHERE id = ?1)",
            )?;
            let mut unrotated = Vec::new();
            for container_id in container_ids {
                if statement.query_row([container_id.to_string()], |row| row.get::<_, bool>(0))? {
                    unrotated.push(container_id);
                }
            }
            Ok(unrotated)
        })
        .await
    }

    /// Those of `container_ids` whose spec stores no Healthcheck.
    pub(super) async fn without_healthcheck(
        &self,
        container_ids: Vec<ContainerId>,
    ) -> Result<Vec<ContainerId>, Error> {
        self.run(move |connection| {
            let mut statement = connection.prepare(
                "SELECT EXISTS (SELECT 1 FROM containers WHERE id = ?1 AND json_extract(service_spec, '$.container.healthcheck') IS NULL)",
            )?;
            let mut without = Vec::new();
            for container_id in container_ids {
                if statement.query_row([container_id.to_string()], |row| row.get::<_, bool>(0))? {
                    without.push(container_id);
                }
            }
            Ok(without)
        })
        .await
    }

    /// The run this Machine last stopped for a `Stopped` want, if any.
    pub async fn stopped_run(
        &self,
        container_id: &ContainerId,
    ) -> Result<Option<ContainerRun>, Error> {
        self.decoded("SELECT run FROM stops WHERE id = ?1", container_id)
            .await
    }

    #[must_use]
    pub fn subscribe_rotations(&self) -> watch::Receiver<()> {
        self.rotations.subscribe()
    }

    /// Take the floor lock. It comes after the switch lock and the admission turn, and
    /// nothing waits on either of those while holding it. A holder may wait on Docker
    /// or the volume plugin: a fenced stop holds it through the Docker stop, a cut
    /// through `zfs`, and a key change while it writes the keys.
    pub async fn floor_turn(&self) -> FloorTurn<'_> {
        FloorTurn {
            store: self,
            held: Arc::new(Arc::clone(&self.floors).lock_owned().await),
        }
    }

    /// Forget every floor, for a Machine leaving its cluster.
    pub async fn clear_floors(&self) -> Result<(), Error> {
        self.floor_turn()
            .await
            .run(move |connection| {
                connection.execute("DELETE FROM volume_floors", [])?;
                Ok(())
            })
            .await
    }

    /// Record that this Machine forgot its copy of `name`, which carried `origin`.
    pub async fn forgot(&self, name: &DockerVolumeName, origin: String) -> Result<(), Error> {
        let name = name.to_string();
        self.write(move |connection| {
            connection.execute(
                "INSERT INTO volume_forgotten (name, origin) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET origin = excluded.origin",
                params![name, origin],
            )?;
            Ok(())
        })
        .await
    }

    /// The origin of the copy of `name` this Machine last forgot, if it forgot one.
    pub async fn forgotten(&self, name: &DockerVolumeName) -> Result<Option<String>, Error> {
        let name = name.to_string();
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT origin FROM volume_forgotten WHERE name = ?1",
                    [name],
                    |row| row.get(0),
                )
                .optional()
                .map_err(Error::from)
        })
        .await
    }

    /// Pin the config files `spec` mounts until the returned pin drops, so no config GC
    /// deletes one a create materialized before its spec, which names them, is written.
    pub(super) fn pin_configs(&self, spec: &ResolvedServiceSpec) -> Result<ConfigPin, Error> {
        let names = spec
            .config_graph()
            .mounts()
            .iter()
            .map(|mount| Ok(config_identity(spec.config_graph().config_for(mount), mount)?.0))
            .collect::<Result<Vec<_>, Error>>()?;
        let mut pins = self.pins.lock().expect("config pins are never poisoned");
        for name in &names {
            *pins.entry(name.clone()).or_default() += 1;
        }
        Ok(ConfigPin {
            pins: Arc::clone(&self.pins),
            names,
        })
    }

    /// `slot`'s claim, held by its create from before it reads the slot until its spec is
    /// written or it gives up.
    pub(super) async fn claim_slot(&self, slot: &CreationSlot) -> OwnedMutexGuard<()> {
        self.slot_lock(slot).lock_owned().await
    }

    /// `slot`'s claim if no one holds it: none while a create of the slot is under way.
    pub(super) fn try_claim_slot(&self, slot: &CreationSlot) -> Option<OwnedMutexGuard<()>> {
        self.slot_lock(slot).try_lock_owned().ok()
    }

    fn slot_lock(&self, slot: &CreationSlot) -> Arc<Mutex<()>> {
        let mut slots = self.slots.lock().expect("slot claims are never poisoned");
        slots.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = slots.get(slot).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        slots.insert(slot.clone(), Arc::downgrade(&lock));
        lock
    }

    /// Record `rotation` for a copy whose rotation still reads `read`, and republish
    /// observations at once, without a Docker event. The caller holds the copy's Service
    /// claim, which every other rotation write of the copy takes; only a listing's
    /// adoption of a copy from before rotation writes beside it, and then this refuses.
    pub(super) async fn set_rotation_from(
        &self,
        container_id: &ContainerId,
        read: Option<&CopyRotation>,
        rotation: &CopyRotation,
        handoff: Option<&Handoff>,
    ) -> Result<bool, Error> {
        let ends = ployz_decide::handoff::ends_handoff(rotation);
        let container_id = container_id.to_string();
        let read = read.map(serde_json::to_string).transpose()?;
        let rotation = serde_json::to_string(rotation)?;
        let handoff = handoff
            .map(|handoff| {
                Ok::<_, Error>((
                    serde_json::to_string(&handoff.run)?,
                    serde_json::to_string(&handoff.service)?,
                    serde_json::to_string(&handoff.slot)?,
                ))
            })
            .transpose()?;
        let written = self
            .write(move |connection| {
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let now: Option<String> = transaction
                    .query_row(
                        "SELECT rotation FROM rotations WHERE id = ?1",
                        [&container_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if now != read {
                    return Ok(false);
                }
                transaction.execute(
                    "INSERT INTO rotations (id, rotation) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET rotation = excluded.rotation",
                    params![container_id, rotation],
                )?;
                if ends {
                    transaction.execute("DELETE FROM handoffs WHERE id = ?1", [&container_id])?;
                }
                if let Some((run, service, slot)) = handoff {
                    transaction.execute(
                        "INSERT OR REPLACE INTO handoffs (id, run, service, slot) VALUES (?1, ?2, ?3, ?4)",
                        params![container_id, run, service, slot],
                    )?;
                }
                transaction.commit()?;
                Ok(true)
            })
            .await?;
        if written {
            self.rotations.send_replace(());
        }
        Ok(written)
    }

    pub async fn handoff(&self, container_id: &ContainerId) -> Result<Option<Handoff>, Error> {
        let container_id = container_id.to_string();
        self.run(move |connection| {
            Ok(handoffs(
                connection,
                "SELECT id, run, service, slot FROM handoffs WHERE id = ?1",
                [container_id],
            )?
            .pop())
        })
        .await
    }

    pub async fn run_refused(
        &self,
        run: &DeploymentLogId,
        service: &QualifiedService,
    ) -> Result<bool, Error> {
        let (run, service) = (serde_json::to_string(run)?, serde_json::to_string(service)?);
        self.run(move |connection| {
            Ok(connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM refused_runs WHERE run = ?1 AND service = ?2)",
                params![run, service],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .await
    }

    pub async fn refuses_any(&self, service: &QualifiedService) -> Result<bool, Error> {
        let service = serde_json::to_string(service)?;
        self.run(move |connection| {
            Ok(connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM refused_runs WHERE service = ?1)",
                [service],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .await
    }

    pub async fn refuse_run(
        &self,
        run: &DeploymentLogId,
        service: &QualifiedService,
    ) -> Result<Vec<Handoff>, Error> {
        let (run, service) = (serde_json::to_string(run)?, serde_json::to_string(service)?);
        self.write(move |connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute(
                "INSERT OR IGNORE INTO refused_runs (run, service) VALUES (?1, ?2)",
                params![run, service],
            )?;
            let open = handoffs(
                &transaction,
                "SELECT id, run, service, slot FROM handoffs WHERE run = ?1 AND service = ?2 ORDER BY id",
                params![run, service],
            )?;
            transaction.commit()?;
            Ok(open)
        })
        .await
    }

    pub async fn restoring(&self) -> Result<Vec<Handoff>, Error> {
        self.run(|connection| {
            handoffs(
                connection,
                "SELECT id, run, service, slot FROM handoffs WHERE EXISTS (SELECT 1 FROM refused_runs WHERE refused_runs.run = handoffs.run AND refused_runs.service = handoffs.service) ORDER BY id",
                [],
            )
        })
        .await
    }

    pub async fn release_handoff(&self, container_id: &ContainerId) -> Result<(), Error> {
        let container_id = container_id.to_string();
        self.write(move |connection| {
            connection.execute("DELETE FROM handoffs WHERE id = ?1", [container_id])?;
            Ok(())
        })
        .await
    }

    pub async fn end_handoff(
        &self,
        container_id: &ContainerId,
        run: &DeploymentLogId,
    ) -> Result<(), Error> {
        let (container_id, run) = (container_id.to_string(), serde_json::to_string(run)?);
        self.write(move |connection| {
            connection.execute(
                "DELETE FROM handoffs WHERE id = ?1 AND run = ?2",
                params![container_id, run],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get(
        &self,
        container_id: &ContainerId,
    ) -> Result<Option<ResolvedServiceSpec>, Error> {
        self.decoded(
            "SELECT service_spec FROM containers WHERE id = ?1",
            container_id,
        )
        .await
    }

    /// Record In for each listed Container that has a spec and no rotation yet.
    pub(super) async fn adopt_unrotated(
        &self,
        container_ids: Vec<ContainerId>,
    ) -> Result<(), Error> {
        let rotation = serde_json::to_string(&CopyRotation::In)?;
        self
            .write(move |connection| {
            let transaction = connection.transaction()?;
            for container_id in container_ids {
                transaction.execute(
                    "INSERT INTO rotations (id, rotation) SELECT id, ?2 FROM containers WHERE id = ?1 ON CONFLICT (id) DO NOTHING",
                    params![container_id.to_string(), rotation],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })
        .await
    }

    /// Adopt each listed Container's spec per [`ResolvedServiceSpec::adopt_unprobed`].
    /// Returns whether any spec changed.
    pub(super) async fn adopt_unprobed(
        &self,
        container_ids: Vec<ContainerId>,
    ) -> Result<bool, Error> {
        self.write(move |connection| {
            let transaction = connection.transaction()?;
            let mut adopted = false;
            for container_id in container_ids {
                let container_id = container_id.to_string();
                let Some(encoded) = transaction
                    .query_row(
                        "SELECT service_spec FROM containers WHERE id = ?1",
                        [&container_id],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                else {
                    continue;
                };
                // Listing skips a spec it cannot decode; it must not stop the others.
                let Ok(mut spec) = serde_json::from_str::<ResolvedServiceSpec>(&encoded) else {
                    continue;
                };
                if spec.adopt_unprobed() {
                    transaction.execute(
                        "UPDATE containers SET service_spec = ?2 WHERE id = ?1",
                        params![container_id, serde_json::to_string(&spec)?],
                    )?;
                    adopted = true;
                }
            }
            transaction.commit()?;
            Ok(adopted)
        })
        .await
    }

    /// Republish observations as [`MachineSpecStore::set_rotation_from`] does, for a spec write a
    /// Docker event may have raced.
    pub fn republish(&self) {
        self.rotations.send_replace(());
    }

    /// The in-place update turn, held until the guard drops.
    pub(super) async fn update_turn(&self) -> OwnedMutexGuard<()> {
        Arc::clone(&self.updates).lock_owned().await
    }

    /// Replace the stored spec of `container_id`, in place: a Container whose records a
    /// removal took keeps none. Returns whether it had a spec.
    pub(super) async fn replace_spec(
        &self,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<bool, Error> {
        let (id, spec) = (container_id.to_string(), serde_json::to_string(spec)?);
        let replaced = self
            .write(move |connection| {
                Ok(connection.execute(
                    "UPDATE containers SET service_spec = ?2 WHERE id = ?1",
                    params![id, spec],
                )? > 0)
            })
            .await?;
        self.rotations.send_replace(());
        Ok(replaced)
    }

    #[cfg(test)]
    pub(crate) async fn put(
        &self,
        container_id: &ContainerId,
        slot: Option<&CreationSlot>,
        spec: &ResolvedServiceSpec,
        admitted_by: Option<&crate::machine::AdmittedBy>,
    ) -> Result<(), Error> {
        let row = SpecRow::of(container_id, slot, spec, admitted_by)?;
        self.write(move |connection| {
            let transaction = connection.transaction()?;
            row.put(&transaction)?;
            transaction.commit()?;
            Ok(())
        })
        .await
    }

    /// Write the spec of a Container a create just made, recording in the same write that
    /// it takes `replaced`'s place when `replaced` is In or Held then: a copy that went Out
    /// or was removed meanwhile takes no record, and a copy another Container already took
    /// keeps its one replacement. The record goes when the replaced copy does.
    pub(super) async fn put_created(
        &self,
        container_id: &ContainerId,
        slot: &CreationSlot,
        spec: &ResolvedServiceSpec,
        admitted_by: &crate::machine::AdmittedBy,
        replaced: Option<&ContainerId>,
    ) -> Result<(), Error> {
        let row = SpecRow::of(container_id, Some(slot), spec, Some(admitted_by))?;
        let replaced = replaced.map(ContainerId::to_string);
        self
            .write(move |connection| {
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                row.put(&transaction)?;
                if let Some(replaced) = replaced {
                    let rotation: Option<String> = transaction
                        .query_row(
                            "SELECT rotation FROM rotations WHERE id = ?1",
                            [&replaced],
                            |row| row.get(0),
                        )
                        .optional()?;
                    let rotation = rotation
                        .map(|rotation| serde_json::from_str::<CopyRotation>(&rotation))
                        .transpose()?;
                    if rotation.as_ref().is_some_and(slotted) {
                        transaction.execute(
                            "INSERT INTO replacements (id, replaces) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                            params![row.id, replaced],
                        )?;
                    }
                }
                transaction.commit()?;
                Ok(())
            })
            .await
    }

    /// Point each listed slot with no holder at the listed Container holding its spec.
    /// Returns whether a listed Container looks restored, which [`Self::adopt_restored`]
    /// then adopts. `listed` names only slots whose claim the caller holds, read after
    /// it took them.
    pub(crate) async fn record_creations(
        &self,
        listed: Vec<(ContainerId, Option<CreationSlot>)>,
    ) -> Result<bool, Error> {
        self.write(move |connection| {
            let mut restored = false;
            reconcile_creations(connection, &listed, |_, _| {
                restored = true;
                Ok(())
            })?;
            Ok(restored)
        })
        .await
    }

    /// Move the records of each listed Container's restored-over ID onto it, so it is
    /// observed as it was before the restore. `listed` names only slots whose claim the
    /// caller holds, read after it took them. Returns each `(old, new)` pair moved.
    pub(crate) async fn adopt_restored(
        &self,
        listed: Vec<(ContainerId, Option<CreationSlot>)>,
    ) -> Result<Vec<(String, ContainerId)>, Error> {
        self.write(move |connection| {
            let mut moved = Vec::new();
            reconcile_creations(connection, &listed, |transaction, restored| {
                for table in ID_TABLES {
                    transaction.execute(
                        &format!("UPDATE {table} SET id = ?2 WHERE id = ?1"),
                        params![restored.old, restored.new.as_str()],
                    )?;
                }
                // A replacement record names the copy it replaced by ID too.
                transaction.execute(
                    "UPDATE replacements SET replaces = ?2 WHERE replaces = ?1",
                    params![restored.old, restored.new.as_str()],
                )?;
                transaction.execute(
                    "UPDATE creations SET id = ?2 WHERE slot = ?1",
                    params![restored.slot, restored.new.as_str()],
                )?;
                if let Ok(old) = ContainerId::parse(&restored.old) {
                    restore_in_batons(transaction, &old, &restored.new)?;
                }
                transaction.execute(
                    "INSERT INTO restored_copies (id) VALUES (?1) ON CONFLICT DO NOTHING",
                    [restored.new.as_str()],
                )?;
                moved.push((restored.old.clone(), restored.new));
                Ok(())
            })?;
            Ok(moved)
        })
        .await
    }

    pub(crate) async fn restored_unjudged(&self, id: &ContainerId) -> Result<bool, Error> {
        let id = id.to_string();
        self.run(move |connection| {
            Ok(connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM restored_copies WHERE id = ?1)",
                [id],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .await
    }

    pub(crate) async fn judged_restored(&self, id: &ContainerId) -> Result<(), Error> {
        let id = id.to_string();
        self.write(move |connection| {
            connection.execute("DELETE FROM restored_copies WHERE id = ?1", [id])?;
            Ok(())
        })
        .await
    }

    /// The Kept Volume `name`, as this Machine recorded it.
    pub(super) async fn kept_volume(
        &self,
        name: &DockerVolumeName,
    ) -> Result<Option<KeptRecord>, Error> {
        let name = name.to_string();
        self.run(move |connection| {
            Ok(connection
                .query_row(
                    &format!("SELECT {KEPT_COLUMNS} FROM kept_volumes WHERE name = ?1"),
                    [name],
                    KeptRow::read,
                )
                .optional()?
                .and_then(KeptRow::parse))
        })
        .await
    }

    /// The Containers whose stored spec mounts `name` by name, whether or not Docker still
    /// has them.
    pub(super) async fn specs_naming(
        &self,
        name: &DockerVolumeName,
    ) -> Result<Vec<ContainerId>, Error> {
        let name = name.clone();
        self.run(move |connection| {
            Ok(named_volumes(connection)?
                .into_iter()
                .filter(|(_, names)| names.contains(&name))
                .filter_map(|(id, _)| ContainerId::parse(id).ok())
                .collect())
        })
        .await
    }

    pub async fn materialize_config(
        &self,
        config: &ConfigSpec,
        mount: &ConfigMount,
    ) -> Result<PathBuf, Error> {
        let database = self.path.clone();
        let config = config.clone();
        let mount = mount.clone();
        blocking(move || materialize_config(&database, &config, &mount)).await
    }

    pub async fn garbage_collect_configs(&self) -> Result<(), Error> {
        let (path, pins) = (self.path.clone(), Arc::clone(&self.pins));
        self.write(move |connection| collect_configs(&path, connection, &pins))
            .await
    }
}

impl MachineSpecStore {
    /// Record that this Machine stopped `run` for a `Stopped` want, and republish
    /// observations as [`Self::set_rotation_from`] does. Records nothing once the
    /// Container's spec is gone: a removal that won the race already took its row,
    /// and the stop must not bring one back.
    pub async fn set_stopped(
        &self,
        container_id: &ContainerId,
        run: &ContainerRun,
    ) -> Result<(), Error> {
        let container_id = container_id.to_string();
        let run = serde_json::to_string(run)?;
        self
            .write(move |connection| {
            connection.execute(
                "INSERT INTO stops (id, run) SELECT ?1, ?2 WHERE EXISTS (SELECT 1 FROM containers WHERE id = ?1) ON CONFLICT (id) DO UPDATE SET run = excluded.run",
                params![container_id, run],
            )?;
            Ok(())
        })
        .await?;
        self.rotations.send_replace(());
        Ok(())
    }

    /// Remove `container_id`'s records. The caller holds its Service's claim.
    pub async fn remove(&self, container_id: &ContainerId) -> Result<bool, Error> {
        self.remove_keeping(container_id, Vec::new()).await
    }

    /// [`Self::remove`], recording in the same write that Docker kept `kept`, the
    /// Container's anonymous Volumes. A name already recorded takes the newer record.
    ///
    /// A Volume any stored spec mounts by name, this Container's included, holds that
    /// Service's data whatever label Docker gave it, so it is not recorded, and a record
    /// of it from an earlier removal goes.
    pub async fn remove_keeping(
        &self,
        container_id: &ContainerId,
        kept: Vec<KeptRecord>,
    ) -> Result<bool, Error> {
        let (path, pins) = (self.path.clone(), Arc::clone(&self.pins));
        let container_id = container_id.to_string();
        self
            .write(move |connection| {
                let transaction = connection.transaction()?;
                match named_volumes(&transaction) {
                    Ok(named) => {
                        let named: HashSet<DockerVolumeName> =
                            named.into_iter().flat_map(|(_, names)| names).collect();
                        for name in &named {
                            transaction.execute(
                                "DELETE FROM kept_volumes WHERE name = ?1",
                                [name.as_str()],
                            )?;
                        }
                        for KeptRecord { volume, created } in
                            kept.iter().filter(|kept| !named.contains(&kept.volume.name))
                        {
                            transaction.execute(
                                &format!(
                                    "INSERT OR REPLACE INTO kept_volumes ({KEPT_COLUMNS}) \
                                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
                                ),
                                params![
                                    volume.name.as_str(),
                                    volume.namespace.as_str(),
                                    volume.service.as_str(),
                                    volume.container.as_str(),
                                    volume.path.as_str(),
                                    volume.kept_at,
                                    stored_created(created),
                                ],
                            )?;
                        }
                    }
                    // Unreadable specs might name any of them, so none is recorded.
                    Err(error) => tracing::warn!(
                        error = %ployz_core::error_chain::inline(&error),
                        "could not read which volumes this machine's specs mount by name; the removed container's volumes are kept but not recorded"
                    ),
                }
                let mut removed = false;
                for table in ID_TABLES.iter().rev() {
                    let rows = transaction.execute(
                        &format!("DELETE FROM {table} WHERE id = ?1"),
                        [&container_id],
                    )?;
                    removed |= *table == SPEC_TABLE && rows > 0;
                }
                transaction.execute("DELETE FROM creations WHERE id = ?1", [&container_id])?;
                // Nothing replaces a Container that is gone.
                transaction.execute(
                    "DELETE FROM replacements WHERE replaces = ?1",
                    [container_id],
                )?;
                transaction.commit()?;
                if removed && let Err(error) = collect_configs(&path, connection, &pins) {
                    eprintln!(
                        "failed to reclaim materialized configs: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    );
                }
                Ok(removed)
            })
            .await
    }
}

#[cfg(test)]
impl MachineSpecStore {
    pub(crate) fn path_for_test(&self) -> &std::path::Path {
        &self.path
    }

    /// How many floor writes have begun on a blocking thread so far.
    pub(crate) fn floor_writes_for_test(&self) -> watch::Receiver<usize> {
        self.floor_writes.subscribe()
    }
}

impl FloorTurn<'_> {
    /// Runs `work` as [`MachineSpecStore::write`] does, holding the floor lock until it ends.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let held = Arc::clone(&self.held);
        #[cfg(test)]
        let begun = self.store.floor_writes.clone();
        self.store
            .write(move |connection| {
                let _held = held;
                #[cfg(test)]
                begun.send_modify(|begun| *begun += 1);
                work(connection)
            })
            .await
    }

    /// Refuse a `gen` below the floor of `name` with that floor; otherwise raise the
    /// floor to `gen`. A Volume with no floor yet has floor 0.
    pub async fn admit(
        &mut self,
        name: &DockerVolumeName,
        r#gen: VolumeGen,
    ) -> Result<Result<(), VolumeGen>, super::Error> {
        let name = name.to_string();
        self.run(move |connection| {
            let raised = match ployz_decide::volume_floor::admit(volume_floor(connection, &name)?, r#gen) {
                Ok(raised) => raised,
                Err(floor) => return Ok(Err(floor)),
            };
            connection.execute(
                "INSERT INTO volume_floors (name, floor) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET floor = max(floor, excluded.floor)",
                // SQLite integers are signed. Cloud's gen is a Postgres bigint, so it
                // fits; saturating keeps the order if one ever does not.
                params![name, i64::try_from(raised.get()).unwrap_or(i64::MAX)],
            )?;
            Ok(Ok(()))
        })
        .await
        .map_err(super::Error::from)
    }

    /// Record that a cut of `name` at `gen` may stop `holder`, before it does, so a
    /// resent cut at that `gen` knows the stop as its own.
    pub async fn note_cut_stop(
        &mut self,
        name: &DockerVolumeName,
        r#gen: VolumeGen,
        holder: &ContainerId,
    ) -> Result<(), super::Error> {
        let (name, holder) = (name.to_string(), holder.to_string());
        self.run(move |connection| {
            connection.execute(
                "INSERT INTO volume_cut_stops (name, floor, holder) VALUES (?1, ?2, ?3) ON CONFLICT (name) DO UPDATE SET floor = excluded.floor, holder = excluded.holder",
                params![name, i64::try_from(r#gen.get()).unwrap_or(i64::MAX), holder],
            )?;
            Ok(())
        })
        .await
        .map_err(super::Error::from)
    }

    /// Whether the last cut of `name` [`Self::note_cut_stop`] recorded was at `gen`
    /// for `holder`.
    pub async fn cut_stopped(
        &mut self,
        name: &DockerVolumeName,
        r#gen: VolumeGen,
        holder: &ContainerId,
    ) -> Result<bool, super::Error> {
        let (name, holder) = (name.to_string(), holder.to_string());
        let floor = i64::try_from(r#gen.get()).unwrap_or(i64::MAX);
        self.run(move |connection| {
            Ok(connection
                .query_row(
                    "SELECT 1 FROM volume_cut_stops WHERE name = ?1 AND floor = ?2 AND holder = ?3",
                    params![name, floor, holder],
                    |_| Ok(()),
                )
                .optional()?
                .is_some())
        })
        .await
        .map_err(super::Error::from)
    }

    /// Refuse a `gen` below the floor of `name` with that floor, as [`Self::admit`] does,
    /// but leave the floor where it is.
    pub async fn check(
        &mut self,
        name: &DockerVolumeName,
        r#gen: VolumeGen,
    ) -> Result<Result<(), VolumeGen>, super::Error> {
        let name = name.to_string();
        self.run(move |connection| {
            Ok(ployz_decide::volume_floor::check(
                volume_floor(connection, &name)?,
                r#gen,
            ))
        })
        .await
        .map_err(super::Error::from)
    }
}

/// The floor of the Volume `name`; 0 when it has none yet.
fn volume_floor(connection: &Connection, name: &str) -> Result<VolumeGen, rusqlite::Error> {
    let floor = connection
        .query_row(
            "SELECT floor FROM volume_floors WHERE name = ?1",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    Ok(floor.map_or(VolumeGen::default(), |floor| {
        VolumeGen::new(u64::try_from(floor).unwrap_or_default())
    }))
}

fn materialize_config(
    database: &Path,
    config: &ConfigSpec,
    mount: &ConfigMount,
) -> Result<PathBuf, Error> {
    let (name, uid, gid, mode) = config_identity(config, mount)?;
    let directory = config_directory(database)?;
    fs::create_dir_all(&directory)?;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o711))?;
    let path = directory.join(name);
    let temporary = directory.join(format!(
        ".config-{}-{}.tmp",
        std::process::id(),
        TEMPORARY_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&config.content)?;
        file.sync_all()?;
        unix_fs::fchown(&file, Some(uid), Some(gid))?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        drop(file);
        fs::rename(&temporary, &path)?;
        File::open(&directory)?.sync_all()?;
        Ok(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn config_identity(
    config: &ConfigSpec,
    mount: &ConfigMount,
) -> Result<(String, u32, u32, u32), Error> {
    let uid = u32::try_from(mount.uid.unwrap_or(0))
        .map_err(|_| Error::InvalidConfig("uid exceeds u32".into()))?;
    let gid = u32::try_from(mount.gid.unwrap_or(0))
        .map_err(|_| Error::InvalidConfig("gid exceeds u32".into()))?;
    let mode = mount.mode.unwrap_or(0o444);
    if mode & !0o7777 != 0 {
        return Err(Error::InvalidConfig(format!(
            "mode {mode:#o} exceeds Unix permission bits"
        )));
    }

    let mut digest = Sha256::new();
    digest.update((config.content.len() as u64).to_le_bytes());
    digest.update(&config.content);
    digest.update(uid.to_le_bytes());
    digest.update(gid.to_le_bytes());
    digest.update(mode.to_le_bytes());
    Ok((hex_encode(digest.finalize()), uid, gid, mode))
}

fn config_directory(database: &Path) -> Result<PathBuf, Error> {
    let parent = database
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(fs::canonicalize(parent)?.join("configs"))
}

/// Each stored spec's Container ID with the Docker Volumes the spec mounts by name.
fn named_volumes(
    connection: &Connection,
) -> Result<Vec<(String, HashSet<DockerVolumeName>)>, Error> {
    let mut statement = connection.prepare("SELECT id, service_spec FROM containers")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut named = Vec::new();
    for row in rows {
        let (id, encoded) = row?;
        let spec: ResolvedServiceSpec = serde_json::from_str(&encoded)?;
        let names = spec
            .volume_graph()
            .volumes()
            .iter()
            .filter_map(|volume| volume.source.docker_volume_name())
            .cloned()
            .collect();
        named.push((id, names));
    }
    Ok(named)
}

/// Whether a copy at `rotation` is what its slot routes.
pub(super) fn slotted(rotation: &CopyRotation) -> bool {
    matches!(rotation, CopyRotation::In | CopyRotation::Held(_))
}

/// A Container's spec, its admission and its slot, as a create writes them.
struct SpecRow {
    id: String,
    slot: Option<String>,
    spec: String,
    admitted_by: Option<String>,
}

impl SpecRow {
    fn of(
        container_id: &ContainerId,
        slot: Option<&CreationSlot>,
        spec: &ResolvedServiceSpec,
        admitted_by: Option<&crate::machine::AdmittedBy>,
    ) -> Result<Self, Error> {
        Ok(Self {
            id: container_id.to_string(),
            slot: slot.map(|CreationSlot(slot)| slot.clone()),
            spec: serde_json::to_string(spec)?,
            admitted_by: admitted_by.map(serde_json::to_string).transpose()?,
        })
    }

    fn put(&self, transaction: &Transaction<'_>) -> Result<(), Error> {
        transaction.execute(
            "INSERT INTO containers (id, service_spec) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET service_spec = excluded.service_spec",
            params![self.id, self.spec],
        )?;
        if let Some(admitted_by) = &self.admitted_by {
            transaction.execute(
                "INSERT INTO admitted (id, admitted_by) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET admitted_by = excluded.admitted_by",
                params![self.id, admitted_by],
            )?;
        }
        if let Some(slot) = &self.slot {
            transaction.execute(
                "INSERT INTO creations (slot, id) VALUES (?1, ?2) ON CONFLICT (slot) DO UPDATE SET id = excluded.id WHERE NOT EXISTS (SELECT 1 FROM containers WHERE containers.id = creations.id)",
                params![slot, self.id],
            )?;
        }
        Ok(())
    }
}

/// Config files mounted by the pin of a create whose spec isn't written yet.
pub(super) struct ConfigPin {
    pins: Arc<std::sync::Mutex<BTreeMap<String, usize>>>,
    names: Vec<String>,
}

impl Drop for ConfigPin {
    fn drop(&mut self) {
        let mut pins = self.pins.lock().expect("config pins are never poisoned");
        for name in &self.names {
            if let Some(count) = pins.get_mut(name) {
                *count -= 1;
                if *count == 0 {
                    pins.remove(name);
                }
            }
        }
    }
}

/// Delete each config file no spec names and no create pins, holding the pins across the
/// read and the deletes.
fn collect_configs(
    database: &Path,
    connection: &Connection,
    pins: &std::sync::Mutex<BTreeMap<String, usize>>,
) -> Result<(), Error> {
    let pins = pins.lock().expect("config pins are never poisoned");
    let mut retained = referenced_config_names(connection)?;
    retained.extend(pins.keys().cloned());
    garbage_collect_config_files(database, &retained)
}

fn referenced_config_names(connection: &Connection) -> Result<HashSet<String>, Error> {
    let mut referenced = HashSet::new();
    let mut statement = connection.prepare("SELECT service_spec FROM containers")?;
    let encoded = statement.query_map([], |row| row.get::<_, String>(0))?;
    for encoded in encoded {
        let spec: ResolvedServiceSpec = serde_json::from_str(&encoded?)?;
        for mount in spec.config_graph().mounts() {
            let config = spec.config_graph().config_for(mount);
            referenced.insert(config_identity(config, mount)?.0);
        }
    }

    Ok(referenced)
}

fn garbage_collect_config_files(
    database: &Path,
    referenced: &HashSet<String>,
) -> Result<(), Error> {
    let directory = config_directory(database)?;
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if entry.file_type()?.is_file()
            && name.len() == 64
            && name.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !referenced.contains(name)
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// A listed Container with no spec whose slot names an ID absent from the listing that
/// holds a spec: a Container a restore recreated under a new ID.
struct Restored {
    slot: String,
    old: String,
    new: ContainerId,
}

/// What [`reconcile_creations`] does for one listed Container.
enum CreationChange {
    /// Point its slot at it: it holds a spec and its slot has no holder that does.
    Record,
    /// Adopt it as the restore of the slot's old holder.
    Restored(String),
}

/// What [`reconcile_creations`] would do for `id`, listed holding `slot`, given the
/// IDs `present` in the listing. `None` changes nothing.
fn creation_change(
    connection: &Connection,
    present: &HashSet<&str>,
    id: &ContainerId,
    slot: &str,
) -> Result<Option<CreationChange>, Error> {
    let has_spec = |id: &str| {
        connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM containers WHERE id = ?1)",
            [id],
            |row| row.get::<_, bool>(0),
        )
    };
    let holder = connection
        .query_row("SELECT id FROM creations WHERE slot = ?1", [slot], |row| {
            row.get::<_, String>(0)
        })
        .optional()?;
    if has_spec(id.as_str())? {
        return Ok(match holder {
            Some(holder) if holder == id.as_str() || has_spec(&holder)? => None,
            _ => Some(CreationChange::Record),
        });
    }
    let Some(old) = holder else {
        return Ok(None);
    };
    if present.contains(old.as_str()) || !has_spec(&old)? {
        return Ok(None);
    }
    Ok(Some(CreationChange::Restored(old)))
}

fn restore_in_batons(
    connection: &Connection,
    old: &ContainerId,
    new: &ContainerId,
) -> Result<(), Error> {
    let mut statement = connection.prepare("SELECT birth, record FROM batons")?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (birth, record) in rows {
        let record: ployz_core::baton::Record<ployz_core::baton::MachineIds> =
            serde_json::from_str(&record)?;
        if let Some(record) = ployz_decide::baton::restored(&record, old, new) {
            connection.execute(
                "UPDATE batons SET record = ?2 WHERE birth = ?1",
                params![birth, serde_json::to_string(&record)?],
            )?;
        }
    }
    Ok(())
}

/// Point each listed slot that has no holder with a spec at the listed Container
/// holding its spec, and call `on_restored` for each [`Restored`] in the order found,
/// inside the same transaction. A caller that adopts moves the old ID's records in it,
/// so `listed` names only slots whose claim the caller holds, read after it took them:
/// no create of one changes it in between.
fn reconcile_creations(
    connection: &mut Connection,
    listed: &[(ContainerId, Option<CreationSlot>)],
    mut on_restored: impl FnMut(&Transaction, &Restored) -> Result<(), Error>,
) -> Result<(), Error> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let present = listed
        .iter()
        .map(|(id, _)| id.as_str())
        .collect::<HashSet<_>>();
    for (id, slot) in listed {
        let Some(CreationSlot(slot)) = slot else {
            continue;
        };
        match creation_change(&transaction, &present, id, slot)? {
            None => {}
            Some(CreationChange::Record) => {
                transaction.execute(
                    "INSERT INTO creations (slot, id) VALUES (?1, ?2) ON CONFLICT (slot) DO UPDATE SET id = excluded.id WHERE NOT EXISTS (SELECT 1 FROM containers WHERE containers.id = creations.id)",
                    params![slot, id.as_str()],
                )?;
            }
            Some(CreationChange::Restored(old)) => on_restored(
                &transaction,
                &Restored {
                    slot: slot.clone(),
                    old,
                    new: *id,
                },
            )?,
        }
    }
    transaction.commit()?;
    Ok(())
}

fn initialize(path: &Path) -> Result<Connection, Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    drop(file);

    let connection = connect(path)?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.execute_batch(SCHEMA)?;
    Ok(connection)
}

fn connect(path: &Path) -> Result<Connection, Error> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(connection)
}

async fn blocking<T>(work: impl FnOnce() -> Result<T, Error> + Send + 'static) -> Result<T, Error>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work).await?
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("machine database I/O failed")]
    Io(#[from] std::io::Error),
    #[error("machine database failed")]
    Sqlite(#[from] rusqlite::Error),
    #[error("machine database JSON failed")]
    Json(#[from] serde_json::Error),
    #[error("invalid config metadata: {0}")]
    InvalidConfig(String),
    #[error("machine database task failed")]
    Task(#[from] tokio::task::JoinError),
}

#[cfg(test)]
mod tests {
    use ployz_core::labels;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };

    use ployz_core::{ContainerId, DockerVolumeName, ResolvedServiceSpec, VolumeGen};
    use rusqlite::{Connection, params};
    use serde_json::json;

    use super::{MachineSpecStore, connect};

    #[tokio::test]
    async fn a_floor_starts_at_zero_only_rises_and_survives_a_reopen() {
        let root = std::env::temp_dir().join(format!(
            "ployzd-machine-db-{}",
            ployz_core::MachineId::random()
        ));
        let store = MachineSpecStore::open(root.join("machine.db"))
            .await
            .unwrap();
        let data: DockerVolumeName = "data".parse().unwrap();
        let other: DockerVolumeName = "other".parse().unwrap();
        let mut turn = store.floor_turn().await;

        assert_eq!(turn.admit(&data, VolumeGen::new(0)).await.unwrap(), Ok(()));
        assert_eq!(turn.admit(&data, VolumeGen::new(7)).await.unwrap(), Ok(()));
        assert_eq!(turn.admit(&data, VolumeGen::new(7)).await.unwrap(), Ok(()));
        assert_eq!(
            turn.admit(&data, VolumeGen::new(6)).await.unwrap(),
            Err(VolumeGen::new(7))
        );
        assert_eq!(
            turn.admit(&data, VolumeGen::new(0)).await.unwrap(),
            Err(VolumeGen::new(7))
        );
        assert_eq!(turn.admit(&other, VolumeGen::new(1)).await.unwrap(), Ok(()));
        drop(turn);

        let reopened = MachineSpecStore::open(root.join("machine.db"))
            .await
            .unwrap();
        assert_eq!(
            reopened
                .floor_turn()
                .await
                .admit(&data, VolumeGen::new(6))
                .await
                .unwrap(),
            Err(VolumeGen::new(7))
        );
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn resolved_spec_round_trips_and_removal_reclaims_unreferenced_configs() {
        let root = std::env::temp_dir().join(format!(
            "ployzd-machine-db-{}",
            ployz_core::MachineId::random()
        ));
        let path = root.join("machine.db");
        let store = MachineSpecStore::open(&path).await.unwrap();
        let metadata = fs::metadata(&root).unwrap();
        let uid = metadata.uid();
        let gid = metadata.gid();
        let id = ContainerId::parse("a".repeat(64)).unwrap();
        let spec: ResolvedServiceSpec = serde_json::from_value(json!({
            "service_id": "b".repeat(32),
            "name": "api",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": {
                "image": "alpine:3.23.3",
                "environment": { "TOKEN": "secret" },
                "pull_policy": "missing",
                "config_mounts": [{ "config_name": "settings", "uid": uid, "gid": gid }]
            },
            "configs": [{ "name": "settings", "content": [107, 61, 118, 10] }]
        }))
        .unwrap();

        let config_path = store
            .materialize_config(
                spec.configs().first().expect("fixture has a config"),
                spec.config_mounts()
                    .first()
                    .expect("fixture has a config mount"),
            )
            .await
            .unwrap();
        let second_id = ContainerId::parse("c".repeat(64)).unwrap();
        let incompatible_id = ContainerId::parse("d".repeat(64)).unwrap();

        store.put(&id, None, &spec, None).await.unwrap();
        store.put(&second_id, None, &spec, None).await.unwrap();
        connect(&path)
            .unwrap()
            .execute(
                "INSERT INTO containers (id, service_spec) VALUES (?1, '{}')",
                [incompatible_id.as_str()],
            )
            .unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(store);
        let store = MachineSpecStore::open(&path).await.unwrap();
        assert_eq!(store.get(&id).await.unwrap(), Some(spec.clone()));
        assert!(store.remove(&id).await.unwrap());
        assert!(config_path.exists());
        assert_eq!(store.get(&id).await.unwrap(), None);
        assert!(!store.remove(&id).await.unwrap());
        assert!(store.remove(&incompatible_id).await.unwrap());
        assert!(store.remove(&second_id).await.unwrap());
        assert!(!config_path.exists());

        store
            .materialize_config(
                spec.configs().first().expect("fixture has a config"),
                spec.config_mounts()
                    .first()
                    .expect("fixture has a config mount"),
            )
            .await
            .unwrap();
        store.garbage_collect_configs().await.unwrap();
        assert!(!config_path.exists());

        drop(store);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rotation_survives_observation_rebuild() {
        use crate::docker::{ContainerRuntime, test_support::runtime_with_running_container};
        use ployz_core::{CopyRotation, DeploymentLogId, Gen, MachineId};

        let (runtime, _fake, id) = runtime_with_running_container().await;
        let machine = MachineId::random();
        let observed = runtime
            .observation()
            .inspect_managed(&id, &machine)
            .await
            .unwrap();
        assert_eq!(observed.rotation, Some(CopyRotation::Pending));
        assert_eq!(observed.r#gen, Some(Gen::FIRST));

        let held = CopyRotation::Held(DeploymentLogId::parse("d1").unwrap());
        runtime
            .lifecycle()
            .rotation_turn(&id)
            .await
            .unwrap()
            .write(&held, None)
            .await
            .unwrap();
        let restarted = ContainerRuntime::new(
            runtime.local_docker(),
            MachineSpecStore::open(runtime.spec_store_path_for_test())
                .await
                .unwrap(),
        );
        let observed = restarted
            .observation()
            .inspect_managed(&id, &machine)
            .await
            .unwrap();
        assert_eq!(observed.rotation(), &held);
        assert_eq!(observed.copy_gen(), Gen::FIRST);
    }

    #[tokio::test]
    async fn a_copy_created_before_rotation_existed_is_in_until_a_rotation_is_written() {
        use crate::docker::test_support::runtime_with_running_container;
        use ployz_core::{CopyRotation, MachineId};

        let (runtime, fake, id) = runtime_with_running_container().await;
        fake.existing_container
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .pointer_mut("/Config/Labels")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(labels::GEN)
            .unwrap();
        let machine = MachineId::random();
        let rotation = || async {
            let [observed] = runtime
                .lifecycle()
                .list_managed(&machine)
                .await
                .unwrap()
                .try_into()
                .unwrap();
            observed.rotation().clone()
        };

        assert_eq!(rotation().await, CopyRotation::In);
        assert_eq!(
            runtime
                .lifecycle()
                .rotation_turn(&id)
                .await
                .unwrap()
                .rotation(),
            &CopyRotation::In
        );
        runtime
            .lifecycle()
            .rotation_turn(&id)
            .await
            .unwrap()
            .write(&CopyRotation::Out, None)
            .await
            .unwrap();
        assert_eq!(rotation().await, CopyRotation::Out);
    }

    /// A running Service Container stored with no Healthcheck, created by a daemon from
    /// before rotation, so it carries no gen label.
    async fn unstamped_copy_with_no_healthcheck() -> (
        crate::docker::ContainerRuntime,
        crate::docker::test_support::FakeDocker,
        ContainerId,
    ) {
        use crate::docker::test_support::runtime_with_running_container;

        let (runtime, fake, id) = runtime_with_running_container().await;
        edit_config(&fake, |config| {
            labels(config).remove(labels::GEN).unwrap();
        });
        assert_eq!(stored_healthcheck(&runtime, &id).await, None);
        (runtime, fake, id)
    }

    fn edit_config(
        fake: &crate::docker::test_support::FakeDocker,
        edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
    ) {
        let mut container = fake.existing_container.lock().unwrap();
        edit(
            container
                .as_mut()
                .unwrap()
                .pointer_mut("/Config")
                .unwrap()
                .as_object_mut()
                .unwrap(),
        );
    }

    fn labels(
        config: &mut serde_json::Map<String, serde_json::Value>,
    ) -> &mut serde_json::Map<String, serde_json::Value> {
        config
            .get_mut("Labels")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
    }

    async fn stored_healthcheck(
        runtime: &crate::docker::ContainerRuntime,
        id: &ContainerId,
    ) -> Option<ployz_core::HealthcheckSpec> {
        runtime
            .specs
            .get(id)
            .await
            .unwrap()
            .unwrap()
            .container
            .healthcheck
    }

    async fn listed_healthcheck(
        runtime: &crate::docker::ContainerRuntime,
    ) -> Option<ployz_core::HealthcheckSpec> {
        let [observed] = runtime
            .lifecycle()
            .list_managed(&ployz_core::MachineId::random())
            .await
            .unwrap()
            .try_into()
            .unwrap();
        observed.resolved_spec.container.healthcheck.clone()
    }

    #[tokio::test]
    async fn an_unstamped_copy_with_no_healthcheck_is_disabled_while_no_probe_runs() {
        let (runtime, _fake, id) = unstamped_copy_with_no_healthcheck().await;
        let republished = runtime.specs.subscribe_rotations();

        assert_eq!(
            listed_healthcheck(&runtime).await,
            Some(ployz_core::HealthcheckSpec::Disabled)
        );
        assert!(republished.has_changed().unwrap());
        assert_eq!(
            stored_healthcheck(&runtime, &id).await,
            Some(ployz_core::HealthcheckSpec::Disabled)
        );
    }

    #[tokio::test]
    async fn an_unstamped_copy_with_no_healthcheck_keeps_it_while_the_image_probe_runs() {
        let (runtime, fake, _id) = unstamped_copy_with_no_healthcheck().await;
        edit_config(&fake, |config| {
            config.insert(
                "Healthcheck".into(),
                serde_json::json!({"Test": ["CMD-SHELL", "pg_isready"]}),
            );
        });

        assert_eq!(listed_healthcheck(&runtime).await, None);
    }

    #[tokio::test]
    async fn a_system_copy_with_no_healthcheck_keeps_it() {
        let (runtime, fake, _id) = unstamped_copy_with_no_healthcheck().await;
        edit_config(&fake, |config| {
            labels(config).insert(
                labels::NAMESPACE.into(),
                ployz_core::Namespace::system().to_string().into(),
            );
        });

        assert_eq!(listed_healthcheck(&runtime).await, None);
    }

    /// A keyed create retried with the same request must still match what it stored.
    #[tokio::test]
    async fn a_copy_this_daemon_created_keeps_the_healthcheck_it_was_asked_for() {
        use crate::docker::test_support::runtime_with_running_container;

        let (runtime, _fake, _id) = runtime_with_running_container().await;

        assert_eq!(listed_healthcheck(&runtime).await, None);
    }

    /// 0.3.0-beta.1 through beta.6 stored Disabled before the gen label shipped.
    #[tokio::test]
    async fn an_unstamped_copy_stored_disabled_is_left_as_it_was() {
        let (runtime, _fake, id) = unstamped_copy_with_no_healthcheck().await;
        let mut spec = runtime.specs.get(&id).await.unwrap().unwrap();
        spec.container.healthcheck = Some(ployz_core::HealthcheckSpec::Disabled);
        write_stored(&runtime, &id, &serde_json::to_string(&spec).unwrap());
        let stored = read_stored(&runtime, &id);
        let republished = runtime.specs.subscribe_rotations();

        assert_eq!(
            listed_healthcheck(&runtime).await,
            Some(ployz_core::HealthcheckSpec::Disabled)
        );
        assert!(!republished.has_changed().unwrap());
        assert_eq!(read_stored(&runtime, &id), stored);
    }

    #[tokio::test]
    async fn a_sync_adopts_each_unstamped_copy_whose_spec_decodes() {
        use crate::docker::test_support::{
            FakeDocker, container_request, fake_runtime_with, machine, spec_with_sources,
        };
        use ployz_core::{ContainerKind, Namespace};

        let containers = std::sync::Arc::default();
        let (runtime, _fake) = fake_runtime_with(FakeDocker {
            named_containers: Some(std::sync::Arc::clone(&containers)),
            list_named: true,
            ..Default::default()
        })
        .await;
        let machine = machine();
        let namespace = Namespace::parse("app").unwrap();
        let mut ids = Vec::new();
        for copy in 0..2 {
            let spec = spec_with_sources(Vec::new());
            let key = format!("copy-{copy}");
            let mut request = container_request(
                ContainerKind::ServiceContainer,
                &namespace,
                &spec,
                std::future::ready(None),
            );
            request.creation_key = &key;
            ids.push(
                runtime
                    .lifecycle()
                    .create_with_admission::<_, _, crate::docker::Error>(&machine, request)
                    .await
                    .unwrap()
                    .container_id,
            );
        }
        for container in containers.lock().unwrap().values_mut() {
            container
                .pointer_mut("/Config/Labels")
                .and_then(serde_json::Value::as_object_mut)
                .unwrap()
                .remove(labels::GEN)
                .unwrap();
        }
        let [undecodable, valid] = ids.try_into().unwrap();
        write_stored(&runtime, &undecodable, r#"{"container":{}}"#);

        let [observed] = runtime
            .lifecycle()
            .list_managed(&machine.id)
            .await
            .unwrap()
            .try_into()
            .unwrap();

        assert_eq!(observed.container_id, valid);
        assert_eq!(
            observed.resolved_spec.container.healthcheck,
            Some(ployz_core::HealthcheckSpec::Disabled)
        );
        assert_eq!(read_stored(&runtime, &undecodable), r#"{"container":{}}"#);
    }

    fn write_stored(runtime: &crate::docker::ContainerRuntime, id: &ContainerId, encoded: &str) {
        Connection::open(runtime.spec_store_path_for_test())
            .unwrap()
            .execute(
                "UPDATE containers SET service_spec = ?2 WHERE id = ?1",
                params![id.to_string(), encoded],
            )
            .unwrap();
    }

    fn read_stored(runtime: &crate::docker::ContainerRuntime, id: &ContainerId) -> String {
        Connection::open(runtime.spec_store_path_for_test())
            .unwrap()
            .query_row(
                "SELECT service_spec FROM containers WHERE id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .unwrap()
    }

    struct Restorable {
        runtime: crate::docker::ContainerRuntime,
        fake: crate::docker::test_support::FakeDocker,
        containers:
            std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, serde_json::Value>>>,
        machine: ployz_core::MachineId,
        id: ContainerId,
        spec: ResolvedServiceSpec,
        rotation: ployz_core::CopyRotation,
    }

    async fn keyed_copy_in_rotation() -> Restorable {
        use crate::docker::test_support::{
            FakeDocker, container_request, fake_runtime_with, machine, spec_with_sources,
        };
        use ployz_core::{ContainerKind, CopyRotation, DeploymentLogId, Namespace};

        let containers = std::sync::Arc::default();
        let (runtime, fake) = fake_runtime_with(FakeDocker {
            named_containers: Some(std::sync::Arc::clone(&containers)),
            list_named: true,
            ..Default::default()
        })
        .await;
        let machine = machine();
        let namespace = Namespace::parse("app").unwrap();
        let spec = spec_with_sources(Vec::new());
        let mut request = container_request(
            ContainerKind::ServiceContainer,
            &namespace,
            &spec,
            std::future::ready(None),
        );
        request.creation_key = "restore-1";
        let id = runtime
            .lifecycle()
            .create_with_admission::<_, _, crate::docker::Error>(&machine, request)
            .await
            .unwrap()
            .container_id;
        let rotation = CopyRotation::Held(DeploymentLogId::parse("d1").unwrap());
        runtime
            .lifecycle()
            .rotation_turn(&id)
            .await
            .unwrap()
            .write(&rotation, None)
            .await
            .unwrap();
        Restorable {
            runtime,
            fake,
            containers,
            machine: machine.id,
            id,
            spec,
            rotation,
        }
    }

    fn other_id(id: &ContainerId) -> ContainerId {
        let flipped = if id.as_str().starts_with('f') {
            'e'
        } else {
            'f'
        };
        ContainerId::parse(format!("{flipped}{}", &id.as_str()[1..])).unwrap()
    }

    #[tokio::test]
    async fn a_restored_copy_keeps_its_spec_rotation_and_replacement_under_its_new_id() {
        let copy = keyed_copy_in_rotation().await;
        let restored = other_id(&copy.id);
        // A Container this Machine made to take the copy's place.
        let replacement = ContainerId::parse("c".repeat(64)).unwrap();
        connect(copy.runtime.spec_store_path_for_test())
            .unwrap()
            .execute(
                "INSERT INTO replacements (id, replaces) VALUES (?1, ?2)",
                params![replacement.as_str(), copy.id.as_str()],
            )
            .unwrap();
        for container in copy.containers.lock().unwrap().values_mut() {
            container
                .as_object_mut()
                .unwrap()
                .insert("Id".into(), restored.as_str().into());
        }

        let listed = copy
            .runtime
            .lifecycle()
            .list_managed(&copy.machine)
            .await
            .unwrap();

        let observed = listed
            .iter()
            .find(|observed| observed.container_id == restored)
            .expect("the restored copy is observed");
        assert_eq!(observed.resolved_spec, copy.spec);
        assert_eq!(observed.rotation(), &copy.rotation);
        assert_eq!(observed.replaced_by, Some(replacement));
        let store = MachineSpecStore::open(copy.runtime.spec_store_path_for_test())
            .await
            .unwrap();
        assert_eq!(store.get(&restored).await.unwrap(), Some(copy.spec));
        assert_eq!(store.get(&copy.id).await.unwrap(), None);
        assert_eq!(store.replaced_by(&copy.id).await.unwrap(), None);
    }

    /// A restore made the copy again under a new ID and never started it, and nothing
    /// has listed since, so its spec and rotation are still under the old ID.
    fn restored_unstarted(copy: &Restorable) -> ContainerId {
        let restored = other_id(&copy.id);
        for container in copy.containers.lock().unwrap().values_mut() {
            let fields = container.as_object_mut().unwrap();
            fields.insert("Id".into(), restored.as_str().into());
            fields.insert("State".into(), serde_json::json!({ "Status": "created" }));
        }
        restored
    }

    #[tokio::test]
    async fn a_create_resent_onto_a_restored_copy_adopts_it_instead_of_removing_it() {
        use crate::docker::test_support::{container_request, machine};
        use ployz_core::{ContainerKind, Namespace};

        let copy = keyed_copy_in_rotation().await;
        let restored = restored_unstarted(&copy);
        let mut machine = machine();
        machine.id = copy.machine;
        let namespace = Namespace::parse("app").unwrap();
        let mut request = container_request(
            ContainerKind::ServiceContainer,
            &namespace,
            &copy.spec,
            std::future::ready(None),
        );
        request.creation_key = "restore-1";

        let resent = copy
            .runtime
            .lifecycle()
            .create_with_admission::<_, _, crate::docker::Error>(&machine, request)
            .await
            .unwrap();

        assert_eq!(resent.container_id, restored);
        assert_eq!(copy.containers.lock().unwrap().len(), 1);
        let store = MachineSpecStore::open(copy.runtime.spec_store_path_for_test())
            .await
            .unwrap();
        assert_eq!(store.get(&restored).await.unwrap(), Some(copy.spec));
        assert_eq!(
            store.rotation(&restored).await.unwrap(),
            Some(copy.rotation)
        );
    }

    #[tokio::test]
    async fn a_copy_restored_from_before_slots_were_recorded_is_never_removed() {
        use crate::docker::test_support::{container_request, machine};
        use ployz_core::{ContainerKind, Namespace};

        let copy = keyed_copy_in_rotation().await;
        let restored = restored_unstarted(&copy);
        connect(copy.runtime.spec_store_path_for_test())
            .unwrap()
            .execute("DELETE FROM creations", [])
            .unwrap();
        let mut machine = machine();
        machine.id = copy.machine;
        let namespace = Namespace::parse("app").unwrap();
        let mut request = container_request(
            ContainerKind::ServiceContainer,
            &namespace,
            &copy.spec,
            std::future::ready(None),
        );
        request.creation_key = "restore-1";

        let resent = copy
            .runtime
            .lifecycle()
            .create_with_admission::<_, _, crate::docker::Error>(&machine, request)
            .await;
        copy.runtime
            .lifecycle()
            .list_managed(&copy.machine)
            .await
            .unwrap();

        assert!(
            matches!(&resent, Err(crate::docker::Error::SpecNotFound(id)) if *id == restored),
            "{resent:?}"
        );
        assert_eq!(
            copy.containers.lock().unwrap().len(),
            1,
            "its spec may be the one under its old ID, so it is kept"
        );
    }

    #[tokio::test]
    async fn a_slot_holding_a_restored_copy_reads_it_with_its_rotation() {
        use ployz_core::{ContainerKind, Namespace, SlotKey};

        let copy = keyed_copy_in_rotation().await;
        let restored = restored_unstarted(&copy);
        let slot = SlotKey {
            namespace: Namespace::parse("app").unwrap(),
            service: copy.spec.name.clone(),
            kind: ContainerKind::ServiceContainer,
            creation_key: ployz_core::CreationKey::try_from("restore-1".to_owned()).unwrap(),
        };

        let found = copy
            .runtime
            .lifecycle()
            .inspect_slot(&copy.machine, &slot)
            .await
            .unwrap()
            .expect("the restored copy holds the slot");

        assert_eq!(found.container_id, restored);
        assert_eq!(found.rotation(), &copy.rotation);
    }

    #[tokio::test]
    async fn a_scan_listed_before_a_replacement_leaves_the_replacements_records() {
        use crate::docker::test_support::{container_request, machine};
        use ployz_core::{ContainerKind, Namespace};

        let copy = keyed_copy_in_rotation().await;
        let restored = other_id(&copy.id);
        for container in copy.containers.lock().unwrap().values_mut() {
            container
                .as_object_mut()
                .unwrap()
                .insert("Id".into(), restored.as_str().into());
        }
        let listed = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        *copy.fake.listed_hold.lock().unwrap() = Some(std::sync::Arc::clone(&listed));
        let stale = tokio::spawn({
            let (runtime, machine) = (copy.runtime.clone(), copy.machine);
            async move { runtime.lifecycle().list_managed(&machine).await }
        });
        listed.wait().await;

        copy.runtime
            .lifecycle()
            .list_managed(&copy.machine)
            .await
            .unwrap();
        copy.runtime
            .lifecycle()
            .remove(&restored, crate::docker::VolumeDisposal::Keep, true)
            .await
            .unwrap();
        let mut machine = machine();
        machine.id = copy.machine;
        let namespace = Namespace::parse("app").unwrap();
        let mut request = container_request(
            ContainerKind::ServiceContainer,
            &namespace,
            &copy.spec,
            std::future::ready(None),
        );
        request.creation_key = "restore-1";
        let replacement = copy
            .runtime
            .lifecycle()
            .create_with_admission::<_, _, crate::docker::Error>(&machine, request)
            .await
            .unwrap()
            .container_id;
        listed.wait().await;
        let _ = stale.await.unwrap();

        let store = MachineSpecStore::open(copy.runtime.spec_store_path_for_test())
            .await
            .unwrap();
        assert_eq!(store.get(&replacement).await.unwrap(), Some(copy.spec));
        assert_eq!(store.get(&restored).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_stale_listing_never_points_a_slot_away_from_a_container_with_a_spec() {
        let root = std::env::temp_dir().join(format!(
            "ployzd-machine-db-{}",
            ployz_core::MachineId::random()
        ));
        let store = MachineSpecStore::open(root.join("machine.db"))
            .await
            .unwrap();
        let spec = crate::docker::test_support::spec_with_sources(Vec::new());
        let slot = super::CreationSlot::new(
            &ployz_core::Namespace::parse("app").unwrap(),
            ployz_core::ContainerKind::ServiceContainer,
            "restore-1",
        );
        let live = ContainerId::parse("a".repeat(64)).unwrap();
        let stale = ContainerId::parse("b".repeat(64)).unwrap();
        let restored = ContainerId::parse("c".repeat(64)).unwrap();
        store.put(&live, Some(&slot), &spec, None).await.unwrap();
        store.put(&stale, None, &spec, None).await.unwrap();
        store
            .record_creations(vec![(stale, Some(slot.clone()))])
            .await
            .unwrap();

        assert_eq!(
            store
                .adopt_restored(vec![(restored, Some(slot))])
                .await
                .unwrap(),
            vec![(live.to_string(), restored)]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_restored_copy_takes_its_old_id_s_place_in_the_baton_record() {
        use ployz_core::baton::{Held, Kind, Mount, Number, Record, ServiceBirth, Started};

        let root = std::env::temp_dir().join(format!(
            "ployzd-machine-db-{}",
            ployz_core::MachineId::random()
        ));
        let store = MachineSpecStore::open(root.join("machine.db"))
            .await
            .unwrap();
        let spec = crate::docker::test_support::spec_with_sources(Vec::new());
        let slot = super::CreationSlot::new(
            &ployz_core::Namespace::parse("app").unwrap(),
            ployz_core::ContainerKind::ServiceContainer,
            "restore-1",
        );
        let old = ContainerId::parse("a".repeat(64)).unwrap();
        let other = ContainerId::parse("b".repeat(64)).unwrap();
        let restored = ContainerId::parse("c".repeat(64)).unwrap();
        store.put(&old, Some(&slot), &spec, None).await.unwrap();
        let held = |nonce: char, container: ContainerId| {
            (
                ServiceBirth {
                    namespace: ployz_core::Namespace::parse("app").unwrap(),
                    made_at: ployz_core::authority::Timestamp::from_millis(1).unwrap(),
                    nonce: ployz_core::BirthNonce::parse(&nonce.to_string().repeat(32)).unwrap(),
                },
                Record::Held(Held {
                    number: Number::FIRST,
                    branch: None,
                    owner: ployz_core::DeploymentLogId::parse("run-1").unwrap(),
                    volumes: vec![Mount {
                        volume: ployz_core::VolumeOrigin::parse(&"d".repeat(64)).unwrap(),
                        point: None,
                    }],
                    started: vec![Started {
                        container,
                        kind: Kind::Service,
                    }],
                    skipped: Vec::new(),
                    fault: None,
                    served: false,
                    service: None,
                    moved: false,
                }),
            )
        };
        let (named, record) = held('0', old);
        let (beside, untouched) = held('1', other);
        store.keep_baton(&named, &record).await.unwrap();
        store.keep_baton(&beside, &untouched).await.unwrap();

        store
            .adopt_restored(vec![(restored, Some(slot))])
            .await
            .unwrap();

        let records: Vec<_> = store
            .batons()
            .await
            .unwrap()
            .into_iter()
            .map(|kept| (kept.birth, kept.record))
            .collect();
        assert_eq!(
            records,
            vec![(named, held('0', restored).1), (beside, untouched)]
        );
        assert!(store.restored_unjudged(&restored).await.unwrap());
        assert!(!store.restored_unjudged(&other).await.unwrap());
        store.judged_restored(&restored).await.unwrap();
        assert!(!store.restored_unjudged(&restored).await.unwrap());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_copy_with_its_slot_whose_old_id_still_runs_is_not_rehomed() {
        let copy = keyed_copy_in_rotation().await;
        let foreign = other_id(&copy.id);
        {
            let mut containers = copy.containers.lock().unwrap();
            let mut twin = containers.values().next().unwrap().clone();
            let fields = twin.as_object_mut().unwrap();
            fields.insert("Id".into(), foreign.as_str().into());
            fields.insert("Name".into(), "/twin".into());
            containers.insert("twin".into(), twin);
        }

        let listed = copy
            .runtime
            .lifecycle()
            .list_managed(&copy.machine)
            .await
            .unwrap();

        assert_eq!(
            listed
                .iter()
                .map(|observed| observed.container_id)
                .collect::<Vec<_>>(),
            vec![copy.id]
        );
        let store = MachineSpecStore::open(copy.runtime.spec_store_path_for_test())
            .await
            .unwrap();
        assert_eq!(store.get(&foreign).await.unwrap(), None);
        assert_eq!(store.rotation(&foreign).await.unwrap(), None);
        assert_eq!(store.rotation(&copy.id).await.unwrap(), Some(copy.rotation));
    }

    #[tokio::test]
    async fn rotation_entry_deleted_on_remove() {
        use crate::docker::test_support::runtime_with_running_container;
        use ployz_core::CopyRotation;

        let (runtime, _fake, id) = runtime_with_running_container().await;
        runtime
            .lifecycle()
            .rotation_turn(&id)
            .await
            .unwrap()
            .write(&CopyRotation::Out, None)
            .await
            .unwrap();
        runtime
            .lifecycle()
            .remove(&id, crate::docker::VolumeDisposal::Keep, true)
            .await
            .unwrap();
        let store = MachineSpecStore::open(runtime.spec_store_path_for_test())
            .await
            .unwrap();
        assert_eq!(store.rotation(&id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_spec_and_its_rotation_are_read_together_and_removal_drops_every_id_table() {
        use crate::docker::test_support::runtime_with_running_container;
        use ployz_core::CopyRotation;

        let (runtime, _fake, id) = runtime_with_running_container().await;
        let store = MachineSpecStore::open(runtime.spec_store_path_for_test())
            .await
            .unwrap();
        let (_, rotation, _) = store.spec_and_rotation(&id).await.unwrap().unwrap();
        assert_eq!(rotation, store.rotation(&id).await.unwrap());
        runtime
            .lifecycle()
            .rotation_turn(&id)
            .await
            .unwrap()
            .write(&CopyRotation::Out, None)
            .await
            .unwrap();
        let (spec, rotation, _) = store.spec_and_rotation(&id).await.unwrap().unwrap();
        assert_eq!(rotation, Some(CopyRotation::Out));
        assert_eq!(Some(spec), store.get(&id).await.unwrap());

        runtime
            .lifecycle()
            .remove(&id, crate::docker::VolumeDisposal::Keep, true)
            .await
            .unwrap();
        assert!(store.spec_and_rotation(&id).await.unwrap().is_none());
        assert_eq!(store.stopped_run(&id).await.unwrap(), None);
    }
}
