use ployz_core::authority::MismatchField;
use std::{
    io,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use ployz_core::{
    MachineId, Namespace, PreviewRefusal, QualifiedService, SealingPublicKey, ServiceName,
    authority::{
        AuthorityRefusal, AutoDeployRule, BuildClaim, CopyVerified, CopyWindow, JoinApproval,
        ProposalRef, RuleId, RuleIdentity, Signed, Timestamp, version::Forget,
    },
    first_key::FirstKeyHint,
};
use ployz_decide::service_floor::{self, Raise, Refused, Signature};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::sealing_key::Floors;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use super::{Admit, Error};

const FILE_NAME: &str = "consumption.db";

enum Decision<R, E> {
    Commit(R),
    Refuse(E),
}
use Decision::{Commit, Refuse};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS clock (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    floor INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS joins (
    machine TEXT PRIMARY KEY,
    approval TEXT NOT NULL,
    reply TEXT NOT NULL,
    sealed_trust INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS join_drafts (
    machine TEXT PRIMARY KEY,
    body TEXT NOT NULL,
    approval TEXT,
    first_key TEXT,
    adding_cli_until INTEGER,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rules (
    rule TEXT PRIMARY KEY,
    generation INTEGER NOT NULL,
    repository_id INTEGER NOT NULL,
    branch TEXT NOT NULL,
    registry TEXT,
    namespace TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS proofs (
    spent TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rule_hooks (
    place TEXT PRIMARY KEY,
    generation INTEGER NOT NULL,
    commit_sha TEXT NOT NULL,
    slot TEXT NOT NULL,
    made INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS registry_hooks (
    place TEXT NOT NULL,
    generation INTEGER NOT NULL,
    image TEXT NOT NULL,
    slot TEXT NOT NULL,
    made INTEGER NOT NULL,
    PRIMARY KEY (place, image)
);
CREATE TABLE IF NOT EXISTS floors (
    place TEXT PRIMARY KEY,
    floor INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS copies (
    place TEXT PRIMARY KEY,
    digest TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS previews (
    namespace TEXT PRIMARY KEY,
    state TEXT NOT NULL
);
";

pub(crate) struct ConsumptionLog {
    path: PathBuf,
    connection: Mutex<Option<Connection>>,
}

/// How far a preview got on this Machine. It only moves forward, so a closed preview
/// never runs here again.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PreviewState {
    Open,
    /// A Close began: nothing more starts or arrives, and the sweep may be half done.
    Closing,
    /// The sweep finished.
    Closed,
}

/// Where a Copy step is kept: the operation and index its bundle lists it at.
fn copy_key(place: ProposalRef) -> String {
    format!("{}/{}", place.operation, place.index)
}

/// Where a Service's floor is kept: its Cluster's Sealing public key and the Service, so a
/// Machine that moves to another Cluster keeps none of the old one's.
pub(crate) fn floor_key(cluster: SealingPublicKey, service: &QualifiedService) -> String {
    format!("{cluster}/{service}")
}

/// Where a rule's record for one Service is kept: one entry per rule and Service, so the
/// record grows with rules, not with pushes.
/// A rule's Service, and for a preview rule the preview, which runs its own hooks: a second
/// preview at the same push seeds its own empty database.
fn rule_service_key(
    (rule, preview): (RuleId, Option<&ployz_core::Namespace>),
    service: &ServiceName,
) -> String {
    match preview {
        Some(preview) => format!("{rule}/{preview}/{service}"),
        None => format!("{rule}/{service}"),
    }
}

/// How many images' hooks one Service keeps under one generation. Past it the oldest
/// image's place is let go, so a deploy back to that image runs its hook again.
const REGISTRY_HOOKS_KEPT: i64 = 64;

/// A rule's identity as this Machine first saw it, which no later generation may change,
/// and the highest generation it has seen.
struct RuleMark {
    generation: u64,
    /// GitHub's repository ID, or 0 for a registry rule.
    repository_id: u64,
    /// The GitHub branch, or empty for a registry rule.
    branch: String,
    /// A registry rule's `host/repository`; absent for a GitHub rule.
    registry: Option<String>,
    namespace: String,
}

fn check_mark(mark: Option<&RuleMark>, rule: &RuleIdentity<'_>) -> Result<(), AuthorityRefusal> {
    let refused = |field| Err(AuthorityRefusal::Mismatch { field });
    let Some(mark) = mark else {
        return Ok(());
    };
    if rule.generation < mark.generation {
        return refused(MismatchField::Generation);
    }
    if rule.repository_id != mark.repository_id {
        return refused(MismatchField::Repository);
    }
    if rule.branch != mark.branch {
        return refused(MismatchField::Branch);
    }
    if rule.registry != mark.registry && !switched_registry(mark, rule) {
        return refused(MismatchField::Repository);
    }
    if rule.namespace.as_str() != mark.namespace {
        return refused(MismatchField::Namespace);
    }
    Ok(())
}

fn switched_registry(mark: &RuleMark, rule: &RuleIdentity<'_>) -> bool {
    rule.generation > mark.generation && rule.registry.is_some() && mark.registry.is_some()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct JoinResult {
    pub approval: Signed<ployz_core::authority::JoinApproval>,
    pub reply: JoinReply,
    pub sealed_trust: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", content = "result", rename_all = "snake_case")]
pub(crate) enum JoinReply {
    Register(Box<StoredRegistration>),
    Share(ployz_core::SealedSealingKey),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct StoredRegistration {
    pub assigned_machine: ployz_core::Machine,
    pub target_versions: std::collections::BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealing_key: Option<ployz_core::SealedSealingKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<ployz_core::DeviceKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<ployz_core::authority::Grant>,
}

impl StoredRegistration {
    pub(crate) fn with_peers_except_joiner(
        self,
        members: Vec<ployz_core::Machine>,
    ) -> ployz_core::Registered {
        let joiner = self.assigned_machine.id;
        ployz_core::Registered {
            visible_peers: members
                .into_iter()
                .filter(|machine| machine.id != joiner)
                .collect(),
            assigned_machine: self.assigned_machine,
            target_versions: self.target_versions,
            sealing_key: self.sealing_key,
            devices: self.devices,
            grants: self.grants,
            restrictions: None,
        }
    }
}

pub(crate) struct JoinDraft {
    pub body: JoinApproval,
    pub approval: Option<Signed<JoinApproval>>,
    pub first_key: Option<FirstKeyHint>,
}

pub(crate) struct Unapproved {
    pub body: JoinApproval,
    pub first_key: Option<FirstKeyHint>,
    pub adding_cli_until: Option<Timestamp>,
    pub stored: Option<JoinResult>,
}

fn sql(error: rusqlite::Error) -> io::Error {
    io::Error::other(error)
}

fn json<T: Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn parsed<T: DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn int(value: u64) -> rusqlite::Result<i64> {
    i64::try_from(value).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn uint(value: i64) -> rusqlite::Result<u64> {
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, value))
}

fn millis(at: Timestamp) -> rusqlite::Result<i64> {
    int(at.as_millis())
}

fn timestamp(millis: i64) -> rusqlite::Result<Timestamp> {
    Timestamp::from_millis(uint(millis)?)
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, millis))
}

fn clock_floor(tx: &Transaction<'_>) -> rusqlite::Result<Option<Timestamp>> {
    tx.query_row("SELECT floor FROM clock", [], |row| row.get(0))
        .optional()?
        .map(timestamp)
        .transpose()
}

fn floored(tx: &Transaction<'_>, now: Timestamp) -> rusqlite::Result<Timestamp> {
    Ok(clock_floor(tx)?.map_or(now, |highest| now.max(highest)))
}

fn keep_floor(tx: &Transaction<'_>, at: Timestamp) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO clock (id, floor) VALUES (0, ?1)
         ON CONFLICT (id) DO UPDATE SET floor = excluded.floor WHERE excluded.floor > floor",
        [millis(at)?],
    )?;
    Ok(())
}

fn service_floor_of(tx: &Transaction<'_>, key: &str) -> rusqlite::Result<Option<Timestamp>> {
    tx.query_row("SELECT floor FROM floors WHERE place = ?1", [key], |row| {
        row.get(0)
    })
    .optional()?
    .map(timestamp)
    .transpose()
}

fn set_service_floor(tx: &Transaction<'_>, key: &str, floor: Timestamp) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO floors (place, floor) VALUES (?1, ?2)
         ON CONFLICT (place) DO UPDATE SET floor = excluded.floor WHERE excluded.floor > floor",
        params![key, millis(floor)?],
    )?;
    Ok(())
}

fn rule_mark(tx: &Transaction<'_>, rule: RuleId) -> rusqlite::Result<Option<RuleMark>> {
    tx.query_row(
        "SELECT generation, repository_id, branch, registry, namespace FROM rules WHERE rule = ?1",
        [rule.to_string()],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )
    .optional()?
    .map(|(generation, repository_id, branch, registry, namespace)| {
        Ok(RuleMark {
            generation: uint(generation)?,
            repository_id: uint(repository_id)?,
            branch,
            registry,
            namespace,
        })
    })
    .transpose()
}

fn raise_mark(
    tx: &Transaction<'_>,
    mark: Option<&RuleMark>,
    rule: &RuleIdentity<'_>,
) -> rusqlite::Result<()> {
    match mark {
        None => {
            tx.execute(
                "INSERT INTO rules (rule, generation, repository_id, branch, registry, namespace)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    rule.rule.to_string(),
                    int(rule.generation)?,
                    int(rule.repository_id)?,
                    rule.branch,
                    rule.registry,
                    rule.namespace.as_str(),
                ],
            )?;
        }
        Some(mark) if rule.generation > mark.generation => {
            tx.execute(
                "UPDATE rules SET generation = ?2, registry = ?3 WHERE rule = ?1",
                params![rule.rule.to_string(), int(rule.generation)?, rule.registry],
            )?;
        }
        Some(_) => {}
    }
    Ok(())
}

fn stored_join(tx: &Transaction<'_>, machine: MachineId) -> rusqlite::Result<Option<JoinResult>> {
    tx.query_row(
        "SELECT approval, reply, sealed_trust FROM joins WHERE machine = ?1",
        [machine.as_str()],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get(2)?,
            ))
        },
    )
    .optional()?
    .map(|(approval, reply, sealed_trust)| {
        Ok(JoinResult {
            approval: parsed(&approval)?,
            reply: parsed(&reply)?,
            sealed_trust,
        })
    })
    .transpose()
}

fn write_join(
    tx: &Transaction<'_>,
    machine: MachineId,
    result: &JoinResult,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO joins (machine, approval, reply, sealed_trust) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (machine) DO UPDATE SET
             approval = excluded.approval,
             reply = excluded.reply,
             sealed_trust = excluded.sealed_trust",
        params![
            machine.as_str(),
            json(&result.approval)?,
            json(&result.reply)?,
            result.sealed_trust
        ],
    )?;
    Ok(())
}

fn keep_keyed_draft_unapproved(tx: &Transaction<'_>, machine: MachineId) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM join_drafts WHERE machine = ?1 AND first_key IS NULL",
        [machine.as_str()],
    )?;
    tx.execute(
        "UPDATE join_drafts SET approval = NULL, adding_cli_until = NULL WHERE machine = ?1",
        [machine.as_str()],
    )?;
    Ok(())
}

