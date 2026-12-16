use ployz_core::authority::MismatchField;
use std::{
    io,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use ployz_core::{
    DeviceCode, MachineId, Namespace, PreviewRefusal, QualifiedService, SealingPublicKey,
    ServiceName,
    authority::{
        AuthorityRefusal, AutoDeployRule, BuildClaim, CopyVerified, CopyWindow, GrantDigest,
        JoinApproval, ProposalRef, ReceiptProof, Receipted, RuleId, RuleIdentity, SessionAdmission,
        SessionClock, SessionWitness, Signed, Timestamp, UnixSeconds, validity, version::Forget,
    },
    first_key::FirstKeyHint,
};
use ployz_decide::{
    rule_mark::Mark,
    service_floor::{self, Raise, Refused, Signature},
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::sealing_key::Floors;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tokio::sync::{
    mpsc::{self, error::TrySendError},
    oneshot,
};

use super::{Admit, Error, admission::floor_refusal, session_end::Issuer};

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
    sealed_trust INTEGER NOT NULL,
    settled INTEGER NOT NULL DEFAULT 0 CHECK (settled IN (0, 1))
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
CREATE TABLE IF NOT EXISTS rule_ends (
    rule TEXT PRIMARY KEY,
    generation INTEGER NOT NULL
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
CREATE TABLE IF NOT EXISTS confirmations (
    digest TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS previews (
    namespace TEXT PRIMARY KEY,
    state TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ended_sessions (
    grant_digest TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS session_witnesses (
    grant_digest TEXT NOT NULL,
    signed TEXT NOT NULL,
    at INTEGER NOT NULL,
    receipt TEXT NOT NULL,
    PRIMARY KEY (grant_digest, signed)
);
CREATE TABLE IF NOT EXISTS session_admissions (
    grant_digest TEXT NOT NULL,
    version TEXT NOT NULL,
    at INTEGER NOT NULL,
    receipt TEXT NOT NULL,
    PRIMARY KEY (grant_digest, version)
);
CREATE TABLE IF NOT EXISTS holder_declarations (
    holder TEXT NOT NULL,
    sealing_key TEXT NOT NULL,
    issued_at INTEGER NOT NULL,
    PRIMARY KEY (holder, sealing_key)
);
";

const MAX_WAITING_OPERATIONS: usize = 255;

type Job = Box<dyn FnOnce(&mut Log) + Send>;

pub struct ConsumptionLog {
    lane: Mutex<Option<mpsc::Sender<Job>>>,
    writer: Mutex<Option<thread::JoinHandle<()>>>,
}

struct Log {
    path: PathBuf,
    connection: Option<Connection>,
}

#[derive(Clone, Copy, Debug, thiserror::Error, Eq, PartialEq)]
pub enum LogUnavailable {
    #[error("this Server's record of consumed approvals has too many operations waiting")]
    Busy,
    #[error("this Server's record of consumed approvals is closed")]
    Closed,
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
    at: Mark,
    /// GitHub's repository ID, or 0 for a registry rule.
    repository_id: u64,
    /// The GitHub branch, or empty for a registry rule.
    branch: String,
    /// A registry rule's `host/repository`; absent for a GitHub rule.
    registry: Option<String>,
    namespace: String,
}

impl RuleMark {
    fn of(rule: &RuleIdentity<'_>) -> Self {
        Self {
            at: Mark {
                generation: rule.generation,
                ended: rule.ended,
            },
            repository_id: rule.repository_id,
            branch: rule.branch.to_owned(),
            registry: rule.registry.clone(),
            namespace: rule.namespace.as_str().to_owned(),
        }
    }
}

fn check_mark(kept: Option<&RuleMark>, proposed: &RuleMark) -> Result<(), AuthorityRefusal> {
    let refused = |field| Err(AuthorityRefusal::Mismatch { field });
    let Some(kept) = kept else {
        return Ok(());
    };
    if kept.at.supersedes(proposed.at) {
        return refused(MismatchField::Generation);
    }
    if proposed.repository_id != kept.repository_id {
        return refused(MismatchField::Repository);
    }
    if proposed.branch != kept.branch {
        return refused(MismatchField::Branch);
    }
    if proposed.registry != kept.registry && !switched_registry(kept, proposed) {
        return refused(MismatchField::Repository);
    }
    if proposed.namespace != kept.namespace {
        return refused(MismatchField::Namespace);
    }
    Ok(())
}

fn switched_registry(kept: &RuleMark, proposed: &RuleMark) -> bool {
    (proposed.at.generation > kept.at.generation || proposed.at.ended)
        && proposed.registry.is_some()
        && kept.registry.is_some()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct JoinResult {
    pub approval: Signed<ployz_core::authority::JoinApproval>,
    pub reply: JoinReply,
    pub sealed_trust: bool,
}

pub(crate) struct JoinReceipt {
    pub approval: Signed<JoinApproval>,
    pub reply: JoinReply,
    pub settled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", content = "result", rename_all = "snake_case")]
pub(crate) enum JoinReply {
    Register(Box<StoredRegistration>),
    Share(ployz_core::SealedSealingKey),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct StoredRegistration {
    pub first_key: Option<FirstKeyHint>,
    pub assigned_machine: ployz_core::Machine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealing_key: Option<ployz_core::SealedSealingKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<ployz_core::DeviceKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<ployz_core::authority::Grant>,
}

impl From<StoredRegistration> for ployz_core::Registered {
    fn from(stored: StoredRegistration) -> Self {
        Self {
            assigned_machine: stored.assigned_machine,
            sealing_key: stored.sealing_key,
            devices: stored.devices,
            grants: stored.grants,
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
    pub stored: Option<JoinReceipt>,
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

fn session_clock(
    tx: &Transaction<'_>,
    cluster: SealingPublicKey,
    read: Timestamp,
) -> rusqlite::Result<SessionClock> {
    let now = floored(tx, read)?;
    keep_floor(tx, now)?;
    tx.execute(
        "DELETE FROM ended_sessions WHERE expires_at < ?1",
        [millis(now)?],
    )?;
    let mut statement = tx.prepare("SELECT grant_digest FROM ended_sessions")?;
    let ended = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .map(|digest| parsed(&digest?))
        .collect::<rusqlite::Result<_>>()?;
    Ok(SessionClock {
        cluster,
        now,
        ended,
        receipts: None,
    })
}

fn kept_receipt(
    tx: &Transaction<'_>,
    query: &str,
    grant: &GrantDigest,
    subject: &str,
) -> rusqlite::Result<Option<(Timestamp, ReceiptProof)>> {
    tx.query_row(query, params![json(grant)?, subject], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })
    .optional()?
    .map(|(at, receipt)| Ok((timestamp(at)?, parsed(&receipt)?)))
    .transpose()
}

const KEPT_WITNESS: &str =
    "SELECT at, receipt FROM session_witnesses WHERE grant_digest = ?1 AND signed = ?2";
const KEPT_ADMISSION: &str =
    "SELECT at, receipt FROM session_admissions WHERE grant_digest = ?1 AND version = ?2";

/// A session signature a version admission rests on, checked again when it commits.
pub(crate) struct SessionAdmit {
    /// Where it sits among the admission's signatures.
    pub index: usize,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    /// The witness and version it would receipt.
    pub witness: SessionWitness,
    pub version: ployz_core::authority::VersionBodyDigest,
    /// Whether a receipt it carries, checked against this Server's Members, holds for it.
    pub receipted: bool,
}

impl SessionAdmit {
    fn live(&self, ended: &[GrantDigest], now: Timestamp) -> bool {
        !ended.contains(&self.witness.grant)
            && validity::verify_strict(self.issued_at, self.expires_at, now).is_ok()
    }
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
        "SELECT r.generation, r.repository_id, r.branch, r.registry, r.namespace, e.rule IS NOT NULL
         FROM rules r LEFT JOIN rule_ends e ON e.rule = r.rule AND e.generation = r.generation
         WHERE r.rule = ?1",
        [rule.to_string()],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        },
    )
    .optional()?
    .map(|(generation, repository_id, branch, registry, namespace, ended)| {
        Ok(RuleMark {
            at: Mark {
                generation: uint(generation)?,
                ended,
            },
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
    id: RuleId,
    mark: Option<&RuleMark>,
    rule: &RuleMark,
) -> rusqlite::Result<()> {
    match mark {
        None => {
            tx.execute(
                "INSERT INTO rules (rule, generation, repository_id, branch, registry, namespace)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id.to_string(),
                    int(rule.at.generation)?,
                    int(rule.repository_id)?,
                    rule.branch,
                    rule.registry,
                    rule.namespace,
                ],
            )?;
        }
        Some(mark) if rule.at.generation > mark.at.generation => {
            tx.execute(
                "UPDATE rules SET generation = ?2, registry = ?3 WHERE rule = ?1",
                params![id.to_string(), int(rule.at.generation)?, rule.registry],
            )?;
        }
        Some(_) => {}
    }
    if rule.at.ended {
        tx.execute(
            "INSERT INTO rule_ends (rule, generation) VALUES (?1, ?2)
             ON CONFLICT (rule) DO UPDATE SET generation = excluded.generation
             WHERE excluded.generation > generation",
            params![id.to_string(), int(rule.at.generation)?],
        )?;
    }
    Ok(())
}

fn stored_join(tx: &Transaction<'_>, machine: MachineId) -> rusqlite::Result<Option<JoinReceipt>> {
    tx.query_row(
        "SELECT approval, reply, settled FROM joins WHERE machine = ?1",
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
    .map(|(approval, reply, settled)| {
        Ok(JoinReceipt {
            approval: parsed(&approval)?,
            reply: parsed(&reply)?,
            settled,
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
        "INSERT INTO joins (machine, approval, reply, sealed_trust) VALUES (?1, ?2, ?3, ?4)",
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

impl Log {
    fn transact<R, E>(
        &mut self,
        map_io: fn(io::Error) -> E,
        edit: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<Decision<R, E>>,
    ) -> Result<R, E> {
        self.begin(TransactionBehavior::Immediate, map_io, edit)
    }

    fn begin<R, E>(
        &mut self,
        behavior: TransactionBehavior,
        map_io: fn(io::Error) -> E,
        edit: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<Decision<R, E>>,
    ) -> Result<R, E> {
        if self.connection.is_none() {
            self.connection = Some(open(&self.path).map_err(map_io)?);
        }
        let connection = self.connection.as_mut().expect("opened above");
        let tx = connection
            .transaction_with_behavior(behavior)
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
        &mut self,
        map_io: fn(io::Error) -> E,
        read: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<R>,
    ) -> Result<R, E> {
        self.begin(TransactionBehavior::Deferred, map_io, |tx| {
            read(tx).map(Commit)
        })
    }

    fn observed_now(&mut self, now: Timestamp) -> Result<Timestamp, Error> {
        self.transact(Error::ApprovalRecord, |tx| {
            let floored = floored(tx, now)?;
            keep_floor(tx, floored)?;
            Ok(Commit(floored))
        })
    }
}

impl ConsumptionLog {
    pub fn spawn(data_dir: &Path) -> io::Result<Arc<Self>> {
        let (lane, mut jobs) = mpsc::channel::<Job>(MAX_WAITING_OPERATIONS);
        let mut log = Log {
            path: data_dir.join(FILE_NAME),
            connection: None,
        };
        let writer = thread::Builder::new()
            .name("ployzd-consumption-log".into())
            .spawn(move || {
                while let Some(job) = jobs.blocking_recv() {
                    if catch_unwind(AssertUnwindSafe(|| job(&mut log))).is_err() {
                        tracing::error!(
                            "an operation on the record of consumed approvals panicked; refusing further operations"
                        );
                        return;
                    }
                }
            })?;
        Ok(Arc::new(Self {
            lane: Mutex::new(Some(lane)),
            writer: Mutex::new(Some(writer)),
        }))
    }

    pub fn close(&self) {
        drop(
            self.lane
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let writer = self
            .writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(writer) = writer {
            let _ = writer.join();
        }
    }

    fn submit_detached<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Log) -> R + Send + 'static,
    ) -> Result<oneshot::Receiver<R>, LogUnavailable> {
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |log| {
            let _ = reply.send(job(log));
        });
        let sent = match &*self.lane.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(lane) => lane.try_send(job),
            None => return Err(LogUnavailable::Closed),
        };
        sent.map_err(|refused| match refused {
            TrySendError::Full(_) => LogUnavailable::Busy,
            TrySendError::Closed(_) => LogUnavailable::Closed,
        })?;
        Ok(answer)
    }

    async fn run<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Log) -> R + Send + 'static,
    ) -> Result<R, LogUnavailable> {
        let answer = self.submit_detached(job)?;
        answer.await.map_err(|_| LogUnavailable::Closed)
    }

    /// The floor of `service` in `cluster`, and this Machine's floored clock at `now`.
    ///
    /// # Errors
    /// Returns `unread`'s error when the record cannot be read.
    pub(crate) async fn floor<E: From<LogUnavailable> + Send + 'static>(
        &self,
        cluster: SealingPublicKey,
        service: &QualifiedService,
        now: Timestamp,
        unread: fn(io::Error) -> E,
    ) -> Result<(Option<Timestamp>, Timestamp), E> {
        let key = floor_key(cluster, service);
        self.run(move |log| {
            log.read(unread, |tx| {
                Ok((service_floor_of(tx, &key)?, floored(tx, now)?))
            })
        })
        .await?
    }

    /// Admit `signatures` for a new Container of `service` in `cluster` at `now`, as
    /// [`service_floor::admit`] decides, and keep the floor a forget among them raised,
    /// unless `admit` only checks. The floor is read and raised in one transaction, so no
    /// forget lands between them. Each of `sessions` is checked again in that transaction:
    /// one whose session ended or lapsed since it was verified stands only by its receipt.
    /// A recorded admission keeps `issuer`'s receipt for each session still live then, and
    /// a resend keeps the first.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) async fn admit_versions<K: Copy + PartialEq + Send + 'static>(
        &self,
        cluster: SealingPublicKey,
        service: &QualifiedService,
        (signatures, sessions): (Vec<Signature<K>>, Vec<SessionAdmit>),
        now: Timestamp,
        (admit, issuer): (Admit, Option<Issuer>),
    ) -> Result<Result<Vec<(K, Timestamp)>, AuthorityRefusal>, Error> {
        let key = floor_key(cluster, service);
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                let clock = session_clock(tx, cluster, now)?;
                let lapsed: Vec<usize> = sessions
                    .iter()
                    .filter(|held| !held.receipted && !held.live(&clock.ended, clock.now))
                    .map(|held| held.index)
                    .collect();
                let standing: Vec<_> = signatures
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| !lapsed.contains(index))
                    .map(|(_, signature)| *signature)
                    .collect();
                if standing.is_empty() {
                    let ended = sessions
                        .iter()
                        .any(|held| clock.ended.contains(&held.witness.grant));
                    return Ok(Commit(Err(if ended {
                        AuthorityRefusal::SessionEnded
                    } else {
                        AuthorityRefusal::Expired
                    })));
                }
                let floor = service_floor_of(tx, &key)?;
                let admitted = match service_floor::admit(&standing, floor, clock.now) {
                    Ok(admitted) => admitted,
                    Err(refused) => return Ok(Commit(Err(floor_refusal(refused)))),
                };
                if admit == Admit::Record {
                    if let Some(raised) = admitted.floor
                        && admitted.floor != floor
                    {
                        set_service_floor(tx, &key, raised)?;
                    }
                    let live = sessions
                        .iter()
                        .filter(|held| held.live(&clock.ended, clock.now));
                    for held in live {
                        let Some(receipt) = issuer.as_ref().and_then(|issuer| {
                            issuer.issue(
                                Receipted::Admission {
                                    witness: held.witness,
                                    version: held.version,
                                },
                                clock.now,
                            )
                        }) else {
                            continue;
                        };
                        tx.execute(
                            "INSERT INTO session_admissions (grant_digest, version, at, receipt)
                             VALUES (?1, ?2, ?3, ?4)
                             ON CONFLICT (grant_digest, version) DO NOTHING",
                            params![
                                json(&held.witness.grant)?,
                                held.version.to_string(),
                                millis(clock.now)?,
                                json(&receipt)?
                            ],
                        )?;
                    }
                }
                Ok(Commit(Ok(admitted.keys)))
            })
        })
        .await?
    }

    /// Every floor this Machine keeps in `cluster`, to seal beside its Sealing Key.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(crate) async fn floors_in(&self, cluster: SealingPublicKey) -> Result<Floors, Error> {
        let prefix = format!("{cluster}/");
        self.run(move |log| {
            log.read(Error::ApprovalRecord, |tx| {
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
        })
        .await?
    }

    /// Take `floors`, sealed beside `cluster`'s Sealing Key, keeping the higher of each and
    /// this Machine's own. They are written before the key, so a Machine that holds the
    /// key holds them.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) async fn install_floors(
        &self,
        cluster: SealingPublicKey,
        floors: Floors,
    ) -> Result<(), Error> {
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                for (service, &floor) in &floors {
                    set_service_floor(tx, &floor_key(cluster, service), floor)?;
                }
                Ok(Commit(()))
            })
        })
        .await?
    }

    /// Whether this Machine keeps a floor for any Service of any Cluster.
    ///
    /// # Errors
    /// Returns `unread`'s error when the record cannot be read.
    pub(crate) async fn keeps_floors<E: From<LogUnavailable> + Send + 'static>(
        &self,
        unread: fn(io::Error) -> E,
    ) -> Result<bool, E> {
        self.run(move |log| {
            log.read(unread, |tx| {
                tx.query_row("SELECT EXISTS (SELECT 1 FROM floors)", [], |row| row.get(0))
            })
        })
        .await?
    }

    /// Raise the floor of each forget's Service in `cluster` to its time, at `now`, and
    /// answer each one. A forget signed past the guard leaves its floor.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) async fn raise_floors(
        &self,
        cluster: SealingPublicKey,
        forgets: Vec<Forget>,
        now: Timestamp,
    ) -> Result<Vec<Result<Raise, Refused>>, Error> {
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                let now = floored(tx, now)?;
                let mut answers = Vec::with_capacity(forgets.len());
                for forget in &forgets {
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
        })
        .await?
    }

    /// Whether a rule deploy's hook was already made in the slot `key` names.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(in crate::machine::local_machine) async fn hook_made(
        &self,
        key: &str,
    ) -> Result<bool, Error> {
        let key = key.to_owned();
        self.run(move |log| {
            log.read(Error::ApprovalRecord, |tx| {
                tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM rule_hooks WHERE made AND slot = ?1)
                         OR EXISTS (SELECT 1 FROM registry_hooks WHERE made AND slot = ?1)",
                    [&key],
                    |row| row.get(0),
                )
            })
        })
        .await?
    }

    /// Record that a rule deploy's hook is about to start in the slot `key` names, so no
    /// resend of that slot makes another once this one is gone. A slot no rule took is
    /// left alone.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(in crate::machine::local_machine) async fn mark_hook_made(
        &self,
        key: &str,
    ) -> Result<(), Error> {
        let key = key.to_owned();
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                tx.execute(
                    "UPDATE rule_hooks SET made = 1 WHERE NOT made AND slot = ?1",
                    [&key],
                )?;
                tx.execute(
                    "UPDATE registry_hooks SET made = 1 WHERE NOT made AND slot = ?1",
                    [&key],
                )?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    pub(crate) async fn join_result(
        &self,
        machine: MachineId,
    ) -> Result<Option<JoinReceipt>, Error> {
        self.run(move |log| log.read(Error::JoinRecord, |tx| stored_join(tx, machine)))
            .await?
    }

    /// Signed approvals confirmed here, including any interrupted before publication.
    /// The caller still checks membership restrictions before publishing.
    ///
    /// # Errors
    /// Returns [`Error::JoinRecord`] if the local record cannot be read.
    pub async fn settled_join_approvals(&self) -> Result<Vec<Signed<JoinApproval>>, Error> {
        self.run(|log| {
            log.read(Error::JoinRecord, |tx| {
                let mut statement =
                    tx.prepare("SELECT approval FROM joins WHERE settled = 1 ORDER BY machine")?;
                statement
                    .query_map([], |row| parsed(&row.get::<_, String>(0)?))?
                    .collect()
            })
        })
        .await?
    }

    pub(crate) async fn unexpired_admissions(
        &self,
        now: Timestamp,
    ) -> Result<Vec<ployz_core::authority::join::JoinAllocation>, Error> {
        self.run(move |log| {
            log.read(Error::JoinRecord, |tx| {
                let at = floored(tx, now)?;
                let mut statement = tx.prepare("SELECT approval, reply, settled FROM joins")?;
                let rows = statement.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, bool>(2)?,
                    ))
                })?;
                let mut admitted = Vec::new();
                for row in rows {
                    let (approval, reply, settled) = row?;
                    if !matches!(parsed::<JoinReply>(&reply)?, JoinReply::Register(_)) {
                        continue;
                    }
                    let approval: Signed<JoinApproval> = parsed(&approval)?;
                    if let Ok(body) = approval.open()
                        && (settled || ployz_core::authority::join::windows(&approval, at).is_ok())
                    {
                        admitted.push(body.machine);
                    }
                }
                Ok(admitted)
            })
        })
        .await?
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn require_unused_join(&self, machine: MachineId) -> Result<(), Error> {
        match self.join_result(machine).await? {
            Some(_) => Err(Error::JoinConsumed(machine)),
            None => Ok(()),
        }
    }

    pub(crate) async fn consume_join(&self, result: JoinResult) -> Result<(), Error> {
        self.run(move |log| {
            let now = Timestamp::now();
            log.transact(Error::JoinRecord, |tx| {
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
        })
        .await?
    }

    /// Drop the stored answer to `machine`'s join when another approval than `fresh` made
    /// it, so `fresh` admits the joiner instead. Only a joiner that refused the stored
    /// answer and never confirmed it gets a fresh approval, so nothing it holds is lost.
    ///
    /// # Errors
    /// Returns [`Error::JoinRecord`] when the record cannot be read or written.
    pub(crate) async fn release_join(
        &self,
        machine: MachineId,
        fresh: Signed<JoinApproval>,
        verified_at: Timestamp,
    ) -> Result<(), Error> {
        self.run(move |log| {
            log.transact(Error::JoinRecord, |tx| {
                if let Some(stored) = stored_join(tx, machine)?
                    && stored.approval != fresh
                {
                    if stored.settled {
                        return Ok(Refuse(Error::JoinConsumed(machine)));
                    }
                    keep_floor(tx, verified_at)?;
                    tx.execute("DELETE FROM joins WHERE machine = ?1", [machine.as_str()])?;
                }
                Ok(Commit(()))
            })
        })
        .await?
    }

    pub(crate) async fn join_draft(&self, machine: MachineId) -> Result<Option<JoinDraft>, Error> {
        self.run(move |log| {
            log.read(Error::JoinRecord, |tx| {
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
        })
        .await?
    }

    pub(crate) async fn unapproved_joins(&self, now: Timestamp) -> Result<Vec<Unapproved>, Error> {
        self.run(move |log| {
            log.read(Error::JoinRecord, |tx| {
                let mut statement = tx.prepare(
                    "SELECT d.body, d.first_key, j.approval, j.reply, j.settled, d.adding_cli_until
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
                    let (body, first_key, approval, reply, settled, adding_cli_until) = row?;
                    let stored = match (approval, reply, settled) {
                        (Some(approval), Some(reply), Some(settled)) => Some(JoinReceipt {
                            approval: parsed(&approval)?,
                            reply: parsed(&reply)?,
                            settled,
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
        })
        .await?
    }

    pub(crate) async fn draft_join(
        &self,
        body: JoinApproval,
        first_key: Option<FirstKeyHint>,
        adding_cli_until: Option<Timestamp>,
    ) -> Result<(), Error> {
        self.run(move |log| {
            log.transact(Error::JoinRecord, |tx| {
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
                        json(&body)?,
                        first_key.as_ref().map(json).transpose()?,
                        adding_cli_until.map(millis).transpose()?,
                        millis(body.expires_at)?,
                    ],
                )?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    pub(crate) async fn approve_join(
        &self,
        body: JoinApproval,
        approval: Signed<JoinApproval>,
        verified_at: Timestamp,
    ) -> Result<(), Error> {
        self.run(move |log| {
            log.transact(Error::JoinRecord, |tx| {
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
                        json(&body)?,
                        json(&approval)?,
                        millis(body.expires_at)?,
                    ],
                )?;
                prune_drafts(tx, Timestamp::now())?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    pub(crate) async fn settle_join(
        &self,
        approval: Signed<JoinApproval>,
        verified_at: Timestamp,
    ) -> Result<(), Error> {
        let machine = approval.open().map_err(Error::JoinRefused)?.machine.id;
        self.run(move |log| {
            log.transact(Error::JoinRecord, |tx| {
                let Some(stored) = stored_join(tx, machine)? else {
                    return Ok(Refuse(Error::JoinConsumed(machine)));
                };
                if stored.approval != approval || !matches!(stored.reply, JoinReply::Register(_)) {
                    return Ok(Refuse(Error::JoinConsumed(machine)));
                }
                if stored.settled {
                    return Ok(Commit(()));
                }
                tx.execute(
                    "UPDATE joins SET settled = 1 WHERE machine = ?1",
                    [machine.as_str()],
                )?;
                keep_floor(tx, verified_at)?;
                tx.execute(
                    "DELETE FROM join_drafts WHERE machine = ?1",
                    [machine.as_str()],
                )?;
                prune_drafts(tx, Timestamp::now())?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    /// Take `copy`, a Copy step verified at the floored clock. A step taken before is taken
    /// again whatever its window, so a resend finishes the copy it started; a step not taken
    /// yet is taken only while its window holds.
    ///
    /// # Errors
    /// Returns [`Error::CopyRefused`] for a step past its window that was never taken, or
    /// for another step at the same place, and [`Error::ApprovalRecord`] when the record
    /// cannot be read or written.
    pub(crate) async fn take_copy(&self, copy: &CopyVerified) -> Result<(), Error> {
        let key = copy_key(copy.step.proposal);
        let (step, window) = (copy.digest, copy.window);
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                let digest = json(&step)?;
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
                    None if window == CopyWindow::Closed => {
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
        })
        .await?
    }

    pub(crate) async fn keep_newest_declaration(
        &self,
        holder: DeviceCode,
        sealing_key: SealingPublicKey,
        issued_at: UnixSeconds,
    ) -> Result<(), Error> {
        let holder = holder.to_string();
        let sealing_key = sealing_key.to_string();
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                let issued_at = int(issued_at.as_secs())?;
                let newest: Option<i64> = tx
                    .query_row(
                        "SELECT issued_at FROM holder_declarations
                         WHERE holder = ?1 AND sealing_key = ?2",
                        params![holder, sealing_key],
                        |row| row.get(0),
                    )
                    .optional()?;
                if newest.is_some_and(|newest| newest > issued_at) {
                    return Ok(Refuse(super::sealing_recovery::Error::Superseded.into()));
                }
                tx.execute(
                    "INSERT INTO holder_declarations (holder, sealing_key, issued_at)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT (holder, sealing_key) DO UPDATE SET issued_at = excluded.issued_at",
                    params![holder, sealing_key, issued_at],
                )?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    pub(crate) async fn floor_and_read_session_clock(
        &self,
        cluster: SealingPublicKey,
        read: impl FnOnce() -> Timestamp + Send + 'static,
    ) -> Result<SessionClock, Error> {
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                Ok(Commit(session_clock(tx, cluster, read())?))
            })
        })
        .await?
    }

    /// The receipt kept for `witness`, or `check`'s receipt on this Server's floored session
    /// clock, kept in the same commit. A kept one answers without `check`, so a lost reply
    /// gets the same time and proof back.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) async fn witness_once(
        &self,
        cluster: SealingPublicKey,
        witness: SessionWitness,
        read: impl FnOnce() -> Timestamp + Send + 'static,
        check: impl FnOnce(&SessionClock) -> Result<ReceiptProof, AuthorityRefusal> + Send + 'static,
    ) -> Result<Result<(Timestamp, ReceiptProof), AuthorityRefusal>, Error> {
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                let signed = witness.signed.to_string();
                if let Some(kept) = kept_receipt(tx, KEPT_WITNESS, &witness.grant, &signed)? {
                    return Ok(Commit(Ok(kept)));
                }
                let clock = session_clock(tx, cluster, read())?;
                let receipt = match check(&clock) {
                    Ok(receipt) => receipt,
                    Err(refusal) => return Ok(Commit(Err(refusal))),
                };
                tx.execute(
                    "INSERT INTO session_witnesses (grant_digest, signed, at, receipt)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        json(&witness.grant)?,
                        signed,
                        millis(clock.now)?,
                        json(&receipt)?
                    ],
                )?;
                Ok(Commit(Ok((clock.now, receipt))))
            })
        })
        .await?
    }

    /// The receipt kept for each of `versions` this Server admitted under a live session,
    /// in order.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(crate) async fn session_admissions(
        &self,
        versions: Vec<SessionAdmission>,
    ) -> Result<Vec<Option<(Timestamp, ReceiptProof)>>, Error> {
        self.run(move |log| {
            log.read(Error::ApprovalRecord, |tx| {
                versions
                    .iter()
                    .map(|asked| {
                        kept_receipt(tx, KEPT_ADMISSION, &asked.grant, &asked.version.to_string())
                    })
                    .collect()
            })
        })
        .await?
    }

    pub(crate) async fn end_session(
        &self,
        grant: GrantDigest,
        expires_at: Timestamp,
    ) -> Result<(), Error> {
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                tx.execute(
                    "INSERT INTO ended_sessions (grant_digest, expires_at) VALUES (?1, ?2)
                     ON CONFLICT (grant_digest) DO NOTHING",
                    params![json(&grant)?, millis(expires_at)?],
                )?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    /// This Machine's clock for a one-shot window: `read`, raised to the highest time this
    /// log has taken, which it keeps.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub async fn observed_now(
        &self,
        read: impl FnOnce() -> Timestamp + Send + 'static,
    ) -> Result<Timestamp, Error> {
        self.run(move |log| log.observed_now(read())).await?
    }

    pub(crate) fn observed_now_blocking(
        &self,
        _on_record_owner: &crate::machine::LocalMachineStore,
        read: impl FnOnce() -> Timestamp + Send + 'static,
    ) -> Result<Timestamp, Error> {
        self.submit_detached(move |log| log.observed_now(read()))?
            .blocking_recv()
            .map_err(|_| LogUnavailable::Closed)?
    }

    pub(crate) async fn pass_or_keep_refusal<T: Send + 'static>(
        &self,
        check: impl FnOnce(Timestamp) -> Result<T, AuthorityRefusal> + Send + 'static,
    ) -> Result<Result<(T, Timestamp), AuthorityRefusal>, Error> {
        self.run(move |log| {
            let now = Timestamp::now();
            log.transact(Error::ApprovalRecord, |tx| {
                let now = floored(tx, now)?;
                let answer = check(now);
                if answer.is_err() {
                    keep_floor(tx, now)?;
                }
                Ok(Commit(answer.map(|checked| (checked, now))))
            })
        })
        .await?
    }

    /// Spend the GitHub token `jti`, valid until `expires_at`, on a grant under `rule` for
    /// the Service whose floor [`floor_key`] names `floor`. Refuses a token already spent,
    /// a generation lower than the highest this Machine has seen of the rule, a generation
    /// that moves the rule to another repository, branch or Namespace, and a rule the
    /// floor refuses at its own or the pick's `picked_at` issue time. Raises the rule's
    /// mark. Written before the grant is minted, so a crash after it costs the builder a
    /// new token, never a second grant.
    pub(crate) async fn consume_rule_proof(
        &self,
        (rule, picked_at): (&AutoDeployRule, Option<Timestamp>),
        floor: &str,
        refused: impl FnOnce(AuthorityRefusal) -> Error + Send + 'static,
        jti: &str,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<(), Error> {
        let identity = rule.identity();
        let (id, proposed) = (identity.rule, RuleMark::of(&identity));
        let issued = [Some(rule.issued_at), picked_at];
        let floor = floor.to_owned();
        let spent = hex::encode(Sha256::digest(jti.as_bytes()));
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                let now = floored(tx, now)?;
                let mark = rule_mark(tx, id)?;
                if let Err(refusal) = check_mark(mark.as_ref(), &proposed) {
                    return Ok(Refuse(refused(refusal)));
                }
                // Read after GitHub answered, so a forget acknowledged during that wait
                // refuses the grant.
                let kept = service_floor_of(tx, &floor)?;
                for issued_at in issued.into_iter().flatten() {
                    if let Err(below) = service_floor::admits(issued_at, kept, now) {
                        return Ok(Refuse(refused(super::admission::floor_refusal(below))));
                    }
                }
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
                raise_mark(tx, id, mark.as_ref(), &proposed)?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    /// Record that a validly signed `rule` exists, ended or not, before anything else
    /// decides on it: no generation below it is admitted again. Refuses, through
    /// `refused`, a generation lower than the mark, or one that moves the rule to another
    /// repository, branch or Namespace. Writes only when the mark rises and `admit`
    /// records.
    pub(crate) async fn mark_rule(
        &self,
        rule: &AutoDeployRule,
        admit: Admit,
        refused: impl FnOnce(AuthorityRefusal) -> Error + Send + 'static,
    ) -> Result<(), Error> {
        let identity = rule.identity();
        let (id, proposed) = (identity.rule, RuleMark::of(&identity));
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                let mark = rule_mark(tx, id)?;
                if let Err(refusal) = check_mark(mark.as_ref(), &proposed) {
                    return Ok(Refuse(refused(refusal)));
                }
                if admit == Admit::Record {
                    raise_mark(tx, id, mark.as_ref(), &proposed)?;
                }
                Ok(Commit(()))
            })
        })
        .await?
    }

    pub(crate) async fn newest_rule_mark<E: From<LogUnavailable> + Send + 'static>(
        &self,
        rule: RuleId,
        map_io: fn(io::Error) -> E,
    ) -> Result<Option<Mark>, E> {
        self.run(move |log| log.read(map_io, |tx| Ok(rule_mark(tx, rule)?.map(|mark| mark.at))))
            .await?
    }

    /// Open `preview` for a Container about to be created in it, or data about to arrive
    /// into it, refusing one whose Close began.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub async fn open_preview(
        &self,
        preview: &Namespace,
    ) -> Result<Result<(), PreviewRefusal>, Error> {
        let preview = preview.clone();
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                Ok(Commit(match preview_state(tx, &preview)? {
                    Some(PreviewState::Open) => Ok(()),
                    Some(PreviewState::Closing | PreviewState::Closed) => Err(closed(&preview)),
                    None => {
                        set_preview_state(tx, &preview, PreviewState::Open)?;
                        Ok(())
                    }
                }))
            })
        })
        .await?
    }

    /// Refuse a start of, or data arriving into, `preview` once its Close began. A
    /// Namespace this Machine never opened passes: what creates or lands in it opens it,
    /// or refuses.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(crate) async fn preview_runs(
        &self,
        preview: &Namespace,
    ) -> Result<Result<(), PreviewRefusal>, Error> {
        let preview = preview.clone();
        self.run(move |log| {
            log.read(Error::ApprovalRecord, |tx| {
                Ok(match preview_state(tx, &preview)? {
                    Some(PreviewState::Closing | PreviewState::Closed) => Err(closed(&preview)),
                    Some(PreviewState::Open) | None => Ok(()),
                })
            })
        })
        .await?
    }

    /// Begin closing `preview`, written before anything of it is removed. Refuses a
    /// preview this Machine never opened, which leaves nothing here.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub async fn begin_close(
        &self,
        preview: &Namespace,
    ) -> Result<Result<(), PreviewRefusal>, Error> {
        let preview = preview.clone();
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                Ok(Commit(match preview_state(tx, &preview)? {
                    None => Err(PreviewRefusal::NeverOpened {
                        namespace: preview.clone(),
                    }),
                    Some(PreviewState::Closing | PreviewState::Closed) => Ok(()),
                    Some(PreviewState::Open) => {
                        set_preview_state(tx, &preview, PreviewState::Closing)?;
                        Ok(())
                    }
                }))
            })
        })
        .await?
    }

    /// Mark `preview` closed once its sweep finished, and drop the hook record each of its
    /// Services kept, which no later push reads.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read or written.
    pub(crate) async fn finish_close(&self, preview: &Namespace) -> Result<(), Error> {
        let infix = format!("/{preview}/");
        let preview = preview.clone();
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                set_preview_state(tx, &preview, PreviewState::Closed)?;
                tx.execute(
                    "DELETE FROM rule_hooks WHERE instr(place, ?1) > 0",
                    [&infix],
                )?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    /// Every preview in `state`: Closing ones a daemon start resumes, and Open ones Cloud
    /// checks against what it holds open.
    ///
    /// # Errors
    /// Returns [`Error::ApprovalRecord`] when the record cannot be read.
    pub(crate) async fn previews(&self, state: PreviewState) -> Result<Vec<Namespace>, Error> {
        self.run(move |log| {
            log.read(Error::ApprovalRecord, |tx| {
                let mut statement = tx.prepare(
                    "SELECT namespace FROM previews WHERE state = ?1 ORDER BY namespace",
                )?;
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
        })
        .await?
    }

    pub(crate) async fn consume_rule_hook(
        &self,
        place: (RuleId, Option<&ployz_core::Namespace>),
        (service, claim): (&ServiceName, &BuildClaim),
        slot: &ployz_core::CreationKey,
        refused: impl FnOnce(AuthorityRefusal) -> Error + Send + 'static,
    ) -> Result<(), Error> {
        let key = rule_service_key(place, service);
        let (commit, generation) = (claim.commit, claim.generation);
        let slot = slot.as_str().to_owned();
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                let commit = json(&commit)?;
                let generation = int(generation)?;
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
                    if taken_slot == slot {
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
                    params![key, generation, commit, slot],
                )?;
                Ok(Commit(()))
            })
        })
        .await?
    }

    /// Take the hook place of `service`'s image `pin` under `rule` at `generation` for the
    /// slot named `slot`, refusing one taken for another slot. The place is the rule, the
    /// generation, the Service, the repository and the digest, so each Service runs its
    /// own hook once for an image, and once again only under a newer approval. A request
    /// resent for the same slot passes, as [`Self::consume_rule_hook`] lets one.
    pub(crate) async fn consume_registry_hook(
        &self,
        (rule, generation): (RuleId, u64),
        service: &ServiceName,
        pin: &ployz_core::authority::RegistryPin,
        slot: &ployz_core::CreationKey,
        refused: impl FnOnce(AuthorityRefusal) -> Error + Send + 'static,
    ) -> Result<(), Error> {
        let image = pin.reference();
        let place = rule_service_key((rule, None), service);
        let slot = slot.as_str().to_owned();
        let superseded = AuthorityRefusal::Mismatch {
            field: MismatchField::Generation,
        };
        self.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                // A newer approval landed after this one was admitted, for this Service's
                // hooks or any of the rule's.
                if rule_mark(tx, rule)?.is_some_and(|mark| {
                    mark.at.supersedes(Mark {
                        generation,
                        ended: false,
                    })
                }) {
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
                    return Ok(if taken == slot {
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
                    params![place, int(generation)?, image, slot],
                )?;
                Ok(Commit(()))
            })
        })
        .await?
    }
}

fn closed(preview: &Namespace) -> PreviewRefusal {
    PreviewRefusal::Closed {
        namespace: preview.clone(),
    }
}

#[cfg(test)]
mod tests;
