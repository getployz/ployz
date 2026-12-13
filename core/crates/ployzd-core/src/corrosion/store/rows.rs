//! A complete table read after each catalog commit.
use std::collections::BTreeMap;

use ployz_core::{
    ContainerId, DockerVolumeId, DockerVolumeName, MachineId, Row, RowKind, RowOp, volume_key,
};

use super::{
    CERTIFICATES_QUERY, CONTAINERS_QUERY, MACHINES_QUERY, ReplicatedObservations, VOLUMES_QUERY,
    certificate_host,
    decode::{decode_container, decode_volume, is_incomplete_document},
};
use crate::corrosion::{CertificateRow, Error, ReplicatedStore, Statement};

fn container((id, machine_id, encoded): (String, String, String)) -> Option<RowOp> {
    let id = container_id(&id)?;
    incomplete_on_error(
        RowKind::Container,
        id.to_string(),
        decode_container(&id, &machine_id, &encoded).map(|decoded| decoded.map(Row::Container)),
    )
}

fn volume((machine_id, name, encoded): (String, String, String)) -> Option<RowOp> {
    let id = volume_id(&machine_id, &name)?;
    incomplete_on_error(
        RowKind::Volume,
        volume_key(&id.machine_id, id.name.as_str()),
        decode_volume(&id, &encoded).map(|decoded| decoded.map(Row::Volume)),
    )
}

fn certificate((hostname, encoded): (String, String)) -> Option<RowOp> {
    let hostname = certificate_host(&hostname)?;
    let key = hostname.to_string();
    let decoded = if is_incomplete_document(&encoded) {
        Ok(None)
    } else {
        CertificateRow::decode(&encoded).map(Some)
    };
    match decoded {
        Ok(Some(row)) => Some(RowOp::Put(Row::Certificate(row.observation(hostname)))),
        Ok(None) => Some(RowOp::Incomplete {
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
            None
        }
    }
}

/// A table that fails its read on a row it cannot decode never reads that row as absent,
/// so the row's last good state stays and its key is marked.
fn incomplete_on_error(
    kind: RowKind,
    key: String,
    decoded: Result<Option<Row>, Error>,
) -> Option<RowOp> {
    match decoded {
        Ok(Some(row)) => Some(RowOp::Put(row)),
        Ok(None) => Some(RowOp::Incomplete { kind, key }),
        Err(error) => {
            tracing::warn!(
                id = %key,
                error = %ployz_core::error_chain::inline(&error),
                "runtime row does not decode; keeping its last good state"
            );
            Some(RowOp::Incomplete { kind, key })
        }
    }
}

fn container_id(id: &str) -> Option<ContainerId> {
    let parsed = ContainerId::parse(id);
    parsed
        .inspect_err(|error| {
            tracing::warn!(
                error = %ployz_core::error_chain::inline(error),
                "skipping container row"
            );
        })
        .ok()
}

fn volume_id(machine_id: &str, name: &str) -> Option<DockerVolumeId> {
    let parsed = (|| {
        Ok::<_, Error>(DockerVolumeId {
            machine_id: MachineId::parse(machine_id)?,
            name: DockerVolumeName::parse(name)?,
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

pub(crate) struct RuntimeSnapshot {
    pub(crate) machines: ReplicatedObservations<ployz_core::Machine, MachineId>,
    pub(crate) tables: BTreeMap<RowKind, Vec<RowOp>>,
}

impl ReplicatedStore {
    pub(crate) async fn watch_runtime(
        &self,
    ) -> Result<(crate::corrosion::Subscription, RuntimeSnapshot), Error> {
        let mut updates = self.subscribe();
        updates.changed().await?;
        Ok((updates, self.runtime_snapshot().await?))
    }

    pub(crate) async fn runtime_snapshot(&self) -> Result<RuntimeSnapshot, Error> {
        let (machines, containers, volumes, certificates) = self
            .api
            .snapshot(
                [
                    Statement::new(MACHINES_QUERY, []),
                    Statement::new(CONTAINERS_QUERY, []),
                    Statement::new(VOLUMES_QUERY, []),
                    Statement::new(CERTIFICATES_QUERY, []),
                ],
                |db, [machines, containers, volumes, certificates]| {
                    Ok((
                        machines.read(db)?,
                        containers.read(db)?,
                        volumes.read(db)?,
                        certificates.read(db)?,
                    ))
                },
            )
            .await?;
        let tables = BTreeMap::from([
            (
                RowKind::Container,
                containers.into_iter().filter_map(container).collect(),
            ),
            (
                RowKind::Volume,
                volumes.into_iter().filter_map(volume).collect(),
            ),
            (
                RowKind::Certificate,
                certificates.into_iter().filter_map(certificate).collect(),
            ),
        ]);
        Ok(RuntimeSnapshot {
            machines: self.read_machines(machines).await?,
            tables,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_container_row_is_a_put_an_empty_document_incomplete_and_a_bad_key_skipped() {
        let id = "c".repeat(64);
        let machine = "a".repeat(32);
        assert!(matches!(
            container((id.to_owned(), machine.to_owned(), "{}".to_owned())),
            Some(RowOp::Incomplete { kind: RowKind::Container, ref key }) if *key == id
        ));
        assert!(matches!(
            container((id, machine.to_owned(), "not json".to_owned())),
            Some(RowOp::Incomplete { .. })
        ));
        assert!(container(("short".to_owned(), machine, "{}".to_owned())).is_none());
    }

    #[test]
    fn a_certificate_body_that_will_not_decode_is_left_out_as_its_base_read_does() {
        assert!(certificate(("app.example.com".to_owned(), "not json".to_owned())).is_none());
        assert!(matches!(
            certificate(("app.example.com".to_owned(), "{}".to_owned())),
            Some(RowOp::Incomplete {
                kind: RowKind::Certificate,
                ..
            })
        ));
        assert!(certificate(("not a host!".to_owned(), "{}".to_owned())).is_none());
    }
}