fn prune_drafts(tx: &Transaction<'_>, now: Timestamp) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM join_drafts WHERE expires_at < ?1",
        [millis(now)?],
    )?;
    Ok(())
}

fn preview_state(
    tx: &Transaction<'_>,
    preview: &Namespace,
) -> rusqlite::Result<Option<PreviewState>> {
    tx.query_row(
        "SELECT state FROM previews WHERE namespace = ?1",
        [preview.as_str()],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|state| parsed(&state))
    .transpose()
}

fn set_preview_state(
    tx: &Transaction<'_>,
    preview: &Namespace,
    state: PreviewState,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO previews (namespace, state) VALUES (?1, ?2)
         ON CONFLICT (namespace) DO UPDATE SET state = excluded.state",
        params![preview.as_str(), json(&state)?],
    )?;
    Ok(())
}

fn open(path: &Path) -> io::Result<Connection> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    drop(file);
    let connection = Connection::open(path).map_err(sql)?;
    connection
        .pragma_update(None, "journal_mode", "WAL")
        // In WAL mode only FULL syncs each commit, so a commit that returned survives a
        // power cut.
        .and_then(|()| connection.pragma_update(None, "synchronous", "FULL"))
        .and_then(|()| connection.execute_batch(SCHEMA))
        .map_err(sql)?;
    Ok(connection)
}

