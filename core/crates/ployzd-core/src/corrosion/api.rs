//! One local SQLite connection. Each mutation, its publication counter and
//! any accepted declarations commit together.
use super::Error;
use ployz_mesh_lab::catalog;
use rusqlite::{Connection, params_from_iter, types::Value as Parameter};
use serde_json::Value;
use std::{path::Path, sync::Arc};
use tokio::sync::Mutex;

#[derive(Clone, Debug)]
pub(crate) struct Statement {
    pub(crate) query: String,
    pub(crate) params: Vec<Value>,
}
impl Statement {
    pub(crate) fn new(query: impl Into<String>, params: impl IntoIterator<Item = Value>) -> Self {
        Self {
            query: query.into(),
            params: params.into_iter().collect(),
        }
    }
    fn parameters(&self) -> rusqlite::Result<Vec<Parameter>> {
        self.params
            .iter()
            .map(|p| match p {
                Value::Null => Ok(Parameter::Null),
                Value::Bool(v) => Ok(Parameter::Integer(i64::from(*v))),
                Value::String(v) => Ok(Parameter::Text(v.clone())),
                Value::Number(v) => v
                    .as_i64()
                    .map(Parameter::Integer)
                    .ok_or(rusqlite::Error::InvalidQuery),
                Value::Array(_) | Value::Object(_) => Err(rusqlite::Error::InvalidQuery),
            })
            .collect()
    }
    pub(super) fn write(&self, db: &Connection) -> rusqlite::Result<usize> {
        db.execute(&self.query, params_from_iter(self.parameters()?))
    }

    pub(super) fn read<T>(&self, db: &Connection) -> rusqlite::Result<Vec<T>>
    where
        T: for<'a> TryFrom<&'a rusqlite::Row<'a>, Error = rusqlite::Error>,
    {
        db.prepare_cached(&self.query)?
            .query_map(params_from_iter(self.parameters()?), |row| row.try_into())?
            .collect()
    }
}

fn failed(cause: impl std::fmt::Display) -> Error {
    Error::Api(cause.to_string())
}

#[derive(Clone)]
pub struct ApiClient(Handle);

#[derive(Clone)]
enum Handle {
    Local(Arc<Mutex<Connection>>),
    #[cfg(any(test, feature = "test-support"))]
    Memory(super::fake_cluster::FakeCluster),
}

impl ApiClient {
    pub fn open(path: &Path, expected: ployz_core::MachineId) -> Result<Self, Error> {
        let plan = ployz_mesh_lab::cutover::Plan::load(path).map_err(failed)?;
        plan.verify_active(path).map_err(failed)?;
        if plan.own(path).map_err(failed)?.member.id != expected.as_str() {
            return Err(Error::Protocol("wrong Machine for this catalog".into()));
        }
        let db = catalog::connect(&path.join(catalog::DATABASE)).map_err(failed)?;
        catalog::check_binding(path, &plan, &db).map_err(failed)?;
        catalog::only_local_writes(&db).map_err(failed)?;
        Ok(Self(Handle::Local(Arc::new(Mutex::new(db)))))
    }

