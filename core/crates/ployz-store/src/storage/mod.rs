//! The Store's only I/O: plain SQL run inside one transaction per `read` or `write`.
//!
//! Statements are written once, in SQL both adapters run: `?1`-numbered parameters,
//! `TEXT` and `BIGINT` columns, and documents stored as JSON text. SQLite runs them
//! as written; the Postgres adapter rewrites `?N` to `$N`. Adding an adapter means a
//! [`Storage`] variant and a [`Tx`] implementation; the Store's logic never changes.

mod convert;
pub(crate) mod counted;
mod pg;
pub(crate) mod ranked;
mod sqlite;
mod steps;
pub(crate) mod tables;

pub use convert::Converted;
use ployz_core::RpcError;

use crate::error;
use crate::followup::FollowUp;
use crate::seal_scrub::ledger::SealLedger;

/// Migrations, applied once, in order: each a batch of SQL or a step in Rust.
const MIGRATIONS: &[(&str, Step)] = &[
    (
        "0001_config_store",
        Step::Sql(include_str!("migrations/0001_config_store.sql")),
    ),
    (
        "0002_sync",
        Step::Sql(include_str!("migrations/0002_sync.sql")),
    ),
    (
        "0003_deployment_rows",
        Step::Sql(include_str!("migrations/0003_deployment_rows.sql")),
    ),
    (
        "0004_saved_history",
        Step::Sql(include_str!("migrations/0004_saved_history.sql")),
    ),
    (
        "0005_proposal",
        Step::Sql(include_str!("migrations/0005_proposal.sql")),
    ),
    (
        "0006_sync_receipt",
        Step::Sql(include_str!("migrations/0006_sync_receipt.sql")),
    ),
    (
        "0007_proposal_carried",
        Step::Sql(include_str!("migrations/0007_proposal_carried.sql")),
    ),
    (
        "0008_proposal_offer",
        Step::Sql(include_str!("migrations/0008_proposal_offer.sql")),
    ),
    (
        "0009_offer_conditional_syncs",
        Step::Rust(|tx, backend| convert::step(tx, backend).map(Some)),
    ),
    (
        "0010_drop_conditional_sync",
        Step::Sql(include_str!("migrations/0010_drop_conditional_sync.sql")),
    ),
    (
        "0011_retire_offers",
        Step::Sql(include_str!("migrations/0011_retire_offers.sql")),
    ),
    (
        "0012_on_merge",
        Step::Sql(include_str!("migrations/0012_on_merge.sql")),
    ),
    (
        "0013_removal_mark",
        Step::Sql(include_str!("migrations/0013_removal_mark.sql")),
    ),
    (
        "0014_merge_removed_services",
        Step::Sql(include_str!("migrations/0014_merge_removed_services.sql")),
    ),
    (
        "0015_sealed_variable",
        Step::Rust(|tx, _| {
            tx.batch(include_str!("migrations/0015_sealed_variable.sql"))?;
            SealLedger::record_working(tx).map(|()| None)
        }),
    ),
    (
        "0016_saved_accepted_losses",
        Step::Sql(include_str!("migrations/0016_saved_accepted_losses.sql")),
    ),
    (
        "0017_pull_request_standing",
        Step::Sql(include_str!("migrations/0017_pull_request_standing.sql")),
    ),
    (
        "0018_deployment_timing",
        Step::Sql(include_str!("migrations/0018_deployment_timing.sql")),
    ),
    (
        "0019_environment_protected",
        Step::Sql(include_str!("migrations/0019_environment_protected.sql")),
    ),
    (
        "0020_environment_removed",
        Step::Sql(include_str!("migrations/0020_environment_removed.sql")),
    ),
    (
        "0021_deployment_waiting_for_ci",
        Step::Rust(|tx, backend| {
            match backend {
                Backend::Postgres => tx.batch(include_str!(
                    "migrations/0021_deployment_waiting_for_ci_postgres.sql"
                ))?,
                Backend::Sqlite => {
                    tx.batch(include_str!(
                        "migrations/0021_deployment_waiting_for_ci_sqlite.sql"
                    ))?;
                    // The rebuild kept every child row's Deployment.
                    if !tx.query("PRAGMA foreign_key_check", &[])?.is_empty() {
                        return Err(error::corrupt("Deployment references"));
                    }
                }
            }
            Ok(None)
        }),
    ),
    (
        "0022_deployment_service_uploads",
        Step::Sql(include_str!(
            "migrations/0022_deployment_service_uploads.sql"
        )),
    ),
    (
        "0023_build_server",
        Step::Sql(include_str!("migrations/0023_build_server.sql")),
    ),
    (
        "0024_deployment_admitted_by_user",
        Step::Sql(include_str!(
            "migrations/0024_deployment_admitted_by_user.sql"
        )),
    ),
    (
        "0025_sealed_variables",
        Step::Sql(include_str!("migrations/0025_sealed_variables.sql")),
    ),
    (
        "0026_saved_value_changes",
        Step::Sql(include_str!("migrations/0026_saved_value_changes.sql")),
    ),
    (
        "0027_drop_sealed_variables",
        Step::Sql(include_str!("migrations/0027_drop_sealed_variables.sql")),
    ),
    (
        "0028_unkept_arrival_was",
        // Its Sync arrivals went with 0063_sync_gone.
        Step::Rust(|_, _| Ok(None)),
    ),
    (
        "0029_scrub_sealed_bases",
        // What Branches were made with went with 0064_environments_stand_alone.
        Step::Rust(|_, _| Ok(None)),
    ),
    (
        "0030_scrub_sealed_arrivals",
        // What Branches were made with went with 0064_environments_stand_alone.
        Step::Rust(|_, _| Ok(None)),
    ),
    (
        "0031_scrub_sealed_history",
        Step::Rust(|tx, _| crate::seal_scrub::backfill::scrub_every_history(tx).map(|()| None)),
    ),
    (
        "0032_node_copied_from",
        Step::Sql(include_str!("migrations/0032_node_copied_from.sql")),
    ),
    (
        "0033_record_saved_seals",
        Step::Rust(|tx, _| SealLedger::record_saved(tx).map(|()| None)),
    ),
    (
        // Each Deployment an older Store took out of flight without stamping its end.
        // An Unknown one ended when its runner was lost, as a Store now reads it
        // (`deployment::runner_lost`). A superseded one ended when a later admission
        // superseded it (`deployment::lifecycle::queue`), a time no row stored, so it
        // gets its own admission: the earliest it could have ended. Rows such a Store
        // writes after this read the same way. Two statements, whatever the row count.
        "0034_deployment_ended",
        Step::Rust(|tx, _| {
            tx.execute(
                "UPDATE config_deployment SET ended = CASE WHEN lease < ?1 THEN lease ELSE ?1 END \
                 WHERE status = 'unknown' AND ended IS NULL",
                &[now().into()],
            )?;
            tx.execute(
                "UPDATE config_deployment SET ended = admitted \
                 WHERE status = 'superseded' AND ended IS NULL",
                &[],
            )?;
            Ok(None)
        }),
    ),
    (
        // Each build its Servers held Building under a Deployment an older Store took
        // out of flight: Failed, marked interrupted, as a Store now settles it when the
        // Deployment leaves flight (`build::settle`). Only one that can't run any more
        // and shows an end, as `deployment::Standing` reads it: one with `ended`, or a
        // claimed one (a runner and a start) that is Unknown, or numbered and still
        // `running` or `cancelling` past its runner lease. It finishes at that end:
        // `ended`, else when its runner was lost (`deployment::runner_lost`). A build
        // GitHub holds, and one whose Deployment shows no end, stay Building. One
        // statement, whatever the row count.
        "0035_build_interrupted",
        Step::Rust(|tx, _| {
            tx.batch(include_str!("migrations/0035_build_interrupted.sql"))?;
            // The clock is read twice, as it was when this shipped: first for the
            // in-flight test, then for the parameters. The reads may straddle a second.
            let in_flight_at = now();
            steps::interrupt_builds(tx, in_flight_at, now())?;
            Ok(None)
        }),
    ),
    (
        "0036_merge_landing",
        Step::Sql(include_str!("migrations/0036_merge_landing.sql")),
    ),
    (
        "0037_arrival_checks",
        Step::Rust(|tx, backend| {
            // First: once a CHECK holds, a repair that leaves a row illegal fails.
            steps::repair_arrivals(tx)?;
            match backend {
                Backend::Postgres => {
                    tx.batch(include_str!("migrations/0037_arrival_checks_postgres.sql"))?
                }
                Backend::Sqlite => {
                    tx.batch(include_str!("migrations/0037_arrival_checks_sqlite.sql"))?;
                    // Every copied row still names its Environment and its proposal.
                    if !tx
                        .query("PRAGMA foreign_key_check(config_sync_arrival)", &[])?
                        .is_empty()
                    {
                        return Err(error::corrupt("Sync arrivals"));
                    }
                }
            }
            Ok(None)
        }),
    ),
    (
        // Seals a Store from before 0033 saved after 0033 ran, during that rolling
        // deploy: a review reads the ledger alone from here on.
        "0038_record_late_saved_seals",
        Step::Rust(|tx, _| SealLedger::record_saved(tx).map(|()| None)),
    ),
    (
        // Each pull request's phase, from the facts, merge, landing and standing a
        // Store before it read the phase from (`pull_request::record_phases`). One
        // statement per pull request.
        "0040_pull_request_phase",
        Step::Rust(|tx, _| {
            tx.batch(include_str!("migrations/0040_pull_request_phase.sql"))?;
            crate::pull_request::record_phases(tx).map(|()| None)
        }),
    ),
    (
        // Where a Device's approval of a Deploy is kept, for the runner to send each Server.
        "0041_deployment_deploy_approval",
        Step::Sql(include_str!(
            "migrations/0041_deployment_deploy_approval.sql"
        )),
    ),
    (
        // Each Environment's automatic deploy rule, signed by a Device.
        "0042_auto_deploy_rule",
        Step::Sql(include_str!("migrations/0042_auto_deploy_rule.sql")),
    ),
    (
        // Each Environment's preview rule, signed by a Device.
        "0043_preview_rule",
        Step::Sql(include_str!("migrations/0043_preview_rule.sql")),
    ),
    (
        // The review a person signed for a preview Deployment's commit.
        "0044_deployment_preview_review",
        Step::Sql(include_str!(
            "migrations/0044_deployment_preview_review.sql"
        )),
    ),
    (
        // A build's receipt, image token and a person's approval of its commit, and a
        // Deployment that waits for that approval again once its builds end.
        "0045_commit_approvals",
        Step::Sql(include_str!("migrations/0045_commit_approvals.sql")),
    ),
    (
        // The teardown a person signed for what a Deployment or a removal takes off the
        // Servers.
        "0046_deployment_teardown",
        Step::Sql(include_str!("migrations/0046_deployment_teardown.sql")),
    ),
    (
        "0047_applied_region",
        Step::Sql(include_str!("migrations/0047_applied_region.sql")),
    ),
    (
        // The name each region shows as.
        "0048_region_name",
        Step::Sql(include_str!("migrations/0048_region_name.sql")),
    ),
    (
        // Each signed version a client posted, and what each Deployment ran.
        "0049_service_version",
        Step::Sql(include_str!("migrations/0049_service_version.sql")),
    ),
    (
        // For each Deployment a Device approved, the pins its approval named, as what it
        // ran.
        "0050_approved_pins",
        Step::Rust(|tx, _| crate::deployment::versions::record_approved(tx).map(|()| None)),
    ),
    (
        // Where each Volume's data began, as the approval that first mounted it minted it.
        "0051_volume_birth",
        Step::Sql(include_str!("migrations/0051_volume_birth.sql")),
    ),
    (
        // What a Server issued once its online check of a rule build passed.
        "0052_verified_build",
        Step::Sql(include_str!("migrations/0052_verified_build.sql")),
    ),
    (
        // The Server each Managed Volume's first copy goes to.
        "0053_volume_first_copy",
        Step::Sql(include_str!("migrations/0053_volume_first_copy.sql")),
    ),
    (
        // The parent each signed version names, so its parentless versions are found.
        "0054_service_version_parent",
        Step::Sql(include_str!("migrations/0054_service_version_parent.sql")),
    ),
    (
        // Registry logins sealed on a person's device, and none the Store can read.
        "0055_registry_login",
        Step::Rust(|tx, backend| {
            tx.batch(include_str!("migrations/0055_registry_login.sql"))?;
            tx.batch(match backend {
                Backend::Postgres => include_str!("migrations/0055_registry_login_postgres.sql"),
                Backend::Sqlite => include_str!("migrations/0055_registry_login_sqlite.sql"),
            })?;
            Ok(None)
        }),
    ),
    (
        // The Free receipt of each image a free Build loaded, which a copy of it carries.
        "0056_free_receipt",
        Step::Sql(include_str!("migrations/0056_free_receipt.sql")),
    ),
    (
        // Drop the 0.4 preview rule's table: a PR plan keeps its preview rule.
        "0057_preview_rule_gone",
        Step::Sql(include_str!("migrations/0057_preview_rule_gone.sql")),
    ),
    (
        "0058_deployment_step",
        Step::Sql(include_str!("migrations/0058_deployment_step.sql")),
    ),
    (
        "0059_deployment_cleanup",
        Step::Rust(|tx, _| {
            tx.batch(include_str!("migrations/0059_deployment_cleanup.sql"))?;
            #[derive(serde::Deserialize)]
            struct LegacyCleanup {
                cleanup_until: Option<i64>,
            }
            for row in tx.query(
                "SELECT id, run FROM config_deployment WHERE run LIKE '%\"cleanup_until\"%'",
                &[],
            )? {
                let legacy: LegacyCleanup = row.json(1, "Deployment cleanup deadline")?;
                if let Some(deadline) = legacy.cleanup_until {
                    tx.execute(
                        "UPDATE config_deployment SET cleanup_status = 'pending', cleanup_deadline = ?2
                         WHERE id = ?1 AND cleanup_status IS NULL",
                        &[row.text(0)?.into(), deadline.into()],
                    )?;
                }
            }
            Ok(None)
        }),
    ),
    (
        "0060_github_stop",
        Step::Sql(include_str!("migrations/0060_github_stop.sql")),
    ),
    (
        "0061_on_merge_gone",
        Step::Sql(include_str!("migrations/0061_on_merge_gone.sql")),
    ),
    (
        "0062_setup_commands_gone",
        Step::Sql(include_str!("migrations/0062_setup_commands_gone.sql")),
    ),
    (
        "0063_sync_gone",
        Step::Sql(include_str!("migrations/0063_sync_gone.sql")),
    ),
    (
        // Every Branch stands alone: it remembers its Parent's name as `copied_from`, a
        // preview its start-from, and each Live Node it read becomes a staged plain
        // value. Then the Branch table and Own Copies' sources go.
        "0064_environments_stand_alone",
        Step::Rust(|tx, _| {
            crate::stand_alone::migrate(tx)?;
            tx.batch(include_str!("migrations/0064_environments_stand_alone.sql"))?;
            Ok(None)
        }),
    ),
    (
        "0065_image_observation",
        Step::Sql(include_str!("migrations/0065_image_observation.sql")),
    ),
    (
        "0066_github_cohort",
        Step::Sql(include_str!("migrations/0066_github_cohort.sql")),
    ),
    (
        "0067_auto_deploy_rules",
        Step::Rust(|tx, _| {
            tx.batch(include_str!("migrations/0067_auto_deploy_rules.sql"))?;
            crate::auto_rule::move_kept_rules_to_rule_ids(tx)?;
            tx.batch("DROP TABLE config_auto_deploy_rule;")?;
            Ok(None)
        }),
    ),
    (
        "0068_tag_delivery",
        Step::Sql(include_str!("migrations/0068_tag_delivery.sql")),
    ),
    (
        "0069_selected_commit",
        Step::Sql(include_str!("migrations/0069_selected_commit.sql")),
    ),
    (
        "0070_free_receipt_gone",
        Step::Sql(include_str!("migrations/0070_free_receipt_gone.sql")),
    ),
    (
        "0071_environment_asks",
        Step::Sql(include_str!("migrations/0071_environment_asks.sql")),
    ),
    (
        "0072_removal_trash",
        Step::Sql(include_str!("migrations/0072_removal_trash.sql")),
    ),
    (
        "0073_environment_asks_inherit",
        Step::Sql(include_str!("migrations/0073_environment_asks_inherit.sql")),
    ),
    (
        // When its Organization last forgot its Cluster: a move staged before then has
        // nothing left to move.
        "0074_cluster_forgotten_at",
        Step::Sql(include_str!("migrations/0074_cluster_forgotten_at.sql")),
    ),
    (
        "0075_volume_forgotten_birth",
        Step::Sql(include_str!("migrations/0075_volume_forgotten_birth.sql")),
    ),
    (
        "0076_environment_applied",
        Step::Sql(include_str!("migrations/0076_environment_applied.sql")),
    ),
    (
        "0077_staged",
        Step::Sql(include_str!("migrations/0077_staged.sql")),
    ),
    (
        "0078_project_created",
        Step::Sql(include_str!("migrations/0078_project_created.sql")),
    ),
];

