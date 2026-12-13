use super::ReplicatedStore;
use crate::corrosion::{Error, Statement};
use ployz_core::MachineId;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn never_held_sql(id: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM removed WHERE id={id}) AND NOT EXISTS (SELECT 1 FROM machines WHERE id={id})"
    )
}

impl ReplicatedStore {
    pub(crate) async fn held_another_machine(&self, own: &MachineId) -> Result<bool, Error> {
        let query = self
            .api
            .query::<(String,)>(Statement::new(
                "SELECT id FROM (SELECT id FROM machines UNION ALL SELECT id FROM removed)
             WHERE id != ? LIMIT 1",
                [own.to_string()],
            ))
            .await?;
        Ok(!query.is_empty())
    }

    pub(crate) async fn removed_machines(
        &self,
        ids: &[MachineId],
    ) -> Result<BTreeSet<MachineId>, Error> {
        if ids.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut removed = BTreeSet::new();
        let rows = self
            .api
            .query::<(String,)>(Statement::new("SELECT id FROM removed", []))
            .await?;
        for (id,) in rows {
            let machine = MachineId::parse(&id)?;
            if ids.contains(&machine) {
                removed.insert(machine);
            }
        }
        Ok(removed)
    }

    pub async fn version(&self) -> Result<BTreeMap<String, i64>, Error> {
        Ok(self
            .api
            .query(Statement::new("SELECT owner, revision FROM versions", []))
            .await?
            .into_iter()
            .collect())
    }

    pub(crate) async fn catch_up(&self, target: &BTreeMap<String, i64>) -> Result<(), Error> {
        for (owner, version) in target {
            MachineId::parse(owner)
                .map_err(|_| Error::InvalidCatchUpTarget("invalid Machine id"))?;
            if *version < 0 {
                return Err(Error::InvalidCatchUpTarget("negative publication version"));
            }
        }
        loop {
            match self.version().await {
                Ok(here)
                    if target
                        .iter()
                        .all(|(owner, needed)| here.get(owner).unwrap_or(&0) >= needed) =>
                {
                    return Ok(());
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::debug!(error = %ployz_core::error_chain::inline(&error), "reading owner revisions")
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    }
}