    /// # Errors
    /// Refuse an import the installed daemon could not serve under its existing authority.
    pub async fn check_frozen(data_dir: &Path) -> Result<(), Error> {
        use super::{ClusterSealing, ReplicatedStore};
        use crate::machine::{LocalMachineBody, LocalMachineRecord};
        use crate::sealing_key::SealingKey;

        let record: LocalMachineRecord =
            serde_json::from_slice(&std::fs::read(data_dir.join("machine.json"))?)
                .map_err(|_| failed("cannot read the local Machine record"))?;
        let LocalMachineBody::Participating { machine, .. } = record.body() else {
            return Err(failed("finish enrollment or reset before switching"));
        };
        let db = Connection::open_with_flags(
            data_dir.join("mesh/legacy.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let store = ReplicatedStore::new(Self(Handle::Local(Arc::new(Mutex::new(db)))));
        let roster = store.machines().await?;
        let listed = roster.observations.iter().map(|peer| peer.id).collect();
        if !roster.incomplete_ids.is_empty()
            || !record.unlisted_members(&listed).is_empty()
            || roster
                .observations
                .iter()
                .any(|peer| !record.trusts_member(peer))
        {
            return Err(failed(
                "settle all membership approvals and removals before switching",
            ));
        }
        let Some(row) = roster
            .observations
            .iter()
            .find(|peer| peer.id == machine.id)
        else {
            return Err(failed("the approved roster lacks this Machine"));
        };
        if row.runtime.management_identity != Some(record.management_secret().public_key())
            || row.join_approval != machine.join_approval
        {
            return Err(failed("different local identity or admission"));
        }
        let network = store
            .cluster_network()
            .await?
            .ok_or_else(|| failed("missing Cluster network"))?;
        if record
            .cluster_network()
            .is_some_and(|local| local != network)
        {
            return Err(failed("different Cluster network"));
        }
        let held = SealingKey::load(data_dir)?.map(|key| key.public_key());
        match store.cluster_sealing(record.recovery_seed()).await? {
            ClusterSealing::Published { key, .. } if Some(key) == held => Ok(()),
            ClusterSealing::Unsealed if held.is_none() => Ok(()),
            ClusterSealing::Unsealed
            | ClusterSealing::Published { .. }
            | ClusterSealing::AwaitsRecovery(_) => Err(failed(
                "finish Sealing Key distribution or recovery before switching",
            )),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn memory(fixture: super::fake_cluster::FakeCluster) -> Self {
        Self(Handle::Memory(fixture))
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let mut db = match &self.0 {
            Handle::Local(db) => db.clone().lock_owned().await,
            #[cfg(any(test, feature = "test-support"))]
            Handle::Memory(fixture) => return fixture.with(work),
        };
        tokio::task::spawn_blocking(move || work(&mut db))
            .await
            .map_err(failed)?
    }

    pub(crate) async fn execute(
        &self,
        statements: impl IntoIterator<Item = Statement>,
    ) -> Result<(), Error> {
        self.execute_counted(statements).await.map(drop)
    }
    pub(crate) async fn execute_counted(
        &self,
        statements: impl IntoIterator<Item = Statement>,
    ) -> Result<Vec<usize>, Error> {
        let batch = statements.into_iter().collect::<Vec<_>>();
        #[cfg(any(test, feature = "test-support"))]
        if let Handle::Memory(fixture) = &self.0 {
            return fixture.transaction(batch);
        }
        self.run(move |db| {
            catalog::edit(db, |tx| {
                batch.into_iter().map(|s| Ok(s.write(tx)?)).collect()
            })
            .map_err(|error| match error.downcast::<rusqlite::Error>() {
                Ok(sql) => Error::Storage(sql),
                Err(other) => failed(other),
            })
        })
        .await
    }
    pub(crate) async fn query<T>(&self, statement: Statement) -> Result<Vec<T>, Error>
    where
        T: for<'a> TryFrom<&'a rusqlite::Row<'a>, Error = rusqlite::Error> + Send + 'static,
    {
        self.snapshot([statement], |db, [s]| s.read(db)).await
    }

    pub(super) async fn snapshot<T: Send + 'static, const N: usize>(
        &self,
        statements: [Statement; N],
        read: impl FnOnce(&Connection, [Statement; N]) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, Error> {
        super::within_io_timeout(async {
            let batch = move |db: &mut Connection, statements| {
                let tx = db.transaction()?;
                let result = read(&tx, statements)?;
                tx.commit()?;
                Ok(result)
            };
            #[cfg(any(test, feature = "test-support"))]
            if let Handle::Memory(fixture) = &self.0 {
                return fixture.read(statements, batch).await;
            }
            self.run(move |db| batch(db, statements)).await
        })
        .await
    }

    pub(super) async fn stamp(&self) -> Result<Vec<i64>, Error> {
        #[cfg(any(test, feature = "test-support"))]
        if let Handle::Memory(fixture) = &self.0 {
            return fixture.with(|db| Ok(vec![i64::try_from(db.total_changes()).map_err(failed)?]));
        }
        self.run(|db| {
            let mut query = db.prepare_cached("SELECT revision FROM versions ORDER BY owner")?;
            Ok(query
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })
        .await
    }
}