enum Step {
    /// A script of parameterless statements.
    Sql(&'static str),
    /// Rust run inside the migrating transaction, for what SQL alone cannot convert,
    /// with what converting Conditional Syncs did when it is that step.
    Rust(fn(&mut dyn Tx, Backend) -> Result<Option<Converted>, RpcError>),
}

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
    /// Open `url` (`postgres://…`, `sqlite:PATH` or `sqlite::memory:`) and apply
    /// pending migrations, with what converting Conditional Syncs did when this open
    /// was the one that converted them.
    pub(crate) fn open(url: &str) -> Result<(Self, Option<Converted>), RpcError> {
        Self::open_with(url, MIGRATIONS)
    }

    /// Open `url` with only the migrations up to and including `last` applied, as a
    /// Store from before the later ones was.
    #[cfg(test)]
    pub(crate) fn open_through(url: &str, last: &str) -> Result<Self, RpcError> {
        let end = MIGRATIONS
            .iter()
            .position(|(name, _)| *name == last)
            .expect("a known migration");
        Self::open_with(url, MIGRATIONS.get(..=end).expect("a known migration"))
            .map(|(storage, _)| storage)
    }

    fn open_with(
        url: &str,
        migrations: &[(&str, Step)],
    ) -> Result<(Self, Option<Converted>), RpcError> {
        if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            let storage = Self::Postgres(Box::new(pg::Postgres::open(url)?));
            let converted = storage.write(|tx| {
                // Processes opening one database at once migrate it one at a time.
                tx.execute("SELECT pg_advisory_xact_lock(1225)", &[])?;
                migrate(tx, Backend::Postgres, migrations)
            })?;
            return Ok((storage, converted));
        }
        let Some(path) = url.strip_prefix("sqlite:") else {
            return Err(error::invalid(
                "Expected a Config Store URL starting with postgres:// or sqlite:",
                serde_json::Value::Null,
            ));
        };
        let sqlite = sqlite::Sqlite::open(path)?;
        // A migration may rebuild a table others reference: dropping the old one must
        // cascade into none of them, and a pragma cannot change mid-transaction.
        sqlite.foreign_keys(false)?;
        let storage = Self::Sqlite(sqlite);
        let converted = storage.write(|tx| migrate(tx, Backend::Sqlite, migrations));
        if let Self::Sqlite(sqlite) = &storage {
            sqlite.foreign_keys(true)?;
        }
        Ok((storage, converted?))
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
        .filter(|name| MIGRATIONS.iter().all(|(known, _)| known != name))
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

fn migrate(
    tx: &mut dyn Tx,
    backend: Backend,
    migrations: &[(&str, Step)],
) -> Result<Option<Converted>, RpcError> {
    let mut converted = None;
    tx.execute(
        "CREATE TABLE IF NOT EXISTS config_migration (name TEXT PRIMARY KEY)",
        &[],
    )?;
    for (name, step) in migrations {
        let applied = tx.query(
            "SELECT name FROM config_migration WHERE name = ?1",
            &[(*name).into()],
        )?;
        if !applied.is_empty() {
            continue;
        }
        match step {
            Step::Sql(sql) => tx.batch(sql)?,
            Step::Rust(step) => converted = step(tx, backend)?.or(converted),
        }
        tx.execute(
            "INSERT INTO config_migration (name) VALUES (?1)",
            &[(*name).into()],
        )?;
    }
    Ok(converted)
}

#[cfg(test)]
mod mixed_version_tests {
    use ployz_core::{RpcError, RpcErrorCode};

