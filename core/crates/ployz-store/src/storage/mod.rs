//! The Store's only I/O: plain SQL run inside one transaction per `read` or `write`.
//!
//! Statements are written once, in SQL both adapters run: `?1`-numbered parameters,
//! `TEXT` and `BIGINT` columns, and documents stored as JSON text. SQLite runs them
//! as written; the Postgres adapter rewrites `?N` to `$N`. Adding an adapter means a
//! [`Storage`] variant and a [`Tx`] implementation; the Store's logic never changes.

pub(crate) mod counted;
mod pg;
pub(crate) mod ranked;
mod sqlite;
pub(crate) mod tables;

use ployz_core::RpcError;

use crate::error;
use crate::followup::FollowUp;

/// Keep the migration names through 0.4.0 so a released client can
/// reopen a fresh database without replaying the conversions.
const BASELINE: &str = include_str!("migrations/0.4.txt");
const MIGRATIONS: &[(&str, &str)] = &[
    (
        "0075_volume_forgotten_birth",
        include_str!("migrations/0075_volume_forgotten_birth.sql"),
    ),
    (
        "0076_environment_applied",
        include_str!("migrations/0076_environment_applied.sql"),
    ),
    ("0077_staged", include_str!("migrations/0077_staged.sql")),
    (
        "0078_project_created",
        include_str!("migrations/0078_project_created.sql"),
    ),
];

/// Which database a migration runs on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Backend {
    Sqlite,
    Postgres,
}

impl Backend {
    pub(crate) const fn wall_clock(self) -> &'static str {
        match self {
            Self::Sqlite => "unixepoch('subsec')",
            Self::Postgres => "EXTRACT(EPOCH FROM clock_timestamp())",
        }
    }

    pub(crate) const fn wall_seconds(self) -> &'static str {
        match self {
            Self::Sqlite => "unixepoch()",
            Self::Postgres => "CAST(FLOOR(EXTRACT(EPOCH FROM clock_timestamp())) AS BIGINT)",
        }
    }
}

pub(crate) enum Storage {
    Sqlite(sqlite::Sqlite),
    Postgres(Box<pg::Postgres>),
}

impl Storage {
    pub(crate) fn open(url: &str) -> Result<Self, RpcError> {
        Self::open_with(url, MIGRATIONS)
    }

    fn open_with(url: &str, migrations: &[(&str, &str)]) -> Result<Self, RpcError> {
        let (storage, backend) =
            if url.starts_with("postgres://") || url.starts_with("postgresql://") {
                (
                    Self::Postgres(Box::new(pg::Postgres::open(url)?)),
                    Backend::Postgres,
                )
            } else if let Some(path) = url.strip_prefix("sqlite:") {
                (Self::Sqlite(sqlite::Sqlite::open(path)?), Backend::Sqlite)
            } else {
                return Err(error::invalid(
                    "Expected a Config Store URL starting with postgres:// or sqlite:",
                    serde_json::Value::Null,
                ));
            };
        storage.write(|tx| {
            if backend == Backend::Postgres {
                tx.execute("SELECT pg_advisory_xact_lock(1225)", &[])?;
            }
            migrate(tx, backend, migrations)
        })?;
        Ok(storage)
    }

    /// Run `work` in one transaction that commits only when it returns `Ok`.
    /// Writes are serialized: SQLite takes its write lock up front, and writers lock
    /// the rows they change (see `scope::lock`), which is what Postgres waits on.
    pub(crate) fn write<T>(
        &self,
        work: impl FnOnce(&mut dyn Tx) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let work = ranked::checked(counted::counted(work));
        match self {
            Self::Sqlite(sqlite) => sqlite
                .transaction(true, work)
                .map_err(|failed| newer_store(sqlite, failed, "write")),
            Self::Postgres(postgres) => postgres.transaction(true, work),
        }
    }

    /// Run `work` in one read transaction, so it sees one consistent state.
    pub(crate) fn read<T>(
        &self,
        work: impl FnOnce(&mut dyn Tx) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let work = ranked::checked(counted::counted(work));
        match self {
            Self::Sqlite(sqlite) => sqlite
                .transaction(false, work)
                .map_err(|failed| newer_store(sqlite, failed, "read")),
            Self::Postgres(postgres) => postgres.transaction(false, work),
        }
    }
}

