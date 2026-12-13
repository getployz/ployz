//! A complete table read after each catalog commit.
use std::collections::BTreeMap;

use ployz_core::{
    ContainerId, DockerVolumeId, DockerVolumeName, MachineId, Row, RowKind, RowOp, volume_key,
};
use serde_json::Value;

use super::{
    CERTIFICATES_QUERY, CONTAINERS_QUERY, MACHINES_QUERY, ReplicatedObservations, VOLUMES_QUERY,
    certificate_host,
    decode::{decode_container, decode_volume, is_incomplete_document, text},
};
use crate::corrosion::{CertificateRow, Error, ReplicatedStore, Statement};

fn container([id, machine_id, encoded]: [Value; 3]) -> Option<RowOp> {
    let id = container_id(&id)?;
    incomplete_on_error(
        RowKind::Container,
        id.to_string(),
        text(&machine_id, "container Machine ID")
            .and_then(|owner| {
                decode_container(&id, owner, text(&encoded, "replicated container JSON")?)
            })
            .map(|decoded| decoded.map(Row::Container)),
    )
}

fn volume([machine_id, name, encoded]: [Value; 3]) -> Option<RowOp> {
    let id = volume_id(&machine_id, &name)?;
    incomplete_on_error(
        RowKind::Volume,
        volume_key(&id.machine_id, id.name.as_str()),
        text(&encoded, "replicated volume JSON")
            .and_then(|encoded| decode_volume(&id, encoded))
            .map(|decoded| decoded.map(Row::Volume)),
    )
}

fn certificate([hostname, encoded]: [Value; 2]) -> Option<RowOp> {
    let hostname = certificate_host(text(&hostname, "certificate hostname").ok()?)?;
    let key = hostname.to_string();
    let decoded = text(&encoded, "certificate body").and_then(|encoded| {
        if is_incomplete_document(encoded) {
            return Ok(None);
        }
        CertificateRow::decode(encoded).map(Some)
    });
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

pub(crate) struct RuntimeSnapshot {
    pub(crate) machines: ReplicatedObservations<ployz_core::Machine, MachineId>,
    pub(crate) tables: BTreeMap<RowKind, Vec<RowOp>>,
}

impl ReplicatedStore {
    pub(crate) async fn runtime_snapshot(&self) -> Result<RuntimeSnapshot, Error> {
        let [machines, containers, volumes, certificates] = self
            .api
            .snapshot([
                Statement::new(MACHINES_QUERY, []),
                Statement::new(CONTAINERS_QUERY, []),
                Statement::new(VOLUMES_QUERY, []),
                Statement::new(CERTIFICATES_QUERY, []),
            ])
            .await?;
        let tables = BTreeMap::from([
            (
                RowKind::Container,
                containers
                    .rows(["id", "machine_id", "container"])?
                    .into_iter()
                    .filter_map(container)
                    .collect(),
            ),
            (
                RowKind::Volume,
                volumes
                    .rows(["machine_id", "name", "volume"])?
                    .into_iter()
                    .filter_map(volume)
                    .collect(),
            ),
            (
                RowKind::Certificate,
                certificates
                    .rows(["hostname", "body"])?
                    .into_iter()
                    .filter_map(certificate)
                    .collect(),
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
    use serde_json::json;

    use super::*;

    #[test]
    fn a_container_row_is_a_put_an_empty_document_incomplete_and_a_bad_key_skipped() {
        let id = "c".repeat(64);
        let machine = "a".repeat(32);
        assert!(matches!(
            container([json!(id), json!(machine), json!("{}")]),
            Some(RowOp::Incomplete { kind: RowKind::Container, ref key }) if *key == id
        ));
        assert!(matches!(
            container([json!(id), json!(machine), json!("not json")]),
            Some(RowOp::Incomplete { .. })
        ));
        assert!(container([json!("short"), json!(machine), json!("{}")]).is_none());
    }

    #[test]
    fn a_certificate_body_that_will_not_decode_is_left_out_as_its_base_read_does() {
        assert!(certificate([json!("app.example.com"), json!("not json")]).is_none());
        assert!(matches!(
            certificate([json!("app.example.com"), json!("{}")]),
            Some(RowOp::Incomplete {
                kind: RowKind::Certificate,
                ..
            })
        ));
        assert!(certificate([json!("not a host!"), json!("{}")]).is_none());
    }
}
