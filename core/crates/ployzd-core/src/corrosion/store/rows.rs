//! Runtime rows from Corrosion's change events: each observation table subscribed with
//! its base read's query, its cells decoded by the base read's own functions.

use std::{collections::BTreeSet, time::Duration};

use futures_util::Stream;
use tokio::time::Instant;

use ployz_core::{
    ContainerId, DockerVolumeId, DockerVolumeName, MachineId, Row, RowKind, RowOp, volume_key,
};
use serde_json::Value;

use super::{
    CERTIFICATES_QUERY, CONTAINERS_QUERY, VOLUMES_QUERY, certificate_host,
    decode::{decode_container, decode_volume, is_incomplete_document, text},
};
use crate::corrosion::{
    CertificateRow, Error, ReplicatedStore, Statement, Subscription, api::RowEvent,
    within_io_timeout,
};

/// A replicated table the runtime rows read from its change events.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RowTable {
    Containers,
    Volumes,
    Certificates,
}

impl RowTable {
    pub(crate) const ALL: [Self; 3] = [Self::Containers, Self::Volumes, Self::Certificates];

    pub(crate) fn kind(self) -> RowKind {
        match self {
            Self::Containers => RowKind::Container,
            Self::Volumes => RowKind::Volume,
            Self::Certificates => RowKind::Certificate,
        }
    }

    fn query(self) -> &'static str {
        match self {
            Self::Containers => CONTAINERS_QUERY,
            Self::Volumes => VOLUMES_QUERY,
            Self::Certificates => CERTIFICATES_QUERY,
        }
    }

    fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Containers => &["id", "machine_id", "container"],
            Self::Volumes => &["machine_id", "name", "volume"],
            Self::Certificates => &["hostname", "body"],
        }
    }

    /// The row these cells hold, read as the table's base read reads it.
    fn decode(self, cells: &[Value]) -> Decoded {
        match self {
            Self::Containers => {
                let [id, machine_id, encoded] = cells else {
                    return Decoded::Skipped;
                };
                let Some(id) = container_id(id) else {
                    return Decoded::Skipped;
                };
                let key = id.to_string();
                incomplete_on_error(
                    RowKind::Container,
                    key,
                    text(machine_id, "container Machine ID")
                        .and_then(|machine_id| {
                            decode_container(
                                &id,
                                machine_id,
                                text(encoded, "replicated container JSON")?,
                            )
                        })
                        .map(|decoded| decoded.map(Row::Container)),
                )
            }
            Self::Volumes => {
                let [machine_id, name, encoded] = cells else {
                    return Decoded::Skipped;
                };
                let Some(id) = volume_id(machine_id, name) else {
                    return Decoded::Skipped;
                };
                let key = volume_key(&id.machine_id, id.name.as_str());
                incomplete_on_error(
                    RowKind::Volume,
                    key,
                    text(encoded, "replicated volume JSON")
                        .and_then(|encoded| decode_volume(&id, encoded))
                        .map(|decoded| decoded.map(Row::Volume)),
                )
            }
            Self::Certificates => {
                let [hostname, encoded] = cells else {
                    return Decoded::Skipped;
                };
                let Some(hostname) = text(hostname, "certificate hostname")
                    .ok()
                    .and_then(certificate_host)
                else {
                    return Decoded::Skipped;
                };
                let key = hostname.to_string();
                let decoded = text(encoded, "certificate body").and_then(|encoded| {
                    if is_incomplete_document(encoded) {
                        return Ok(None);
                    }
                    CertificateRow::decode(encoded).map(Some)
                });
                match decoded {
                    Ok(Some(row)) => {
                        Decoded::Row(RowOp::Put(Row::Certificate(row.observation(hostname))))
                    }
                    Ok(None) => Decoded::Row(RowOp::Incomplete {
                        kind: RowKind::Certificate,
                        key,
                    }),
                    // The base read logs a certificate row it cannot decode and leaves it out.
                    Err(error) => {
                        tracing::warn!(
                            id = %key,
                            error = %ployz_core::error_chain::inline(&error),
                            "skipping certificate row"
                        );
                        Decoded::Absent { key }
                    }
                }
            }
        }
    }

    /// The key of the row these cells held, for a delete.
    fn key(self, cells: &[Value]) -> Option<String> {
        match (self, cells) {
            (Self::Containers, [id, ..]) => container_id(id).map(|id| id.to_string()),
            (Self::Volumes, [machine_id, name, ..]) => {
                volume_id(machine_id, name).map(|id| volume_key(&id.machine_id, id.name.as_str()))
            }
            (Self::Certificates, [hostname, ..]) => text(hostname, "certificate hostname")
                .ok()
                .and_then(certificate_host)
                .map(|hostname| hostname.to_string()),
            _ => None,
        }
    }
}

