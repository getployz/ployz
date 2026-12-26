//! The `machine.db` table behind [`PeerSpec`]: the newest spec of each Service on each other
//! Server. Rows are keyed by Server and Service, so they outlive the Server's membership.

use std::collections::BTreeMap;

use ployz_core::{MachineId, Namespace, PeerSpec, PeerSpecs, ServiceId, ServiceKey};
use rusqlite::{Connection, Transaction, params};

use super::spec_store::Error;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS peer_specs (
    machine    TEXT NOT NULL,
    namespace  TEXT NOT NULL,
    service_id TEXT NOT NULL,
    seen       TEXT NOT NULL,
    kept       TEXT NOT NULL CHECK (json_valid(kept)),
    PRIMARY KEY (machine, namespace, service_id)
);
CREATE TABLE IF NOT EXISTS peer_specs_whole (machine TEXT PRIMARY KEY);
";

/// A spec to keep, with a digest of the redacted copy `machine` announced it under.
pub(crate) struct Copied {
    pub(crate) seen: String,
    pub(crate) spec: PeerSpec,
}

/// The digest each spec kept for `machine` was copied under.
pub(super) fn seen(
    connection: &Connection,
    machine: MachineId,
) -> Result<BTreeMap<ServiceKey, String>, Error> {
    let mut statement = connection
        .prepare("SELECT namespace, service_id, seen FROM peer_specs WHERE machine = ?1")?;
    let rows = statement.query_map([machine.as_str()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get(2)?,
        ))
    })?;
    let mut held = BTreeMap::new();
    for row in rows {
        let (namespace, service_id, seen) = row?;
        if let (Ok(namespace), Ok(service_id)) =
            (Namespace::parse(namespace), ServiceId::parse(service_id))
        {
            held.insert(ServiceKey::new(namespace, service_id), seen);
        }
    }
    Ok(held)
}

/// Whether every Service `machine` ran at its last change copied here is kept.
pub(super) fn is_whole(connection: &Connection, machine: MachineId) -> Result<bool, Error> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM peer_specs_whole WHERE machine = ?1)",
        [machine.as_str()],
        |row| row.get(0),
    )?)
}

pub(super) fn update(
    transaction: &Transaction<'_>,
    machine: MachineId,
    gone: &[ServiceKey],
    copied: &[Copied],
    whole: bool,
) -> Result<(), Error> {
    transaction.execute(
        match whole {
            true => "INSERT OR IGNORE INTO peer_specs_whole (machine) VALUES (?1)",
            false => "DELETE FROM peer_specs_whole WHERE machine = ?1",
        },
        [machine.as_str()],
    )?;
    for service in gone {
        transaction.execute(
            "DELETE FROM peer_specs WHERE machine = ?1 AND namespace = ?2 AND service_id = ?3",
            params![
                machine.as_str(),
                service.namespace.as_str(),
                service.service_id.as_str()
            ],
        )?;
    }
    for Copied { seen, spec } in copied {
        transaction.execute(
            "INSERT OR REPLACE INTO peer_specs (machine, namespace, service_id, seen, kept) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                machine.as_str(),
                spec.namespace.as_str(),
                spec.spec.service_id.as_str(),
                seen,
                serde_json::to_string(spec)?
            ],
        )?;
    }
    Ok(())
}

/// Drop what is kept for `service`, whichever Server ran it. Returns how many specs that was.
pub(super) fn drop_service(connection: &Connection, service: &ServiceKey) -> Result<usize, Error> {
    Ok(connection.execute(
        "DELETE FROM peer_specs WHERE namespace = ?1 AND service_id = ?2",
        [service.namespace.as_str(), service.service_id.as_str()],
    )?)
}

pub(super) fn all(connection: &Connection) -> Result<PeerSpecs, Error> {
    let mut statement = connection
        .prepare("SELECT kept FROM peer_specs ORDER BY machine, namespace, service_id")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let specs = rows
        .map(|row| Ok(serde_json::from_str(&row?)?))
        .collect::<Result<_, Error>>()?;
    let mut statement =
        connection.prepare("SELECT machine FROM peer_specs_whole ORDER BY machine")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut whole = Vec::new();
    for row in rows {
        whole.extend(MachineId::parse(row?).ok());
    }
    Ok(PeerSpecs { specs, whole })
}