/// A SQLite schema failure as `unsupported` when `config_migration` names a
/// migration this binary doesn't know: a newer Ployz changed the schema its SQL
/// expects. The failure stays the cause. Every other failure is returned as it was.
/// Not on Postgres, where versions of Cloud share one database through a rolling
/// deploy and a CLI upgrade fixes nothing.
fn newer_store(sqlite: &sqlite::Sqlite, failed: sqlite::Failed, verb: &str) -> RpcError {
    let failed = match failed {
        sqlite::Failed::Schema(error) => error,
        sqlite::Failed::Other(error) => return error,
    };
    let Ok(applied) = sqlite.transaction(false, |tx| {
        tx.query("SELECT name FROM config_migration ORDER BY name", &[])
    }) else {
        return failed;
    };
    let newer = applied
        .iter()
        .filter_map(|row| row.text(0).ok())
        .filter(|name| {
            !BASELINE.lines().any(|known| known == *name)
                && MIGRATIONS.iter().all(|(known, _)| known != name)
        })
        .collect::<Vec<_>>();
    if newer.is_empty() {
        return failed;
    }
    let mut refused = error::unsupported(
        format!(
            "A newer Ployz upgraded this Config Store, and ployz {} could not {verb} it.",
            env!("CARGO_PKG_VERSION")
        ),
        FollowUp::UpdateClient { beta: true }.within(serde_json::json!({ "migrations": newer })),
    );
    refused.cause = std::iter::once(failed.message)
        .chain(failed.cause)
        .collect();
    refused
}

/// Run `work` inside a savepoint: when it fails, everything it wrote is undone and
/// the rest of the transaction goes on. An attempt that may be skipped runs here, so
/// skipping it leaves no rows behind.
pub(crate) fn attempt<T>(
    tx: &mut dyn Tx,
    work: impl FnOnce(&mut dyn Tx) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    tx.execute("SAVEPOINT attempt", &[])?;
    let held = ranked::mark();
    let result = work(tx);
    if result.is_err() {
        tx.execute("ROLLBACK TO SAVEPOINT attempt", &[])?;
        ranked::rolled_back(held);
    }
    tx.execute("RELEASE SAVEPOINT attempt", &[])?;
    result
}

/// A unit enum variant as the Store stores it: its serde name, so SQL and JSON
/// always agree.
/// A new, empty Postgres database named from `prefix`, when `PLOYZ_STORE_TEST_POSTGRES`
/// names a server; its URL.
#[cfg(test)]
pub(crate) fn fresh_postgres(prefix: &str) -> Option<String> {
    let server = std::env::var("PLOYZ_STORE_TEST_POSTGRES").ok()?;
    let database = format!("{prefix}_{}", uuid::Uuid::new_v4().simple());
    postgres::Client::connect(&server, postgres::NoTls)
        .unwrap()
        .batch_execute(&format!("CREATE DATABASE {database}"))
        .unwrap();
    Some(format!("{server}/{database}"))
}

/// A value as the JSON text a document column stores.
pub(crate) fn json_text(value: &(impl serde::Serialize + ?Sized)) -> String {
    serde_json::to_string(value).expect("stored documents are JSON")
}

pub(crate) fn name_of(variant: impl serde::Serialize) -> String {
    serde_json::to_value(variant)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .expect("a unit variant serializes as its name")
}

/// A statement runner inside one open transaction.
pub(crate) trait Tx {
    fn backend(&self) -> Backend {
        Backend::Sqlite
    }

    fn observe_expired_cleanup(&mut self, _id: &crate::DeploymentId) {}

    fn staged_by(&self) -> Option<&crate::StagedBy> {
        None
    }