/// What one row's cells say.
#[expect(
    clippy::large_enum_variant,
    reason = "decoded once and moved on; most rows are puts"
)]
enum Decoded {
    /// A put, or an incomplete mark for a row that exists but does not decode.
    Row(RowOp),
    /// The base read leaves this row out, as if it were not there.
    Absent { key: String },
    /// The key itself won't parse; the row was logged and is left out.
    Skipped,
}

/// A table that fails its read on a row it cannot decode never reads that row as absent,
/// so the row's last good state stays and its key is marked.
fn incomplete_on_error(kind: RowKind, key: String, decoded: Result<Option<Row>, Error>) -> Decoded {
    match decoded {
        Ok(Some(row)) => Decoded::Row(RowOp::Put(row)),
        Ok(None) => Decoded::Row(RowOp::Incomplete { kind, key }),
        Err(error) => {
            tracing::warn!(
                id = %key,
                error = %ployz_core::error_chain::inline(&error),
                "runtime row does not decode; keeping its last good state"
            );
            Decoded::Row(RowOp::Incomplete { kind, key })
        }
    }
}

fn container_id(id: &Value) -> Option<ContainerId> {
    let parsed = text(id, "container ID").and_then(|id| Ok(ContainerId::parse(id)?));
    parsed
        .inspect_err(|error| {
            tracing::warn!(
                error = %ployz_core::error_chain::inline(error),
                "skipping container row"
            );
        })
        .ok()
}

fn volume_id(machine_id: &Value, name: &Value) -> Option<DockerVolumeId> {
    let parsed = (|| {
        Ok::<_, Error>(DockerVolumeId {
            machine_id: MachineId::parse(text(machine_id, "volume Machine ID")?)?,
            name: DockerVolumeName::parse(text(name, "Docker Volume name")?)?,
        })
    })();
    parsed
        .inspect_err(|error| {
            tracing::warn!(
                error = %ployz_core::error_chain::inline(error),
                "skipping volume row"
            );
        })
        .ok()
}

/// What changed in one table.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "most changes are one row; boxing each would only add an allocation"
)]
pub(crate) enum TableChange {
    /// The whole table, as each row's put or incomplete mark: the first snapshot, or a
    /// re-snapshot after Corrosion re-sent the query or the subscription reopened. A key
    /// a reader holds that this does not list is gone.
    Snapshot(Vec<RowOp>),
    /// One row was inserted, updated or deleted.
    Row(RowOp),
}

impl TableChange {
    /// The keys a snapshot lists.
    pub(crate) fn listed(ops: &[RowOp]) -> BTreeSet<String> {
        ops.iter()
            .filter_map(|op| match op {
                RowOp::Put(row) => Some(row.key()),
                RowOp::Del { key, .. } | RowOp::Incomplete { key, .. } => Some(key.clone()),
                RowOp::Unrecognized => None,
            })
            .collect()
    }
}

/// One table's subscription, read as row changes.
pub(crate) struct TableRows {
    table: RowTable,
    subscription: Subscription,
}

impl TableRows {
    pub(crate) fn follow(
        self,
        store: &ReplicatedStore,
        patience: Duration,
    ) -> impl Stream<Item = Result<(RowKind, TableChange), Error>> + '_ {
        const RETRY: Duration = Duration::from_secs(1);

