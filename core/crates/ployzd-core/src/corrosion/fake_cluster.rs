//! In-memory catalog for tests that exercise the application above replication.
use super::{
    ApiClient, Error, ReplicatedStore, api::Statement, store::SEALING_AWAITS_RECOVERY_CLUSTER_KEY,
};
use rusqlite::Connection;
use serde_json::json;
use std::sync::{Arc, Mutex};

const NETWORK_KEY: &str = "network";
const DEFAULT_NETWORK: &str = "10.210.0.0/16";

#[must_use]
pub fn corrosion_db() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    versions(&db);
    db.execute_batch(
        "CREATE TRIGGER remember AFTER DELETE ON machines BEGIN
        INSERT OR IGNORE INTO removed(id) VALUES(OLD.id);
    END;",
    )
    .unwrap();
    db
}

pub fn versions(db: &Connection) {
    db.execute_batch(
        "CREATE TABLE removed(id TEXT PRIMARY KEY);
        CREATE TABLE local(id TEXT PRIMARY KEY);
        CREATE TABLE versions(owner TEXT PRIMARY KEY, revision INTEGER NOT NULL, digest TEXT);",
    )
    .unwrap();
}

/// Holds one answer of the fake, as `FakeCluster::hold_query` does.
#[derive(Clone, Default)]
pub struct QueryHold(Arc<Mutex<Option<HeldQuery>>>);

struct HeldQuery {
    query: String,
    nth: usize,
    gate: Arc<tokio::sync::Barrier>,
}

impl QueryHold {
    /// Hold the answer to the `nth` run of `query` from now, read before the hold, until the
    /// returned gate is waited on twice: once to see it held, once to release it.
    #[must_use]
    pub fn hold(&self, query: &str, nth: usize) -> Arc<tokio::sync::Barrier> {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *self.0.lock().unwrap() = Some(HeldQuery {
            query: query.to_owned(),
            nth,
            gate: Arc::clone(&gate),
        });
        gate
    }

    fn due(&self, query: &str) -> Option<Arc<tokio::sync::Barrier>> {
        let mut held = self.0.lock().unwrap();
        let due = held.as_mut().is_some_and(|held| {
            if held.query == query {
                held.nth -= 1;
            }
            held.nth == 0
        });
        if due {
            held.take().map(|held| held.gate)
        } else {
            None
        }
    }
}

type Inspect = Arc<dyn Fn(&Connection, &Statement) -> Result<(), Error> + Send + Sync>;

struct Cluster {
    db: Connection,
    offline: bool,
    hold: QueryHold,
    snapshots_fail: bool,
    snapshot_reads: usize,
    inspect: Option<Inspect>,
    written: Option<Inspect>,
}

impl Cluster {
    fn new(db: Connection) -> Self {
        Self {
            db,
            offline: false,
            hold: QueryHold::default(),
            snapshots_fail: false,
            snapshot_reads: 0,
            inspect: None,
            written: None,
        }
    }

    fn ensure_online(&self) -> Result<(), Error> {
        if self.offline {
            return Err(Error::Io(std::io::ErrorKind::TimedOut.into()));
        }
        Ok(())
    }

    fn with_network(self) -> Self {
        self.db
            .execute(
                "INSERT INTO cluster (key, value) VALUES (?, ?)",
                [NETWORK_KEY, DEFAULT_NETWORK],
            )
            .unwrap();
        self
    }

    fn write(&mut self, sql: &str, params: impl rusqlite::Params) {
        self.db.execute(sql, params).unwrap();
    }
}
#[derive(Clone)]
pub struct FakeCluster {
    cluster: Arc<Mutex<Cluster>>,
}

impl FakeCluster {
    fn new(cluster: Cluster) -> Self {
        Self {
            cluster: Arc::new(Mutex::new(cluster)),
        }
    }

    #[must_use]
    pub fn start() -> Self {
        Self::new(Cluster::new(corrosion_db()).with_network())
    }

    #[must_use]
    pub fn store(&self) -> ReplicatedStore {
        ReplicatedStore::new(ApiClient::memory(self.clone()))
    }

    pub fn stop(&self) {
        self.cluster.lock().unwrap().offline = true;
    }
    pub fn restart(&self) {
        self.cluster.lock().unwrap().offline = false;
    }

