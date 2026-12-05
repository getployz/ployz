//! Pure admission of replicated row identities and observation documents.

use std::fmt::Display;

use super::{Error, ReplicatedObservations};
use ployz_core::{
    ContainerId, ContainerObservation, DockerVolume, DockerVolumeId, Machine, MachineId,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub(super) const INCOMPLETE_JSON_DOCUMENT: &str = "{}";

pub(super) fn is_incomplete_document(encoded: &str) -> bool {
    encoded == INCOMPLETE_JSON_DOCUMENT
}

fn decode_json_document<T: DeserializeOwned>(encoded: &str) -> Result<Option<T>, Error> {
    if is_incomplete_document(encoded) {
        Ok(None)
    } else {
        Ok(Some(serde_json::from_str(encoded)?))
    }
}

pub(super) fn decode_machine(id: &str, encoded: &str) -> Result<Option<Machine>, Error> {
    let machine: Option<Machine> = decode_json_document(encoded)?;
    if let Some(machine) = &machine
        && machine.id.as_str() != id
    {
        return Err(Error::Protocol(format!(
            "Machine row {id} contains document for {}",
            machine.id
        )));
    }
    Ok(machine)
}

pub(crate) fn decode_machine_row(cells: &[Value]) -> Result<(MachineId, Option<Machine>), Error> {
    let [id, info] = cells else {
        return Err(Error::Protocol("row has unexpected width".into()));
    };
    let id = text(id, "row ID")?;
    Ok((
        MachineId::parse(id)?,
        decode_machine(id, text(info, "replicated JSON")?)?,
    ))
}

/// A Container row whose `machine_id` cell is still the column default is incomplete, as one
/// with an empty document is. Corrosion applies an actor's versions out of order, so a peer can
/// take a later upsert, which carries the document but not an unchanged Machine, before the
/// insert that set it.
pub(super) fn decode_container(
    id: &ContainerId,
    machine_id: &str,
    encoded: &str,
) -> Result<Option<ContainerObservation>, Error> {
    let observation: Option<ContainerObservation> = decode_json_document(encoded)?;
    if let Some(observation) = &observation
        && observation.container_id == *id
        && machine_id.is_empty()
    {
        return Ok(None);
    }
    if let Some(observation) = &observation
        && (observation.container_id != *id || observation.machine_id.as_str() != machine_id)
    {
        return Err(Error::Protocol(format!(
            "Container row {id} on Machine {machine_id} contains document for {} on Machine {}",
            observation.container_id, observation.machine_id
        )));
    }
    Ok(observation)
}

pub(super) fn decode_volume(
    id: &DockerVolumeId,
    encoded: &str,
) -> Result<Option<DockerVolume>, Error> {
    let volume: Option<DockerVolume> = decode_json_document(encoded)?;
    if let Some(volume) = &volume
        && volume.id != *id
    {
        return Err(Error::Protocol(format!(
            "Docker Volume row {}/{} contains document for {}/{}",
            id.machine_id, id.name, volume.id.machine_id, volume.id.name
        )));
    }
    Ok(volume)
}

pub(super) fn id_and_json<Id>(
    rows: Vec<[Value; 2]>,
    parse_id: impl Fn(&str) -> Result<Id, Error>,
) -> Result<Vec<(Id, String)>, Error> {
    rows.into_iter()
        .map(|[id, encoded]| {
            Ok((
                parse_id(text(&id, "row ID")?)?,
                text(&encoded, "replicated JSON")?.to_owned(),
            ))
        })
        .collect()
}

/// What a reader does with a row whose document will not decode, chosen once for each
/// kind of table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RowPolicy {
    /// The read fails, so a row that cannot be understood is never read as absent.
    FailRead,
    /// The row is logged by its key and left out, so one bad row hides no other.
    Skip { table: &'static str },
}

pub(super) fn decode_observations<T, Id: Display, Doc>(
    rows: Vec<(Id, Doc)>,
    policy: RowPolicy,
    decode: impl Fn(&Id, &Doc) -> Result<Option<T>, Error>,
) -> Result<ReplicatedObservations<T, Id>, Error> {
    let mut observations = Vec::new();
    let mut incomplete_ids = Vec::new();
    for (id, encoded) in rows {
        match decode(&id, &encoded) {
            Ok(Some(observation)) => observations.push(observation),
            Ok(None) => incomplete_ids.push(id),
            Err(error) => match policy {
                RowPolicy::FailRead => return Err(error),
                RowPolicy::Skip { table } => tracing::warn!(
                    %id,
                    error = %ployz_core::error_chain::inline(&error),
                    "skipping {table} row"
                ),
            },
        }
    }
    Ok(ReplicatedObservations {
        observations,
        incomplete_ids,
    })
}

pub(super) fn text<'row>(value: &'row Value, field: &str) -> Result<&'row str, Error> {
    value
        .as_str()
        .ok_or_else(|| Error::Protocol(format!("invalid {field}")))
}

pub(super) fn actor_id(value: &Value) -> Result<String, Error> {
    match value {
        Value::String(value) => Ok(value.clone()),
        Value::Array(bytes) => bytes
            .iter()
            .map(|byte| {
                byte.as_u64()
                    .and_then(|byte| u8::try_from(byte).ok())
                    .map(|byte| format!("{byte:02x}"))
                    .ok_or_else(|| Error::Protocol("invalid actor ID byte".into()))
            })
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => {
            Err(Error::Protocol("invalid actor ID".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(id: &u8, encoded: &&str) -> Result<Option<String>, Error> {
        match *encoded {
            "{}" => Ok(None),
            "bad" => Err(Error::Protocol(format!("row {id} is bad"))),
            encoded => Ok(Some(format!("{id}:{encoded}"))),
        }
    }

    #[test]
    fn a_fail_read_table_fails_on_the_first_row_it_cannot_decode() {
        let rows = vec![(1, "a"), (2, "bad"), (3, "{}")];
        let error = decode_observations(rows, RowPolicy::FailRead, decode).unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid Corrosion protocol response: row 2 is bad"
        );
    }

    #[test]
    fn a_skip_table_leaves_out_a_row_it_cannot_decode_and_names_an_incomplete_one() {
        let rows = vec![(1, "a"), (2, "bad"), (3, "{}"), (4, "d")];
        let read = decode_observations(rows, RowPolicy::Skip { table: "test" }, decode).unwrap();
        assert_eq!(read.observations, ["1:a", "4:d"]);
        assert_eq!(read.incomplete_ids, [3]);
    }
}
