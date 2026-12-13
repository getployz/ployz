//! A version denotes a complete owner publication already installed locally.
use super::{ReplicatedStore, text};
use crate::corrosion::{Error, Statement};
use ployz_core::MachineId;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn never_held_sql(id: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM removed WHERE id={id}) AND NOT EXISTS (SELECT 1 FROM machines WHERE id={id})"
    )
}

impl ReplicatedStore {
    pub(crate) async fn local_actor(&self) -> Result<String, Error> {
        let row = self
            .api
            .query(Statement::new("SELECT id FROM local", []))
            .await?;
        let rows = row.rows(["id"])?;
        let [[id]] = rows.as_slice() else {
            return Err(Error::Protocol("missing Machine identity".into()));
        };
        Ok(text(id, "Machine id")?.to_owned())
    }
    pub(crate) async fn held_another_machine(&self, own: &MachineId) -> Result<bool, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT id FROM (SELECT id FROM machines UNION ALL SELECT id FROM removed)
             WHERE id != ? LIMIT 1",
                [json!(own)],
            ))
            .await?;
        Ok(!query.rows(["id"])?.is_empty())
    }
    pub(crate) async fn removed_machines(
        &self,
        ids: &[MachineId],
    ) -> Result<BTreeSet<MachineId>, Error> {
        let mut removed = BTreeSet::new();
        let rows = self
            .api
            .query(Statement::new("SELECT id FROM removed", []))
            .await?;
        for [id] in rows.rows(["id"])? {
            let machine = MachineId::parse(text(&id, "removed Machine id")?)?;
            if ids.contains(&machine) {
                removed.insert(machine);
            }
        }
        Ok(removed)
    }
    pub async fn version(&self) -> Result<BTreeMap<String, i64>, Error> {
        self.api
            .query(Statement::new("SELECT owner,revision FROM versions", []))
            .await?
            .rows(["owner", "revision"])?
            .into_iter()
            .map(|[id, n]| {
                Ok((
                    text(&id, "owner")?.to_owned(),
                    n.as_i64()
                        .ok_or_else(|| Error::Protocol("invalid publication version".into()))?,
                ))
            })
            .collect()
    }
    pub(crate) async fn has_reached_version(
        &self,
        target: &BTreeMap<String, i64>,
    ) -> Result<bool, Error> {
        let installed = self.version().await?;
        for (actor, version) in target {
            let machine = MachineId::parse(actor)
                .map_err(|_| Error::InvalidCatchUpTarget("invalid Machine id"))?;
            if *version < 0 {
                return Err(Error::InvalidCatchUpTarget("negative publication version"));
            }
            if installed.get(machine.as_str()).copied().unwrap_or_default() < *version {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