    pub(super) fn with<T>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut cluster = self.cluster.lock().unwrap();
        cluster.ensure_online()?;
        work(&mut cluster.db)
    }

    pub(super) fn transaction(&self, batch: Vec<Statement>) -> Result<Vec<usize>, Error> {
        let cluster = self.cluster.lock().unwrap();
        cluster.ensure_online()?;
        let tx = cluster.db.unchecked_transaction()?;
        let changes = batch
            .iter()
            .map(|s| s.write(&tx))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.commit()?;
        if let Some(after) = &cluster.written {
            for s in &batch {
                after(&cluster.db, s)?;
            }
        }
        Ok(changes)
    }

    pub(super) async fn read<T, const N: usize>(
        &self,
        statements: [Statement; N],
        batch: impl FnOnce(&mut Connection, [Statement; N]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let (gate, result) = {
            let mut cluster = self.cluster.lock().unwrap();
            cluster.ensure_online()?;
            let mut gate = None;
            for s in &statements {
                if let Some(before) = &cluster.inspect {
                    before(&cluster.db, s)?;
                }
                if s.params.is_empty() && s.query.contains("FROM containers") {
                    cluster.snapshot_reads += 1;
                    if cluster.snapshots_fail {
                        return Err(Error::Api("failed snapshot".into()));
                    }
                }
                gate = gate.or_else(|| cluster.hold.due(&s.query));
            }
            (gate, batch(&mut cluster.db, statements))
        };
        if let Some(gate) = gate {
            gate.wait().await;
            gate.wait().await;
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn update(&self, apply: impl FnOnce(&rusqlite::Transaction<'_>)) {
        let mut cluster = self.cluster.lock().unwrap();
        let tx = cluster.db.transaction().unwrap();
        apply(&tx);
        tx.commit().unwrap();
    }

    #[cfg(test)]
    pub(crate) fn observe(&self, before: Inspect, after: Inspect) {
        let mut cluster = self.cluster.lock().unwrap();
        cluster.inspect = Some(before);
        cluster.written = Some(after);
    }

    /// Fail every read of the whole Container table, as a snapshot does.
    pub fn fail_snapshots(&self, fail: bool) {
        self.cluster.lock().unwrap().snapshots_fail = fail;
    }

    #[must_use]
    pub fn snapshot_reads(&self) -> usize {
        self.cluster.lock().unwrap().snapshot_reads
    }

    /// Hold the answer to the `nth` run of `query`, read before the hold, until the
    /// returned gate is waited on twice: once to see it held, once to release it.
    #[must_use]
    pub fn hold_query(&self, query: &str, nth: usize) -> Arc<tokio::sync::Barrier> {
        self.cluster.lock().unwrap().hold.hold(query, nth)
    }

    /// Run one write against the stand-in's tables, as another Machine's replicated write
    /// lands, even while the stand-in is stopped.
    pub fn write(&self, sql: &str, params: impl rusqlite::Params) {
        self.cluster.lock().unwrap().write(sql, params);
    }

    /// Write a Machine row whose document has not fully replicated.
    pub fn write_incomplete_machine(&self, machine: &str) {
        self.cluster.lock().unwrap().write(
            "INSERT INTO machines (id, info) VALUES (?, '{}')",
            [machine],
        );
    }

    pub fn write_sealing_awaits_recovery(&self, key: &str) {
        self.cluster.lock().unwrap().write(
            "INSERT INTO cluster (key, value) VALUES (?, ?)",
            [SEALING_AWAITS_RECOVERY_CLUSTER_KEY, key],
        );
    }
}

#[must_use]
pub fn unavailable() -> ReplicatedStore {
    let cluster = FakeCluster::start();
    cluster.stop();
    cluster.store()
}

#[must_use]
pub fn store() -> ReplicatedStore {
    FakeCluster::start().store()
}

#[must_use]
pub fn store_without_network() -> ReplicatedStore {
    identity_store(corrosion_db())
}

pub fn identity_store(db: Connection) -> ReplicatedStore {
    FakeCluster::new(Cluster::new(db)).store()
}

pub fn held_identity_store(db: Connection) -> (ReplicatedStore, QueryHold) {
    let cluster = Cluster::new(db);
    let hold = cluster.hold.clone();
    (FakeCluster::new(cluster).store(), hold)
}
const OLDER_GUARDED_UPSERT: &str = "INSERT INTO machines (id, info) SELECT ?1, ?2 \
     WHERE EXISTS (SELECT 1 FROM machines WHERE id = ?1) \
     OR NOT EXISTS (SELECT 1 FROM cluster \
                    WHERE key LIKE 'forgotten:%' AND value = ?1) \
     ON CONFLICT (id) DO UPDATE SET info = excluded.info";

/// Write `machine`'s row as v0.3.11 to v0.3.16 wrote both a self-publish and a
/// Register: with [`OLDER_GUARDED_UPSERT`], so without the `self_published` mark.
pub async fn store_as_an_older_daemon(store: &ReplicatedStore, machine: &ployz_core::Machine) {
    store
        .api()
        .execute([super::api::Statement::new(
            OLDER_GUARDED_UPSERT,
            [
                json!(machine.id),
                json!(serde_json::to_string(machine).unwrap()),
            ],
        )])
        .await
        .unwrap();
}