    /// Run a statement and return how many rows it changed.
    fn execute(&mut self, sql: &str, params: &[Param<'_>]) -> Result<usize, RpcError>;
    /// Run a query and return every row.
    fn query(&mut self, sql: &str, params: &[Param<'_>]) -> Result<Vec<Row>, RpcError>;
    /// Run a script of parameterless statements, as the driver splits it.
    fn batch(&mut self, sql: &str) -> Result<(), RpcError>;
}

/// Seconds since the Unix epoch, the Store's clock for every time it records.
pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// A bound parameter. Only the column types the schema uses exist.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Param<'text> {
    Text(&'text str),
    Int(i64),
    NullText,
    NullInt,
}

impl<'text> From<&'text str> for Param<'text> {
    fn from(value: &'text str) -> Self {
        Self::Text(value)
    }
}

impl From<i64> for Param<'_> {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl<'text> From<Option<&'text str>> for Param<'text> {
    fn from(value: Option<&'text str>) -> Self {
        value.map_or(Self::NullText, Self::Text)
    }
}

impl From<Option<i64>> for Param<'_> {
    fn from(value: Option<i64>) -> Self {
        value.map_or(Self::NullInt, Self::Int)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Cell {
    Null,
    Int(i64),
    Text(String),
}

/// One result row, read by column index in `SELECT` order.
#[derive(Clone, Debug)]
pub(crate) struct Row(pub(crate) Vec<Cell>);

impl Row {
    pub(crate) fn text(&self, index: usize) -> Result<&str, RpcError> {
        match self.0.get(index) {
            Some(Cell::Text(value)) => Ok(value),
            Some(Cell::Null | Cell::Int(_)) | None => Err(error::corrupt("text column")),
        }
    }

    pub(crate) fn int(&self, index: usize) -> Result<i64, RpcError> {
        match self.0.get(index) {
            Some(Cell::Int(value)) => Ok(*value),
            Some(Cell::Null | Cell::Text(_)) | None => Err(error::corrupt("integer column")),
        }
    }

    /// A text column as `T`; one it can't be is `what`, corrupt.
    pub(crate) fn parse<T: TryFrom<String>>(
        &self,
        index: usize,
        what: &str,
    ) -> Result<T, RpcError> {
        T::try_from(self.text(index)?.to_owned()).map_err(|_| error::corrupt(what))
    }

    /// A text column that may be NULL, as `T`; text it can't be is `what`, corrupt.
    pub(crate) fn parse_optional<T: TryFrom<String>>(
        &self,
        index: usize,
        what: &str,
    ) -> Result<Option<T>, RpcError> {
        self.optional_text(index)?
            .map(|text| T::try_from(text.to_owned()).map_err(|_| error::corrupt(what)))
            .transpose()
    }

    /// An integer column as `T`; one it can't be is `what`, corrupt.
    pub(crate) fn number<T: TryFrom<u64>>(&self, index: usize, what: &str) -> Result<T, RpcError> {
        u64::try_from(self.int(index)?)
            .ok()
            .and_then(|value| T::try_from(value).ok())
            .ok_or_else(|| error::corrupt(what))
    }

    /// A text column as the unit enum variant of that serde name; anything else is
    /// `what`, corrupt.
    pub(crate) fn variant<T: serde::de::DeserializeOwned>(
        &self,
        index: usize,
        what: &str,
    ) -> Result<T, RpcError> {
        serde_json::from_value(serde_json::Value::String(self.text(index)?.to_owned()))
            .map_err(|_| error::corrupt(what))
    }

    /// A JSON document column as `T`; one it can't be is `what`, corrupt.
    pub(crate) fn json<T: serde::de::DeserializeOwned>(
        &self,
        index: usize,
        what: &str,
    ) -> Result<T, RpcError> {
        serde_json::from_str(self.text(index)?).map_err(|_| error::corrupt(what))
    }

    /// A JSON document column that may be NULL, as `T`; one it can't be is `what`,
    /// corrupt.
    pub(crate) fn optional_json<T: serde::de::DeserializeOwned>(
        &self,
        index: usize,
        what: &str,
    ) -> Result<Option<T>, RpcError> {
        self.optional_text(index)?
            .map(|text| serde_json::from_str(text).map_err(|_| error::corrupt(what)))
            .transpose()
    }

    /// An Environment document column, validated whole; one that isn't is `what`,
    /// corrupt.
    pub(crate) fn intent(
        &self,
        index: usize,
        what: &str,
    ) -> Result<ployz_core::config::SavedEnvironmentIntent, RpcError> {
        ployz_core::config::parse_environment_intent(self.json(index, what)?)
            .map_err(|_| error::corrupt(what))
    }

    pub(crate) fn optional_text(&self, index: usize) -> Result<Option<&str>, RpcError> {
        match self.0.get(index) {
            Some(Cell::Null) => Ok(None),
            Some(Cell::Text(value)) => Ok(Some(value)),
            Some(Cell::Int(_)) | None => Err(error::corrupt("text column")),
        }
    }

    pub(crate) fn optional_int(&self, index: usize) -> Result<Option<i64>, RpcError> {
        match self.0.get(index) {
            Some(Cell::Null) => Ok(None),
            Some(Cell::Int(value)) => Ok(Some(*value)),
            Some(Cell::Text(_)) | None => Err(error::corrupt("integer column")),
        }
    }
}

fn migrate(tx: &mut dyn Tx, backend: Backend, migrations: &[(&str, &str)]) -> Result<(), RpcError> {
    tx.execute(
        "CREATE TABLE IF NOT EXISTS config_migration (name TEXT PRIMARY KEY)",
        &[],
    )?;
    let rows = tx.query("SELECT name FROM config_migration", &[])?;
    let applied = rows
        .iter()
        .map(|row| row.text(0))
        .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
    let mut pending = Vec::new();
    if applied.is_empty() {
        tx.batch(include_str!("migrations/0.4.sql"))?;
        tx.batch(match backend {
            Backend::Sqlite => include_str!("migrations/0.4-sqlite.sql"),
            Backend::Postgres => include_str!("migrations/0.4-postgres.sql"),
        })?;
        pending.extend(BASELINE.lines());
    } else if let Some(missing) = BASELINE.lines().find(|name| !applied.contains(name)) {
        return Err(error::unsupported(
            "This Config Store needs a complete Ployz 0.4 schema. Open it with Ployz 0.4 before upgrading to 1.0.",
            serde_json::json!({ "missing": missing }),
        ));
    }
    for &(name, sql) in migrations {
        if !applied.contains(name) {
            tx.batch(sql)?;
            pending.push(name);
        }
    }
    if !pending.is_empty() {
        let values = (1..=pending.len())
            .map(|n| format!("(?{n})"))
            .collect::<Vec<_>>()
            .join(", ");
        let params = pending.into_iter().map(Param::from).collect::<Vec<_>>();
        tx.execute(
            &format!("INSERT INTO config_migration (name) VALUES {values}"),
            &params,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod mixed_version_tests {
    use ployz_core::{RpcError, RpcErrorCode};

    use super::Storage;
    use crate::error;

    /// A newer Ployz's migration that older SQL breaks on, as 0021's `listed` broke
    /// 0.3.0-beta.6's: every insert must now fill `future`.
    const REQUIRED_COLUMN: &[(&str, &str)] = &[(
        "9999_required_column",
        "CREATE TABLE new_config_create (id TEXT PRIMARY KEY, organization_id TEXT NOT NULL, \
             command TEXT NOT NULL, written TEXT NOT NULL, future TEXT NOT NULL); \
             INSERT INTO new_config_create SELECT id, organization_id, command, written, '' \
             FROM config_create; \
             DROP TABLE config_create; \
             ALTER TABLE new_config_create RENAME TO config_create;",
    )];

    /// A newer Ployz's migration that drops a column older SQL still reads.
    const DROPPED_COLUMN: &[(&str, &str)] = &[(
        "9999_dropped_column",
        "ALTER TABLE config_create DROP COLUMN written;",
    )];

    /// A newer Ployz's migration that drops a table older SQL still reads.
    const DROPPED_TABLE: &[(&str, &str)] = &[("9999_dropped_table", "DROP TABLE config_create;")];

    /// A Store opened by this Ployz on a database `newer` migrated past it.
    fn older_store(newer: &[(&str, &str)]) -> (tempfile::TempDir, Storage) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite:{}", dir.path().join("store.db").display());
        drop(Storage::open(&url).unwrap());
        drop(Storage::open_with(&url, newer).unwrap());
        let older = Storage::open(&url).unwrap();
        (dir, older)
    }

    fn create(storage: &Storage, command: Option<&str>) -> Result<usize, RpcError> {
        storage.write(|tx| {
            tx.execute(
                "INSERT INTO config_create (id, organization_id, command, written) \
                 VALUES (?1, ?2, ?3, ?4)",
                &["c1".into(), "o1".into(), command.into(), "{}".into()],
            )
        })
    }

    const NEXT: &str = "curl -fsSL https://ployz.sh | sh -s -- beta";

    #[test]
    fn a_write_a_newer_migration_broke_says_a_newer_ployz_upgraded_the_store() {
        let (_dir, older) = older_store(REQUIRED_COLUMN);
        let refused = create(&older, Some("project.new")).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Unsupported);
        assert_eq!(
            refused.message,
            format!(
                "A newer Ployz upgraded this Config Store, and ployz {} could not write it.",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert_eq!(
            refused.details,
            serde_json::json!({
                "migrations": ["9999_required_column"],
                "next": NEXT,
                "follow_up": { "kind": "update_client", "beta": true },
            })
        );
        assert_eq!(
            refused.cause,
            ["Config Store storage failed: NOT NULL constraint failed: config_create.future"]
        );
    }

    #[test]
    fn a_read_a_newer_migration_broke_says_so_too() {
        let (_dir, older) = older_store(DROPPED_COLUMN);
        let refused = older
            .read(|tx| tx.query("SELECT written FROM config_create", &[]))
            .unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Unsupported);
        assert_eq!(
            refused.message,
            format!(
                "A newer Ployz upgraded this Config Store, and ployz {} could not read it.",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert_eq!(
            refused.details,
            serde_json::json!({
                "migrations": ["9999_dropped_column"],
                "next": NEXT,
                "follow_up": { "kind": "update_client", "beta": true },
            })
        );
        let cause = "Config Store storage failed: no such column: written in \
                     SELECT written FROM config_create at offset 7";
        assert_eq!(refused.cause, [cause]);
    }

    #[test]
    fn a_read_of_a_table_a_newer_migration_dropped_says_so_too() {
        let (_dir, older) = older_store(DROPPED_TABLE);
        let refused = older
            .read(|tx| tx.query("SELECT id FROM config_create", &[]))
            .unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Unsupported);
        assert_eq!(
            refused.cause,
            ["Config Store storage failed: no such table: config_create"]
        );
    }

    /// A domain refusal is the Store's answer, whatever migrated the database.
    #[test]
    fn a_refusal_on_a_newer_store_stays_the_refusal() {
        let (_dir, older) = older_store(REQUIRED_COLUMN);
        let refused = older
            .write(|_| {
                Err::<(), _>(error::not_found(
                    "No Project named shop",
                    serde_json::Value::Null,
                ))
            })
            .unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::NotFound);
        assert_eq!(refused.message, "No Project named shop");
    }

    /// Failures no migration causes: unreadable rows, a sealed value under another
    /// key, and SQLite failing a statement it accepted.
    #[test]
    fn an_internal_failure_the_schema_did_not_cause_stays_as_it_was_on_a_newer_store() {
        let (_dir, older) = older_store(REQUIRED_COLUMN);
        for made in [
            error::corrupt("Deployment references"),
            error::internal("A sealed secret could not be opened with this Store's key"),
        ] {
            let failed = older.write(|_| Err::<(), _>(made.clone())).unwrap_err();
            assert_eq!(failed, made);
        }
        let failed = older
            .read(|tx| tx.query("SELECT json_extract('not json', '$.a')", &[]))
            .unwrap_err();
        assert_eq!(failed.code, RpcErrorCode::Internal);
        assert_eq!(
            failed.message,
            "Config Store storage failed: malformed JSON"
        );
        assert!(failed.cause.is_empty());
    }

    /// Work that met a schema failure, got past it, and then failed otherwise failed
    /// otherwise.
    #[test]
    fn a_later_failure_after_a_skipped_schema_failure_stays_as_it_was() {
        let (_dir, older) = older_store(REQUIRED_COLUMN);
        let failed = older
            .write(|tx| {
                super::attempt(tx, |tx| {
                    tx.execute(
                        "INSERT INTO config_create (id, organization_id, command, written) \
                         VALUES ('c1', 'o1', 'project.new', '{}')",
                        &[],
                    )
                })
                .unwrap_err();
                Err::<(), _>(error::corrupt("Deployment references"))
            })
            .unwrap_err();
        assert_eq!(failed, error::corrupt("Deployment references"));
    }

    /// Without a migration table there is nothing to say a newer Ployz was here.
    #[test]
    fn a_schema_failure_on_a_store_without_a_migration_table_stays_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite:{}", dir.path().join("store.db").display());
        let store = Storage::open(&url).unwrap();
        store
            .write(|tx| tx.batch("DROP TABLE config_migration"))
            .unwrap();
        let failed = create(&store, None).unwrap_err();
        assert_eq!(failed.code, RpcErrorCode::Internal);
        assert_eq!(
            failed.message,
            "Config Store storage failed: NOT NULL constraint failed: config_create.command"
        );
        assert!(failed.cause.is_empty());
    }

    #[test]
    fn a_store_no_newer_ployz_migrated_reports_a_constraint_failure_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite:{}", dir.path().join("store.db").display());
        let current = Storage::open(&url).unwrap();
        let failed = create(&current, None).unwrap_err();
        assert_eq!(failed.code, RpcErrorCode::Internal);
        assert_eq!(
            failed.message,
            "Config Store storage failed: NOT NULL constraint failed: config_create.command"
        );
        assert!(failed.cause.is_empty());
    }

    #[test]
    fn a_failed_upgrade_rolls_back_the_whole_batch_and_a_retry_keeps_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite:{}", dir.path().join("store.db").display());
        let old = Storage::open_with(&url, &[]).unwrap();
        old.write(|tx| {
            tx.batch(
                "INSERT INTO config_project VALUES ('p', 'org', 'shop', 'e');
                 INSERT INTO config_environment
                       (id, organization_id, project_id, name, working_revision, working)
                 VALUES ('e','org','p','production',1,'{}');
                 INSERT INTO config_saved
                       (environment_id, revision, organization_id, intent, saved_at)
                 VALUES ('e',1,'org','{}',902);",
            )
        })
        .unwrap();
        let mut steps = super::MIGRATIONS.to_vec();
        steps.push(("9999_broken", "INSERT INTO absent VALUES (1);"));
        assert!(Storage::open_with(&url, &steps).is_err());
        let finished = old
            .read(|tx| {
                tx.query(
                    "SELECT name FROM config_migration WHERE name = '0078_project_created'",
                    &[],
                )
            })
            .unwrap();
        assert!(finished.is_empty());
        for _ in 0..2 {
            let upgraded = Storage::open(&url).unwrap();
            let rows = upgraded
                .read(|tx| tx.query("SELECT name, created_at FROM config_project", &[]))
                .unwrap();
            let [project] = rows.as_slice() else {
                panic!("expected one project")
            };
            assert_eq!(project.text(0).unwrap(), "shop");
            assert_eq!(project.int(1).unwrap(), 902);
        }
    }

    #[test]
    fn an_incomplete_baseline_cannot_skip_a_required_conversion() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite:{}", dir.path().join("store.db").display());
        let old = Storage::open_with(&url, &[]).unwrap();
        old.write(|tx| {
            tx.batch("DELETE FROM config_migration WHERE name = '0033_record_saved_seals'")
        })
        .unwrap();
        let Err(refusal) = Storage::open(&url) else {
            panic!("accepted an incomplete seal ledger")
        };
        assert_eq!(refusal.code, RpcErrorCode::Unsupported);
        assert!(refusal.message.contains("0.4"));
        let missing = old
            .read(|tx| {
                tx.query(
                    "SELECT name FROM config_migration \
                     WHERE name IN ('0033_record_saved_seals', '0078_project_created')",
                    &[],
                )
            })
            .unwrap();
        assert!(missing.is_empty());
    }
}
