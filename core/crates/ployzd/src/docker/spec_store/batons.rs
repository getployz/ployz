use ployz_core::{
    VolumeOrigin,
    authority::StepDigest,
    baton::{KeptBaton, MachineIds, Record, ServiceBirth},
};
use ployz_decide::baton::PassedOverMark;
use ployz_decide::volume_admit::{self, Create, DeleteRefused, End, Entry, Refused, Tag};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Error, MachineSpecStore};

type LedgerEntry = Entry<StepDigest>;

impl MachineSpecStore {
    /// Every Baton record this Machine keeps.
    ///
    /// # Errors
    /// The database's, and a row this store wrote that no longer decodes.
    pub async fn batons(&self) -> Result<Vec<KeptBaton>, Error> {
        self.run(|connection| {
            let mut statement =
                connection.prepare("SELECT birth, record FROM batons ORDER BY birth")?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(birth, record)| {
                    Ok(KeptBaton {
                        birth: serde_json::from_str(&birth)?,
                        record: ployz_core::baton::kept_record(&record)?,
                    })
                })
                .collect()
        })
        .await
    }

    pub async fn keep_baton(
        &self,
        birth: &ServiceBirth,
        record: &Record<MachineIds>,
    ) -> Result<(), Error> {
        let (birth, record) = (
            serde_json::to_string(birth)?,
            serde_json::to_string(record)?,
        );
        self.write(move |connection| {
            connection.execute(
                "INSERT INTO batons (birth, record) VALUES (?1, ?2) ON CONFLICT (birth) DO UPDATE SET record = excluded.record",
                params![birth, record],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn passed_over(
        &self,
        birth: &ServiceBirth,
    ) -> Result<Vec<PassedOverMark<MachineIds>>, Error> {
        let birth = serde_json::to_string(birth)?;
        self.run(move |connection| {
            let mut statement = connection
                .prepare("SELECT mark FROM passed_over WHERE birth = ?1 ORDER BY line")?;
            let marks = statement
                .query_map([birth], |row| row.get::<_, String>(0))?
                .map(|mark| Ok(serde_json::from_str(&mark?)?))
                .collect::<Result<Vec<_>, Error>>()?;
            Ok(marks)
        })
        .await
    }

    pub async fn mark_passed_over(
        &self,
        birth: &ServiceBirth,
        mark: &PassedOverMark<MachineIds>,
    ) -> Result<(), Error> {
        let (birth, line, mark) = (
            serde_json::to_string(birth)?,
            serde_json::to_string(&mark.line)?,
            serde_json::to_string(mark)?,
        );
        self.write(move |connection| {
            connection.execute(
                "INSERT INTO passed_over (birth, line, mark) VALUES (?1, ?2, ?3) ON CONFLICT (birth, line) DO UPDATE SET mark = excluded.mark",
                params![birth, line, mark],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_passed_over(
        &self,
        birth: &ServiceBirth,
        mark: &PassedOverMark<MachineIds>,
    ) -> Result<(), Error> {
        let (birth, mark) = (serde_json::to_string(birth)?, serde_json::to_string(mark)?);
        self.write(move |connection| {
            connection.execute(
                "DELETE FROM passed_over WHERE birth = ?1 AND mark = ?2",
                params![birth, mark],
            )?;
            Ok(())
        })
        .await
    }

    /// Record that a root of `origin` is here, as a Create or a Deploy's Prepare finds or
    /// makes it, and answer what the ledger's check would decide. Only a birth the ledger
    /// never held becomes Ready; an ended one stays ended.
    ///
    /// # Errors
    /// The database's.
    pub async fn note_root(&self, origin: VolumeOrigin) -> Result<Result<Create, Refused>, Error> {
        self.write(move |connection| {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let decided = volume_admit::create(entry(&transaction, origin)?.as_ref(), Tag::New);
            if decided == Ok(Create::Make) {
                keep(&transaction, origin, &Entry::Ready)?;
            }
            transaction.commit()?;
            Ok(decided)
        })
        .await
    }

    /// Record that `origin`'s root went to Trash, and answer what the ledger's check would
    /// have decided before it went. The birth ends here either way.
    ///
    /// # Errors
    /// The database's.
    pub async fn note_trashed(
        &self,
        origin: VolumeOrigin,
    ) -> Result<Result<(), DeleteRefused>, Error> {
        self.write(move |connection| {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let decided = volume_admit::delete(entry(&transaction, origin)?.as_ref(), false);
            keep(&transaction, origin, &Entry::Ended(End::Trashed))?;
            transaction.commit()?;
            Ok(decided)
        })
        .await
    }
}

fn entry(connection: &Connection, origin: VolumeOrigin) -> Result<Option<LedgerEntry>, Error> {
    connection
        .query_row(
            "SELECT entry FROM births WHERE origin = ?1",
            [origin.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|entry| serde_json::from_str(&entry).map_err(Error::from))
        .transpose()
}

fn keep(connection: &Connection, origin: VolumeOrigin, entry: &LedgerEntry) -> Result<(), Error> {
    connection.execute(
        "INSERT INTO births (origin, entry) VALUES (?1, ?2) ON CONFLICT (origin) DO UPDATE SET entry = excluded.entry",
        params![origin.to_string(), serde_json::to_string(entry)?],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        BirthNonce, DeploymentLogId, MachineId, Namespace, VolumeOrigin,
        authority::Timestamp,
        baton::{Held, KeptBaton, Mount, Number, Record, ServiceBirth},
    };
    use ployz_decide::volume_admit::{Create, DeleteRefused, Refused};

    use super::MachineSpecStore;

    async fn store() -> (std::path::PathBuf, MachineSpecStore) {
        let path = std::env::temp_dir()
            .join(format!("ployzd-batons-{}", MachineId::random()))
            .join(MachineSpecStore::FILE);
        let store = MachineSpecStore::open(&path).await.unwrap();
        (path, store)
    }

    fn origin(digit: char) -> VolumeOrigin {
        VolumeOrigin::parse(&digit.to_string().repeat(64)).unwrap()
    }

    #[tokio::test]
    async fn a_baton_record_survives_a_reopen() {
        let (path, store) = store().await;
        let birth = ServiceBirth {
            namespace: Namespace::parse("app").unwrap(),
            made_at: Timestamp::from_millis(1_700_000_000_000).unwrap(),
            nonce: BirthNonce::parse(&"0".repeat(32)).unwrap(),
        };
        let record = Record::Held(Held {
            never_started: false,
            number: Number::FIRST,
            branch: None,
            owner: DeploymentLogId::parse("run-1").unwrap(),
            volumes: vec![Mount {
                volume: origin('a'),
                point: None,
            }],
            started: Vec::new(),
            skipped: Vec::new(),
            fault: None,
            served: false,
            service: None,
            moved: false,
        });
        store.keep_baton(&birth, &record).await.unwrap();
        let mark = |holder: char, line: &str| ployz_decide::baton::PassedOverMark {
            branch: None,
            holder: MachineId::parse(holder.to_string().repeat(32)).unwrap(),
            line: ployz_core::authority::StepDigest::of(line),
        };
        store
            .mark_passed_over(&birth, &mark('b', "failover"))
            .await
            .unwrap();
        store
            .mark_passed_over(&birth, &mark('c', "later failover"))
            .await
            .unwrap();
        store
            .mark_passed_over(&birth, &mark('d', "failover"))
            .await
            .unwrap();
        drop(store);

        let reopened = MachineSpecStore::open(&path).await.unwrap();
        let mut kept = reopened.passed_over(&birth).await.unwrap();
        kept.sort_by_key(|mark| mark.holder);
        assert_eq!(
            kept,
            vec![mark('c', "later failover"), mark('d', "failover")]
        );
        reopened
            .clear_passed_over(&birth, &mark('b', "failover"))
            .await
            .unwrap();
        assert_eq!(reopened.passed_over(&birth).await.unwrap().len(), 2);
        reopened
            .clear_passed_over(&birth, &mark('d', "failover"))
            .await
            .unwrap();
        assert_eq!(
            reopened.passed_over(&birth).await.unwrap(),
            vec![mark('c', "later failover")]
        );
        assert_eq!(
            reopened.batons().await.unwrap(),
            vec![KeptBaton { birth, record }]
        );
    }

    #[tokio::test]
    async fn a_trashed_birth_stays_ended() {
        let (_, store) = store().await;
        assert_eq!(
            store.note_root(origin('a')).await.unwrap(),
            Ok(Create::Make)
        );
        assert_eq!(
            store.note_root(origin('a')).await.unwrap(),
            Ok(Create::Exists)
        );
        assert_eq!(store.note_trashed(origin('a')).await.unwrap(), Ok(()));
        assert_eq!(
            store.note_root(origin('a')).await.unwrap(),
            Err(Refused::Ended)
        );

        assert_eq!(
            store.note_trashed(origin('b')).await.unwrap(),
            Err(DeleteRefused::NotReady)
        );
        assert_eq!(
            store.note_root(origin('b')).await.unwrap(),
            Err(Refused::Ended)
        );
    }
}