impl ConsumptionLog {
    pub(crate) fn new(data_dir: &Path) -> Arc<Self> {
        Arc::new(Self {
            path: data_dir.join(FILE_NAME),
            connection: Mutex::new(None),
        })
    }

    fn transact<R, E>(
        &self,
        map_io: fn(io::Error) -> E,
        edit: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<Decision<R, E>>,
    ) -> Result<R, E> {
        match tokio::runtime::Handle::try_current() {
            Ok(runtime)
                if runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread =>
            {
                tokio::task::block_in_place(|| self.transact_here(map_io, edit))
            }
            _ => self.transact_here(map_io, edit),
        }
    }

    fn transact_here<R, E>(
        &self,
        map_io: fn(io::Error) -> E,
        edit: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<Decision<R, E>>,
    ) -> Result<R, E> {
        let mut guard = self
            .connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            *guard = Some(open(&self.path).map_err(map_io)?);
        }
        let connection = guard.as_mut().expect("opened above");
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)
            .map_err(map_io)?;
        match edit(&tx).map_err(sql).map_err(map_io)? {
            Commit(answer) => {
                tx.commit().map_err(sql).map_err(map_io)?;
                Ok(answer)
            }
            Refuse(error) => Err(error),
        }
    }

    fn read<R, E>(
        &self,
        map_io: fn(io::Error) -> E,
        read: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<R>,
    ) -> Result<R, E> {
        self.transact(map_io, |tx| read(tx).map(Commit))
    }

    /// The floor of `service` in `cluster`, and this Machine's floored clock at `now`.
    ///
    /// # Errors
    /// Returns `unread`'s error when the record cannot be read.
    pub(crate) fn floor<E>(
        &self,
        cluster: SealingPublicKey,
        service: &QualifiedService,
        now: Timestamp,
        unread: fn(io::Error) -> E,
    ) -> Result<(Option<Timestamp>, Timestamp), E> {
        self.read(unread, |tx| {
            Ok((
                service_floor_of(tx, &floor_key(cluster, service))?,
                floored(tx, now)?,
            ))
        })
    }

    /// Admit `signatures` for a new Container of `service` in `cluster` at `now`, as
    /// [`service_floor::admit`] decides, and keep the floor a forget among them raised,
    /// unless `admit` only checks. The floor is read and raised in one transaction, so no
    /// forget lands between them.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) fn admit_versions<K: Copy + PartialEq>(
        &self,
        cluster: SealingPublicKey,
        service: &QualifiedService,
        signatures: &[Signature<K>],
        now: Timestamp,
        admit: Admit,
    ) -> Result<Result<Vec<(K, Timestamp)>, Refused>, Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            let key = floor_key(cluster, service);
            let floor = service_floor_of(tx, &key)?;
            Ok(Commit(
                match service_floor::admit(signatures, floor, floored(tx, now)?) {
                    Ok(admitted) => {
                        if let Some(raised) = admitted.floor
                            && admitted.floor != floor
                            && admit == Admit::Record
                        {
                            set_service_floor(tx, &key, raised)?;
                        }
                        Ok(admitted.keys)
                    }
                    Err(refused) => Err(refused),
                },
            ))
        })
    }

    /// Every floor this Machine keeps in `cluster`, to seal beside its Sealing Key.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(crate) fn floors_in(&self, cluster: SealingPublicKey) -> Result<Floors, Error> {
        let prefix = format!("{cluster}/");
        self.read(Error::ApprovalRecord, |tx| {
            let mut statement = tx.prepare("SELECT place, floor FROM floors")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            let mut floors = Floors::new();
            for row in rows {
                let (key, floor) = row?;
                if let Some(service) = key.strip_prefix(&prefix).and_then(|s| s.parse().ok()) {
                    floors.insert(service, timestamp(floor)?);
                }
            }
            Ok(floors)
        })
    }

    /// Take `floors`, sealed beside `cluster`'s Sealing Key, keeping the higher of each and
    /// this Machine's own. They are written before the key, so a Machine that holds the
    /// key holds them.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) fn install_floors(
        &self,
        cluster: SealingPublicKey,
        floors: &Floors,
    ) -> Result<(), Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            for (service, &floor) in floors {
                set_service_floor(tx, &floor_key(cluster, service), floor)?;
            }
            Ok(Commit(()))
        })
    }

    /// Whether this Machine keeps a floor for any Service of any Cluster.
    ///
    /// # Errors
    /// Returns `unread`'s error when the record cannot be read.
    pub(crate) fn keeps_floors<E>(&self, unread: fn(io::Error) -> E) -> Result<bool, E> {
        self.read(unread, |tx| {
            tx.query_row("SELECT EXISTS (SELECT 1 FROM floors)", [], |row| row.get(0))
        })
    }

    /// Raise the floor of each forget's Service in `cluster` to its time, at `now`, and
    /// answer each one. A forget signed past the guard leaves its floor.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) fn raise_floors(
        &self,
        cluster: SealingPublicKey,
        forgets: &[Forget],
        now: Timestamp,
    ) -> Result<Vec<Result<Raise, Refused>>, Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            let now = floored(tx, now)?;
            let mut answers = Vec::with_capacity(forgets.len());
            for forget in forgets {
                let key = floor_key(cluster, &forget.service);
                let answer =
                    service_floor::raise(service_floor_of(tx, &key)?, forget.signed_at, now);
                if let Ok(Raise::Raised(floor)) = answer {
                    set_service_floor(tx, &key, floor)?;
                }
                answers.push(answer);
            }
            Ok(Commit(answers))
        })
    }

    /// Whether a rule deploy's hook was already made in the slot `key` names.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(in crate::machine::local_machine) fn hook_made(&self, key: &str) -> Result<bool, Error> {
        self.read(Error::ApprovalRecord, |tx| {
            tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM rule_hooks WHERE made AND slot = ?1)
                     OR EXISTS (SELECT 1 FROM registry_hooks WHERE made AND slot = ?1)",
                [key],
                |row| row.get(0),
            )
        })
    }

    /// Record that a rule deploy's hook is about to start in the slot `key` names, so no
    /// resend of that slot makes another once this one is gone. A slot no rule took is
    /// left alone.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(in crate::machine::local_machine) fn mark_hook_made(&self, key: &str) -> Result<(), Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            tx.execute(
                "UPDATE rule_hooks SET made = 1 WHERE NOT made AND slot = ?1",
                [key],
            )?;
            tx.execute(
                "UPDATE registry_hooks SET made = 1 WHERE NOT made AND slot = ?1",
                [key],
            )?;
            Ok(Commit(()))
        })
    }

    pub(crate) fn join_result(&self, machine: MachineId) -> Result<Option<JoinResult>, Error> {
        self.read(Error::JoinRecord, |tx| stored_join(tx, machine))
    }

    /// The Machines this log admitted under an approval still open at `now`, whose rows may
    /// not have reached the replica yet.
    pub(crate) fn admitted_within_window(
        &self,
        now: Timestamp,
    ) -> Result<Vec<ployz_core::authority::join::JoinAllocation>, Error> {
        self.read(Error::JoinRecord, |tx| {
            let mut statement = tx.prepare("SELECT approval, reply FROM joins")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut admitted = Vec::new();
            for row in rows {
                let (approval, reply) = row?;
                if !matches!(parsed::<JoinReply>(&reply)?, JoinReply::Register(_)) {
                    continue;
                }
                let approval: Signed<JoinApproval> = parsed(&approval)?;
                if let Ok(body) = approval.open()
                    && body.expires_at >= now
                {
                    admitted.push(body.machine);
                }
            }
            Ok(admitted)
        })
    }

    #[cfg(test)]
    pub(crate) fn require_unused_join(&self, machine: MachineId) -> Result<(), Error> {
        match self.join_result(machine)? {
            Some(_) => Err(Error::JoinConsumed(machine)),
            None => Ok(()),
        }
    }

    pub(crate) fn consume_join(&self, result: JoinResult, now: Timestamp) -> Result<(), Error> {
        self.transact(Error::JoinRecord, |tx| {
            let at = floored(tx, now)?;
            let machine = match result.approval.open() {
                Ok(approval) => approval.machine.id,
                Err(refusal) => return Ok(Refuse(Error::JoinRefused(refusal))),
            };
            if stored_join(tx, machine)?.is_some() {
                return Ok(Refuse(Error::JoinConsumed(machine)));
            }
            keep_floor(tx, at)?;
            if let Err(refusal) = ployz_core::authority::join::windows(&result.approval, at) {
                return Ok(Commit(Err(Error::JoinRefused(refusal))));
            }
            write_join(tx, machine, &result)?;
            keep_keyed_draft_unapproved(tx, machine)?;
            prune_drafts(tx, now)?;
            Ok(Commit(Ok(())))
        })?
    }

    /// Drop the stored answer to `machine`'s join when another approval than `fresh` made
    /// it, so `fresh` admits the joiner instead. Only a joiner that refused the stored
    /// answer and never confirmed it gets a fresh approval, so nothing it holds is lost.
    ///
    /// # Errors
    /// Returns [`Error::JoinRecord`] when the record cannot be read or written.
    pub(crate) fn release_join(
        &self,
        machine: MachineId,
        fresh: &Signed<JoinApproval>,
        verified_at: Timestamp,
    ) -> Result<(), Error> {
        self.transact(Error::JoinRecord, |tx| {
            if stored_join(tx, machine)?.is_some_and(|stored| &stored.approval != fresh) {
                keep_floor(tx, verified_at)?;
                tx.execute("DELETE FROM joins WHERE machine = ?1", [machine.as_str()])?;
            }
            Ok(Commit(()))
        })
    }

    /// Replace the stored answer to a join already consumed with `result`, for the same
    /// approval: a capsule sealed again for a joiner that now opens more of it.
    ///
    /// # Errors
    /// Returns [`Error::JoinRecord`] when the record cannot be read or written, and
    /// [`Error::JoinConsumed`] when the stored answer is for another approval.
    pub(crate) fn replace_join_result(&self, result: JoinResult) -> Result<(), Error> {
        self.transact(Error::JoinRecord, |tx| {
            let machine = match result.approval.open() {
                Ok(approval) => approval.machine.id,
                Err(refusal) => return Ok(Refuse(Error::JoinRefused(refusal))),
            };
            match stored_join(tx, machine)? {
                Some(stored) if stored.approval == result.approval => {
                    write_join(tx, machine, &result)?;
                    Ok(Commit(()))
                }
                _ => Ok(Refuse(Error::JoinConsumed(machine))),
            }
        })
    }

    pub(crate) fn join_draft(&self, machine: MachineId) -> Result<Option<JoinDraft>, Error> {
        self.read(Error::JoinRecord, |tx| {
            tx.query_row(
                "SELECT body, approval, first_key FROM join_drafts WHERE machine = ?1",
                [machine.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?
            .map(|(body, approval, first_key)| {
                Ok(JoinDraft {
                    body: parsed(&body)?,
                    approval: approval.as_deref().map(parsed).transpose()?,
                    first_key: first_key.as_deref().map(parsed).transpose()?,
                })
            })
            .transpose()
        })
    }

    pub(crate) fn unapproved_joins(&self, now: Timestamp) -> Result<Vec<Unapproved>, Error> {
        self.read(Error::JoinRecord, |tx| {
            let mut statement = tx.prepare(
                "SELECT d.body, d.first_key, j.approval, j.reply, j.sealed_trust, d.adding_cli_until
                 FROM join_drafts d LEFT JOIN joins j ON j.machine = d.machine
                 WHERE d.approval IS NULL AND d.expires_at >= ?1
                 ORDER BY d.machine",
            )?;
            let rows = statement.query_map([millis(now)?], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<bool>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                ))
            })?;
            let mut unapproved = Vec::new();
            for row in rows {
                let (body, first_key, approval, reply, sealed_trust, adding_cli_until) = row?;
                let stored = match (approval, reply, sealed_trust) {
                    (Some(approval), Some(reply), Some(sealed_trust)) => Some(JoinResult {
                        approval: parsed(&approval)?,
                        reply: parsed(&reply)?,
                        sealed_trust,
                    }),
                    _ => None,
                };
                unapproved.push(Unapproved {
                    body: parsed(&body)?,
                    first_key: first_key.as_deref().map(parsed).transpose()?,
                    adding_cli_until: adding_cli_until.map(timestamp).transpose()?,
                    stored,
                });
            }
            Ok(unapproved)
        })
    }

    pub(crate) fn draft_join(
        &self,
        body: &JoinApproval,
        first_key: Option<FirstKeyHint>,
        adding_cli_until: Option<Timestamp>,
    ) -> Result<(), Error> {
        self.transact(Error::JoinRecord, |tx| {
            prune_drafts(tx, body.issued_at)?;
            tx.execute(
                "INSERT INTO join_drafts
                     (machine, body, approval, first_key, adding_cli_until, expires_at)
                 VALUES (?1, ?2, NULL, ?3, ?4, ?5)
                 ON CONFLICT (machine) DO UPDATE SET
                     body = excluded.body,
                     approval = NULL,
                     first_key = excluded.first_key,
                     adding_cli_until = excluded.adding_cli_until,
                     expires_at = excluded.expires_at",
                params![
                    body.machine.id.as_str(),
                    json(body)?,
                    first_key.as_ref().map(json).transpose()?,
                    adding_cli_until.map(millis).transpose()?,
                    millis(body.expires_at)?,
                ],
            )?;
            Ok(Commit(()))
        })
    }

    pub(crate) fn approve_join(
        &self,
        body: &JoinApproval,
        approval: &Signed<JoinApproval>,
        verified_at: Timestamp,
    ) -> Result<(), Error> {
        self.transact(Error::JoinRecord, |tx| {
            keep_floor(tx, verified_at)?;
            tx.execute(
                "INSERT INTO join_drafts (machine, body, approval, first_key, expires_at)
                 VALUES (?1, ?2, ?3, NULL, ?4)
                 ON CONFLICT (machine) DO UPDATE SET
                     body = excluded.body,
                     approval = excluded.approval,
                     expires_at = excluded.expires_at",
                params![
                    body.machine.id.as_str(),
                    json(body)?,
                    json(approval)?,
                    millis(body.expires_at)?,
                ],
            )?;
            prune_drafts(tx, Timestamp::now())?;
            Ok(Commit(()))
        })
    }

    pub(crate) fn settle_join(
        &self,
        machine: MachineId,
        verified_at: Timestamp,
    ) -> Result<(), Error> {
        self.transact(Error::JoinRecord, |tx| {
            keep_floor(tx, verified_at)?;
            tx.execute(
                "DELETE FROM join_drafts WHERE machine = ?1",
                [machine.as_str()],
            )?;
            prune_drafts(tx, Timestamp::now())?;
            Ok(Commit(()))
        })
    }

    /// Take `copy`, a Copy step verified at the floored clock. A step taken before is taken
    /// again whatever its window, so a resend finishes the copy it started; a step not taken
    /// yet is taken only while its window holds.
    ///
    /// # Errors
    /// Returns [`Error::CopyRefused`] for a step past its window that was never taken, or
    /// for another step at the same place, and [`Error::ApprovalRecord`] when the record
    /// cannot be read or written.
    pub(crate) fn take_copy(&self, copy: &CopyVerified) -> Result<(), Error> {
        let key = copy_key(copy.step.proposal);
        self.transact(Error::ApprovalRecord, |tx| {
            let digest = json(&copy.digest)?;
            let taken: Option<String> = tx
                .query_row(
                    "SELECT digest FROM copies WHERE place = ?1",
                    [&key],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(match taken {
                Some(taken) if taken == digest => Commit(()),
                Some(_) => Refuse(Error::CopyRefused(AuthorityRefusal::Mismatch {
                    field: MismatchField::Step,
                })),
                None if copy.window == CopyWindow::Closed => {
                    Refuse(Error::CopyRefused(AuthorityRefusal::Expired))
                }
                None => {
                    tx.execute(
                        "INSERT INTO copies (place, digest) VALUES (?1, ?2)",
                        params![key, digest],
                    )?;
                    Commit(())
                }
            })
        })
    }

    /// This Machine's clock for a one-shot window: `now`, raised to the highest time this
    /// log has taken, which it keeps.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) fn observed_now(&self, now: Timestamp) -> Result<Timestamp, Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            let floored = floored(tx, now)?;
            keep_floor(tx, floored)?;
            Ok(Commit(floored))
        })
    }

    pub(crate) fn pass_or_keep_refusal<T>(
        &self,
        now: Timestamp,
        check: impl FnOnce(Timestamp) -> Result<T, AuthorityRefusal>,
    ) -> Result<Result<(T, Timestamp), AuthorityRefusal>, Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            let now = floored(tx, now)?;
            let answer = check(now);
            if answer.is_err() {
                keep_floor(tx, now)?;
            }
            Ok(Commit(answer.map(|checked| (checked, now))))
        })
    }

    /// Spend the GitHub token `jti`, valid until `expires_at`, on a grant under `rule` for
    /// the Service whose floor [`floor_key`] names `floor`. Refuses a token already spent,
    /// a generation lower than the highest this Machine has seen of the rule, a generation
    /// that moves the rule to another repository, branch or Namespace, and a rule the
    /// floor refuses. Raises the rule's mark. Written before the grant is minted, so a
    /// crash after it costs the builder a new token, never a second grant.
    pub(crate) fn consume_rule_proof(
        &self,
        rule: &AutoDeployRule,
        floor: &str,
        refused: impl FnOnce(AuthorityRefusal) -> Error,
        jti: &str,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<(), Error> {
        let identity = rule.identity();
        self.transact(Error::ApprovalRecord, |tx| {
            let now = floored(tx, now)?;
            let mark = rule_mark(tx, identity.rule)?;
            if let Err(refusal) = check_mark(mark.as_ref(), &identity) {
                return Ok(Refuse(refused(refusal)));
            }
            // Read after GitHub answered, so a forget acknowledged during that wait
            // refuses the grant.
            if let Err(below) =
                service_floor::admits(rule.issued_at, service_floor_of(tx, floor)?, now)
            {
                return Ok(Refuse(refused(super::admission::floor_refusal(below))));
            }
            let spent = hex::encode(Sha256::digest(jti.as_bytes()));
            let replayed: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM proofs WHERE spent = ?1)",
                [&spent],
                |row| row.get(0),
            )?;
            if replayed {
                return Ok(Refuse(refused(AuthorityRefusal::ProofReplayed)));
            }
            keep_floor(tx, now)?;
            tx.execute(
                "DELETE FROM proofs WHERE expires_at < ?1",
                [millis(now)? - int(ployz_core::authority::validity::CLOCK_SKEW_MILLIS)?],
            )?;
            tx.execute(
                "INSERT INTO proofs (spent, expires_at) VALUES (?1, ?2)",
                params![spent, millis(expires_at)?],
            )?;
            raise_mark(tx, mark.as_ref(), &identity)?;
            Ok(Commit(()))
        })
    }

    /// Record that a validly signed `rule` exists, ended or not, before anything else
    /// decides on it: no generation below it is admitted again. Refuses, through
    /// `refused`, a generation lower than the mark, or one that moves the rule to another
    /// repository, branch or Namespace. Writes only when the mark rises and `admit`
    /// records.
    pub(crate) fn mark_rule(
        &self,
        rule: &AutoDeployRule,
        admit: Admit,
        refused: impl FnOnce(AuthorityRefusal) -> Error,
    ) -> Result<(), Error> {
        let rule = rule.identity();
        self.transact(Error::ApprovalRecord, |tx| {
            let mark = rule_mark(tx, rule.rule)?;
            if let Err(refusal) = check_mark(mark.as_ref(), &rule) {
                return Ok(Refuse(refused(refusal)));
            }
            if admit == Admit::Record {
                raise_mark(tx, mark.as_ref(), &rule)?;
            }
            Ok(Commit(()))
        })
    }

    /// The newest generation of `rule` this Machine has seen, ended or not, and `None`
    /// when it has seen none.
    pub(crate) fn rule_generation<E>(
        &self,
        rule: RuleId,
        map_io: fn(io::Error) -> E,
    ) -> Result<Option<u64>, E> {
        self.read(map_io, |tx| {
            Ok(rule_mark(tx, rule)?.map(|mark| mark.generation))
        })
    }

    /// Open `preview` for a Container about to be created in it, or data about to arrive
    /// into it, refusing one whose Close began.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) fn open_preview(
        &self,
        preview: &Namespace,
    ) -> Result<Result<(), PreviewRefusal>, Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            Ok(Commit(match preview_state(tx, preview)? {
                Some(PreviewState::Open) => Ok(()),
                Some(PreviewState::Closing | PreviewState::Closed) => Err(closed(preview)),
                None => {
                    set_preview_state(tx, preview, PreviewState::Open)?;
                    Ok(())
                }
            }))
        })
    }

    /// Refuse a start of, or data arriving into, `preview` once its Close began. A
    /// Namespace this Machine never opened passes: what creates or lands in it opens it,
    /// or refuses.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(crate) fn preview_runs(
        &self,
        preview: &Namespace,
    ) -> Result<Result<(), PreviewRefusal>, Error> {
        self.read(Error::ApprovalRecord, |tx| {
            Ok(match preview_state(tx, preview)? {
                Some(PreviewState::Closing | PreviewState::Closed) => Err(closed(preview)),
                Some(PreviewState::Open) | None => Ok(()),
            })
        })
    }

    /// Begin closing `preview`, written before anything of it is removed. Refuses a
    /// preview this Machine never opened, which leaves nothing here.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) fn begin_close(
        &self,
        preview: &Namespace,
    ) -> Result<Result<(), PreviewRefusal>, Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            Ok(Commit(match preview_state(tx, preview)? {
                None => Err(PreviewRefusal::NeverOpened {
                    namespace: preview.clone(),
                }),
                Some(PreviewState::Closing | PreviewState::Closed) => Ok(()),
                Some(PreviewState::Open) => {
                    set_preview_state(tx, preview, PreviewState::Closing)?;
                    Ok(())
                }
            }))
        })
    }

    /// Mark `preview` closed once its sweep finished, and drop the hook record each of its
    /// Services kept, which no later push reads.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) fn finish_close(&self, preview: &Namespace) -> Result<(), Error> {
        let infix = format!("/{preview}/");
        self.transact(Error::ApprovalRecord, |tx| {
            set_preview_state(tx, preview, PreviewState::Closed)?;
            tx.execute(
                "DELETE FROM rule_hooks WHERE instr(place, ?1) > 0",
                [&infix],
            )?;
            Ok(Commit(()))
        })
    }

    /// Every preview in `state`: Closing ones a daemon start resumes, and Open ones Cloud
    /// checks against what it holds open.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(crate) fn previews(&self, state: PreviewState) -> Result<Vec<Namespace>, Error> {
        self.read(Error::ApprovalRecord, |tx| {
            let mut statement =
                tx.prepare("SELECT namespace FROM previews WHERE state = ?1 ORDER BY namespace")?;
            let rows = statement.query_map([json(&state)?], |row| row.get::<_, String>(0))?;
            let mut previews = Vec::new();
            for row in rows {
                let name = row?;
                previews.push(Namespace::parse(&name).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?);
            }
            Ok(previews)
        })
    }

    /// Take the hook place of `claim`'s push under `place`, a rule and for a preview rule
    /// the preview, for the slot named `slot`, refusing one taken for another slot. A
    /// request resent for the same slot passes: the Machine adopts the hook that ran. A
    /// later push of the Service replaces the entry, so a push runs its hook once in each
    /// place; a force push back to an earlier commit can run that commit's hook again.
    pub(crate) fn consume_rule_hook(
        &self,
        place: (RuleId, Option<&ployz_core::Namespace>),
        claim: &BuildClaim,
        slot: &ployz_core::CreationKey,
        refused: impl FnOnce(AuthorityRefusal) -> Error,
    ) -> Result<(), Error> {
        let key = rule_service_key(place, &claim.service);
        self.transact(Error::ApprovalRecord, |tx| {
            let commit = json(&claim.commit)?;
            let generation = int(claim.generation)?;
            let taken: Option<(i64, String, String)> = tx
                .query_row(
                    "SELECT generation, commit_sha, slot FROM rule_hooks WHERE place = ?1",
                    [&key],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if let Some((taken_generation, taken_commit, taken_slot)) = taken
                && taken_generation == generation
                && taken_commit == commit
            {
                if taken_slot == slot.as_str() {
                    return Ok(Commit(()));
                }
                return Ok(Refuse(refused(AuthorityRefusal::Mismatch {
                    field: MismatchField::HookRun,
                })));
            }
            tx.execute(
                "INSERT INTO rule_hooks (place, generation, commit_sha, slot, made)
                 VALUES (?1, ?2, ?3, ?4, 0)
                 ON CONFLICT (place) DO UPDATE SET
                     generation = excluded.generation,
                     commit_sha = excluded.commit_sha,
                     slot = excluded.slot,
                     made = 0",
                params![key, generation, commit, slot.as_str()],
            )?;
            Ok(Commit(()))
        })
    }

    /// Take the hook place of `service`'s image `pin` under `rule` at `generation` for the
    /// slot named `slot`, refusing one taken for another slot. The place is the rule, the
    /// generation, the Service, the repository and the digest, so each Service runs its
    /// own hook once for an image, and once again only under a newer approval. A request
    /// resent for the same slot passes, as [`Self::consume_rule_hook`] lets one.
    pub(crate) fn consume_registry_hook(
        &self,
        (rule, generation): (RuleId, u64),
        service: &ServiceName,
        pin: &ployz_core::authority::RegistryPin,
        slot: &ployz_core::CreationKey,
        refused: impl FnOnce(AuthorityRefusal) -> Error,
    ) -> Result<(), Error> {
        let image = pin.reference();
        let place = rule_service_key((rule, None), service);
        let superseded = AuthorityRefusal::Mismatch {
            field: MismatchField::Generation,
        };
        self.transact(Error::ApprovalRecord, |tx| {
            // A newer approval landed after this one was admitted, for this Service's
            // hooks or any of the rule's.
            if rule_mark(tx, rule)?.is_some_and(|mark| mark.generation > generation) {
                return Ok(Refuse(refused(superseded)));
            }
            let held: Option<i64> = tx.query_row(
                "SELECT max(generation) FROM registry_hooks WHERE place = ?1",
                [&place],
                |row| row.get(0),
            )?;
            let held = held.map(uint).transpose()?;
            if held.is_some_and(|held| held > generation) {
                return Ok(Refuse(refused(superseded)));
            }
            if held.is_some_and(|held| held < generation) {
                tx.execute("DELETE FROM registry_hooks WHERE place = ?1", [&place])?;
            }
            let taken: Option<String> = tx
                .query_row(
                    "SELECT slot FROM registry_hooks WHERE place = ?1 AND image = ?2",
                    params![place, image],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(taken) = taken {
                return Ok(if taken == slot.as_str() {
                    Commit(())
                } else {
                    Refuse(refused(AuthorityRefusal::Mismatch {
                        field: MismatchField::HookRun,
                    }))
                });
            }
            tx.execute(
                "DELETE FROM registry_hooks WHERE rowid IN (
                     SELECT rowid FROM registry_hooks WHERE place = ?1
                     ORDER BY rowid DESC LIMIT -1 OFFSET ?2
                 )",
                params![place, REGISTRY_HOOKS_KEPT - 1],
            )?;
            tx.execute(
                "INSERT INTO registry_hooks (place, generation, image, slot, made)
                 VALUES (?1, ?2, ?3, ?4, 0)",
                params![place, int(generation)?, image, slot.as_str()],
            )?;
            Ok(Commit(()))
        })
    }
}

fn closed(preview: &Namespace) -> PreviewRefusal {
    PreviewRefusal::Closed {
        namespace: preview.clone(),
    }
}

#[cfg(test)]
mod tests;