        let table = self.table;
        futures_util::stream::try_unfold((self, true), move |(mut rows, first)| async move {
            let mut change = if first {
                rows.initial().await
            } else {
                rows.next().await
            };
            let deadline = Instant::now() + patience;
            while let Err(error) = change {
                tracing::warn!(
                    ?table,
                    error = %ployz_core::error_chain::inline(&error),
                    "runtime rows subscription dropped; reopening"
                );
                tokio::time::sleep(RETRY).await;
                change = match store.subscribe_rows(table).await {
                    Ok(reopened) => {
                        rows = reopened;
                        rows.initial().await
                    }
                    Err(error) => Err(error),
                };
                if Instant::now() >= deadline {
                    break;
                }
            }
            Ok(Some(((table.kind(), change?), (rows, false))))
        })
    }

    async fn initial(&mut self) -> Result<TableChange, Error> {
        within_io_timeout(async {
            let RowEvent::SnapshotBegan(columns) = self.subscription.next_row_event().await? else {
                return Err(Error::Protocol(
                    "missing initial subscription snapshot".into(),
                ));
            };
            self.snapshot(columns).await
        })
        .await
    }

    async fn next(&mut self) -> Result<TableChange, Error> {
        loop {
            match self.subscription.next_row_event().await? {
                RowEvent::SnapshotBegan(columns) => {
                    return within_io_timeout(self.snapshot(columns)).await;
                }
                RowEvent::Upsert(cells) => match self.table.decode(&cells) {
                    Decoded::Row(op) => return Ok(TableChange::Row(op)),
                    Decoded::Absent { key } => {
                        return Ok(TableChange::Row(RowOp::Del {
                            kind: self.table.kind(),
                            key,
                        }));
                    }
                    Decoded::Skipped => {}
                },
                RowEvent::Delete(cells) => {
                    if let Some(key) = self.table.key(&cells) {
                        return Ok(TableChange::Row(RowOp::Del {
                            kind: self.table.kind(),
                            key,
                        }));
                    }
                }
                RowEvent::SnapshotRow(_) | RowEvent::SnapshotEnded => {
                    return Err(Error::Protocol(
                        "subscription snapshot event arrived without columns".into(),
                    ));
                }
            }
        }
    }

    async fn snapshot(&mut self, columns: Vec<String>) -> Result<TableChange, Error> {
        if columns != self.table.columns() {
            return Err(Error::Protocol(format!(
                "unexpected columns: {}",
                columns.join(", ").escape_debug()
            )));
        }
        let mut ops = Vec::new();
        loop {
            match self.subscription.next_row_event().await? {
                RowEvent::SnapshotRow(cells) => {
                    if let Decoded::Row(op) = self.table.decode(&cells) {
                        ops.push(op);
                    }
                }
                RowEvent::SnapshotEnded => return Ok(TableChange::Snapshot(ops)),
                RowEvent::SnapshotBegan(_) | RowEvent::Upsert(_) | RowEvent::Delete(_) => {
                    return Err(Error::Protocol(
                        "subscription snapshot events arrived out of order".into(),
                    ));
                }
            }
        }
    }
}

impl ReplicatedStore {
    /// Subscribe to `table` with its base read's query. Its first change is the snapshot.
    ///
    /// # Errors
    ///
    /// Returns if the subscription cannot be opened.
    pub(crate) async fn subscribe_rows(&self, table: RowTable) -> Result<TableRows, Error> {
        Ok(TableRows {
            table,
            subscription: self
                .api
                .subscribe_rows(Statement::new(table.query(), []))
                .await?,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_container_row_is_a_put_an_empty_document_incomplete_and_a_bad_key_skipped() {
        let id = "c".repeat(64);
        let machine = "a".repeat(32);
        assert!(matches!(
            RowTable::Containers.decode(&[json!(id), json!(machine), json!("{}")]),
            Decoded::Row(RowOp::Incomplete { kind: RowKind::Container, ref key }) if *key == id
        ));
        assert!(matches!(
            RowTable::Containers.decode(&[json!(id), json!(machine), json!("not json")]),
            Decoded::Row(RowOp::Incomplete { .. })
        ));
        assert!(matches!(
            RowTable::Containers.decode(&[json!("short"), json!(machine), json!("{}")]),
            Decoded::Skipped
        ));
        assert_eq!(
            RowTable::Containers.key(&[json!(id), json!(machine), json!("{}")]),
            Some(id)
        );
    }

    #[test]
    fn a_certificate_body_that_will_not_decode_is_left_out_as_its_base_read_does() {
        assert!(matches!(
            RowTable::Certificates.decode(&[json!("app.example.com"), json!("not json")]),
            Decoded::Absent { ref key } if key == "app.example.com"
        ));
        assert!(matches!(
            RowTable::Certificates.decode(&[json!("app.example.com"), json!("{}")]),
            Decoded::Row(RowOp::Incomplete {
                kind: RowKind::Certificate,
                ..
            })
        ));
        assert!(matches!(
            RowTable::Certificates.decode(&[json!("not a host!"), json!("{}")]),
            Decoded::Skipped
        ));
    }
}