    use super::{Step, Storage};
    use crate::error;

    /// A newer Ployz's migration that older SQL breaks on, as 0021's `listed` broke
    /// 0.3.0-beta.6's: every insert must now fill `future`.
    const REQUIRED_COLUMN: &[(&str, Step)] = &[(
        "9999_required_column",
        Step::Sql(
            "CREATE TABLE new_config_create (id TEXT PRIMARY KEY, organization_id TEXT NOT NULL, \
             command TEXT NOT NULL, written TEXT NOT NULL, future TEXT NOT NULL); \
             INSERT INTO new_config_create SELECT id, organization_id, command, written, '' \
             FROM config_create; \
             DROP TABLE config_create; \
             ALTER TABLE new_config_create RENAME TO config_create;",
        ),
    )];

    /// A newer Ployz's migration that drops a column older SQL still reads.
    const DROPPED_COLUMN: &[(&str, Step)] = &[(
        "9999_dropped_column",
        Step::Sql("ALTER TABLE config_create DROP COLUMN written;"),
    )];

    /// A newer Ployz's migration that drops a table older SQL still reads.
    const DROPPED_TABLE: &[(&str, Step)] =
        &[("9999_dropped_table", Step::Sql("DROP TABLE config_create;"))];

    /// A Store opened by this Ployz on a database `newer` migrated past it.
    fn older_store(newer: &[(&str, Step)]) -> (tempfile::TempDir, Storage) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite:{}", dir.path().join("store.db").display());
        drop(Storage::open(&url).unwrap());
        drop(Storage::open_with(&url, newer).unwrap());
        let (older, _) = Storage::open(&url).unwrap();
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
        let (store, _) = Storage::open(&url).unwrap();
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
        let (current, _) = Storage::open(&url).unwrap();
        let failed = create(&current, None).unwrap_err();
        assert_eq!(failed.code, RpcErrorCode::Internal);
        assert_eq!(
            failed.message,
            "Config Store storage failed: NOT NULL constraint failed: config_create.command"
        );
        assert!(failed.cause.is_empty());
    }

    /// A Cloud from before 0024 still running beside one that migrated their shared
    /// database: its Store opens it, skipping the migration it doesn't know, and every
    /// Deployment it admits leaves `admitted_by_user` NULL, which reads by name.
    #[test]
    fn a_store_from_before_admitted_by_user_opens_a_database_migrated_past_it() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite:{}", dir.path().join("store.db").display());
        drop(Storage::open(&url).unwrap());
        let older = Storage::open_through(&url, "0023_build_server").unwrap();
        let migrated = older
            .read(|tx| {
                tx.query(
                    "SELECT name FROM config_migration WHERE name = ?1",
                    &["0024_deployment_admitted_by_user".into()],
                )
            })
            .unwrap();
        assert_eq!(migrated.len(), 1);
    }

    #[test]
    fn an_environment_that_allowed_agents_keeps_it_once_settings_follow_the_organization() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite:{}", dir.path().join("store.db").display());
        let project = "00000000-0000-4000-8000-000000000001";
        let (production, staging) = (
            "00000000-0000-4000-8000-000000000002",
            "00000000-0000-4000-8000-000000000003",
        );
        let older = Storage::open_through(&url, "0072_removal_trash").unwrap();
        older
            .write(|tx| {
                tx.execute(
                    "INSERT INTO config_project (id, organization_id, name, default_environment_id) \
                     VALUES (?1, 'org', 'shop', ?2)",
                    &[project.into(), production.into()],
                )?;
                for (id, name, agents) in [(production, "production", "allow"), (staging, "staging", "ask")] {
                    tx.execute(
                        "INSERT INTO config_environment (id, organization_id, project_id, name, \
                         working_revision, working, agent_deploys) \
                         VALUES (?1, 'org', ?2, ?3, 1, '{}', ?4)",
                        &[id.into(), project.into(), name.into(), agents.into()],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        drop(older);
        let settings = Storage::open(&url)
            .unwrap()
            .0
            .read(|tx| {
                tx.query(
                    "SELECT name, agent_deploys, destructive_deploys FROM config_environment \
                     ORDER BY name",
                    &[],
                )
            })
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row.text(0).unwrap().to_owned(),
                    row.optional_text(1).unwrap().map(str::to_owned),
                    row.optional_text(2).unwrap().map(str::to_owned),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            settings,
            [
                ("production".to_owned(), Some("allow".to_owned()), None),
                ("staging".to_owned(), None, None),
            ]
        );
    }
}
