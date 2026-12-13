//! A `ployz.runtime.changes.v1` snapshot becomes visible at `Ready`.
//! An incomplete observation preserves the last good value.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::{
    CertificateObservation, ContainerObservation, DockerVolume, Machine, MachineId,
    MembershipEvidence, MembershipObservation, ServiceObservation, canonical::Timestamp,
    derive_services,
};

/// Which table a row belongs to.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    Machine,
    Container,
    Volume,
    Certificate,
}

/// Whether the entry's daemon heard from a Machine's daemon.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Heard {
    /// The entry itself, or a peer that answered a probe since it last missed.
    Answered,
    /// A peer that missed the entry's last probes, though its membership may read Up.
    Unanswered,
}

/// A Machine as the entry observes it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineRow {
    pub machine: Machine,
    pub membership: MembershipObservation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub membership_evidence: Option<MembershipEvidence>,
    /// Absent until the entry has probed the Machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub heard: Option<Heard>,
    /// When the Machine's join was approved. A stream that asked for
    /// [`RuntimeChangesRequest::compact_machines`] gets it in place of the join approval;
    /// an entry that predates this field sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub joined_at: Option<Timestamp>,
}

impl MachineRow {
    /// When the join that admitted this Machine was approved, from a compact row or else
    /// from the record's approval, as [`Machine::joined_at`] reads it.
    #[must_use]
    pub fn joined_at(&self) -> Option<Timestamp> {
        self.joined_at.or_else(|| self.machine.joined_at())
    }

    /// Recognized responding peers invite RPC, as [`crate::MachineObservation::invites_rpc`].
    #[must_use]
    pub fn invites_rpc(&self) -> bool {
        self.membership_evidence.as_ref().map_or_else(
            || self.membership.invites_rpc(),
            MembershipEvidence::invites_rpc,
        )
    }
}

/// One runtime row, tagged by its kind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", content = "row", rename_all = "snake_case")]
pub enum Row {
    Machine(MachineRow),
    Container(ContainerObservation),
    Volume(DockerVolume),
    Certificate(CertificateObservation),
}

impl Row {
    #[must_use]
    pub fn kind(&self) -> RowKind {
        match self {
            Self::Machine(_) => RowKind::Machine,
            Self::Container(_) => RowKind::Container,
            Self::Volume(_) => RowKind::Volume,
            Self::Certificate(_) => RowKind::Certificate,
        }
    }

    /// The row's identity within its kind: the Machine ID, the Container ID,
    /// `{machine_id}/{name}` for a Docker Volume, or the certificate hostname.
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Machine(row) => row.machine.id.to_string(),
            Self::Container(container) => container.container_id.to_string(),
            Self::Volume(volume) => volume_key(&volume.id.machine_id, volume.id.name.as_str()),
            Self::Certificate(certificate) => certificate.hostname.to_string(),
        }
    }
}

/// The key of a Docker Volume row.
#[must_use]
pub fn volume_key(machine_id: &MachineId, name: &str) -> String {
    format!("{machine_id}/{name}")
}

/// One change to the rows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RowOp {
    Put(Row),
    Del {
        kind: RowKind,
        key: String,
    },
    /// The replicated row exists but does not decode. The last good row stays: this is
    /// not a delete.
    Incomplete {
        kind: RowKind,
        key: String,
    },
    /// An op from a newer daemon than this Ployz. It changes no row this reader holds,
    /// so the fold never hands it on.
    #[serde(other)]
    #[ts(skip)]
    Unrecognized,
}

/// One message of `ployz.runtime.changes.v1`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RuntimeChange {
    /// First message of every stream. Rows until `Ready` are the entry's whole view.
    Snapshot { entry: MachineId },
    /// `at` is when the entry applied the newest of these ops, RFC 3339.
    Rows { ops: Vec<RowOp>, at: String },
    /// The snapshot is complete. Sent once per stream.
    Ready,
    /// A message from a newer daemon than this Ployz, which this reader skips.
    #[serde(other)]
    #[ts(skip)]
    Unrecognized,
}

/// Request for `ployz.runtime.changes.v1`. A later row kind is opt-in through a field here.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RuntimeChangesRequest {
    /// Machine rows carry [`MachineRow::joined_at`] in place of the join approval. An
    /// entry that predates this field sends the approval.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub compact_machines: bool,
}

/// A changes stream that broke its own order. The reader drops the stream and reconnects.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum RowsError {
    #[error("Runtime rows arrived before the stream's snapshot began")]
    RowsBeforeSnapshot,
    #[error("Runtime changes said ready without a snapshot to finish")]
    ReadyWithoutSnapshot,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Slot {
    row: Option<Row>,
    incomplete: bool,
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Value,
    MarkOnly,
}

impl Slot {
    fn emit(&self, (kind, key): &(RowKind, String), pending: Pending, ops: &mut Vec<RowOp>) {
        if let Pending::Value = pending {
            ops.push(match &self.row {
                Some(row) => RowOp::Put(row.clone()),
                None => RowOp::Del {
                    kind: *kind,
                    key: key.clone(),
                },
            });
        }
        if self.incomplete {
            ops.push(RowOp::Incomplete {
                kind: *kind,
                key: key.clone(),
            });
        }
    }
}

/// The rows a reader holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RuntimeView {
    entry: Option<MachineId>,
    at: Option<String>,
    slots: BTreeMap<(RowKind, String), Slot>,
}

impl RuntimeView {
    /// The Machine whose view these rows are, once a snapshot has begun.
    #[must_use]
    pub fn entry(&self) -> Option<MachineId> {
        self.entry
    }

    /// When the entry applied the newest change these rows hold, RFC 3339.
    #[must_use]
    pub fn at(&self) -> Option<&str> {
        self.at.as_deref()
    }

    fn rows(&self, kind: RowKind) -> impl Iterator<Item = &Row> {
        self.slots
            .range((kind, String::new())..)
            .take_while(move |((slot_kind, _), _)| *slot_kind == kind)
            .filter_map(|(_, slot)| slot.row.as_ref())
    }

    /// The last Machine record held for `id`, including a row later marked incomplete.
    #[must_use]
    pub fn machine(&self, id: &MachineId) -> Option<&MachineRow> {
        match self
            .slots
            .get(&(RowKind::Machine, id.to_string()))?
            .row
            .as_ref()?
        {
            Row::Machine(row) => Some(row),
            Row::Container(_) | Row::Volume(_) | Row::Certificate(_) => None,
        }
    }

    pub fn machines(&self) -> impl Iterator<Item = &MachineRow> {
        self.rows(RowKind::Machine).filter_map(|row| match row {
            Row::Machine(machine) => Some(machine),
            Row::Container(_) | Row::Volume(_) | Row::Certificate(_) => None,
        })
    }

    pub fn containers(&self) -> impl Iterator<Item = &ContainerObservation> {
        self.rows(RowKind::Container).filter_map(|row| match row {
            Row::Container(container) => Some(container),
            Row::Machine(_) | Row::Volume(_) | Row::Certificate(_) => None,
        })
    }

    pub fn volumes(&self) -> impl Iterator<Item = &DockerVolume> {
        self.rows(RowKind::Volume).filter_map(|row| match row {
            Row::Volume(volume) => Some(volume),
            Row::Machine(_) | Row::Container(_) | Row::Certificate(_) => None,
        })
    }

    pub fn certificates(&self) -> impl Iterator<Item = &CertificateObservation> {
        self.rows(RowKind::Certificate).filter_map(|row| match row {
            Row::Certificate(certificate) => Some(certificate),
            Row::Machine(_) | Row::Container(_) | Row::Volume(_) => None,
        })
    }

    /// The keys of `kind` whose replicated row exists but does not decode.
    pub fn incomplete(&self, kind: RowKind) -> impl Iterator<Item = &str> {
        self.slots
            .iter()
            .filter(move |((slot_kind, _), slot)| *slot_kind == kind && slot.incomplete)
            .map(|((_, key), _)| key.as_str())
    }

    /// The Machines whose replicated record decodes now. One whose record has since
    /// stopped decoding is left out, though its last good row stays in [`Self::machines`].
    pub fn decoded_machines(&self) -> impl Iterator<Item = &MachineRow> {
        self.slots
            .range((RowKind::Machine, String::new())..)
            .take_while(|((kind, _), _)| *kind == RowKind::Machine)
            .filter(|(_, slot)| !slot.incomplete)
            .filter_map(|(_, slot)| match &slot.row {
                Some(Row::Machine(machine)) => Some(machine),
                Some(Row::Container(_) | Row::Volume(_) | Row::Certificate(_)) | None => None,
            })
    }

    /// The Machines whose replicated record does not decode.
    pub fn incomplete_machines(&self) -> impl Iterator<Item = MachineId> + '_ {
        self.incomplete(RowKind::Machine)
            .filter_map(|key| MachineId::parse(key).ok())
    }

    /// The keys of `kind` this view holds, decoded or not.
    pub fn keys(&self, kind: RowKind) -> impl Iterator<Item = &str> {
        self.slots
            .keys()
            .filter(move |(slot_kind, _)| *slot_kind == kind)
            .map(|(_, key)| key.as_str())
    }

    /// Deletes for the keys of `kind` this view holds that a fresh read of the table
    /// did not list: the sweep after a source re-reads one table.
    #[must_use]
    pub fn unlisted(&self, kind: RowKind, listed: &BTreeSet<String>) -> Vec<RowOp> {
        self.keys(kind)
            .filter(|key| !listed.contains(*key))
            .map(|key| RowOp::Del {
                kind,
                key: key.to_owned(),
            })
            .collect()
    }

    /// Services derived from the Containers.
    #[must_use]
    pub fn services(&self) -> Vec<ServiceObservation> {
        derive_services(self.containers().cloned())
    }

    /// The ops that rebuild this view from nothing: each row, then each incomplete mark.
    #[must_use]
    pub fn snapshot_ops(&self) -> Vec<RowOp> {
        Self::default().diff(self)
    }

    /// Apply local observations and return the changes to send to subscribers.
    /// Readers of a stream use [`RuntimeRows::apply`] to stage reconnects.
    pub fn update(&mut self, ops: Vec<RowOp>) -> Vec<RowOp> {
        ops.into_iter().filter_map(|op| self.apply(op)).collect()
    }

    /// Apply one op; the op itself when it changed the view.
    fn apply(&mut self, op: RowOp) -> Option<RowOp> {
        match &op {
            RowOp::Put(row) => {
                let slot = self.slots.entry((row.kind(), row.key())).or_default();
                if !slot.incomplete && slot.row.as_ref() == Some(row) {
                    return None;
                }
                *slot = Slot {
                    row: Some(row.clone()),
                    incomplete: false,
                };
            }
            RowOp::Del { kind, key } => {
                self.slots.remove(&(*kind, key.clone()))?;
            }
            RowOp::Unrecognized => return None,
            RowOp::Incomplete { kind, key } => {
                let slot = self.slots.entry((*kind, key.clone())).or_default();
                if slot.incomplete {
                    return None;
                }
                slot.incomplete = true;
            }
        }
        Some(op)
    }

    /// The ops that turn `self` into `next`.
    fn diff(&self, next: &Self) -> Vec<RowOp> {
        let mut ops = Vec::new();
        for id in self.slots.keys() {
            if !next.slots.contains_key(id) {
                ops.push(RowOp::Del {
                    kind: id.0,
                    key: id.1.clone(),
                });
            }
        }
        for (id, slot) in &next.slots {
            let current = self.slots.get(id);
            if current == Some(slot) {
                continue;
            }
            let pending =
                if slot.incomplete && current.and_then(|s| s.row.as_ref()) == slot.row.as_ref() {
                    Pending::MarkOnly
                } else {
                    Pending::Value
                };
            slot.emit(id, pending, &mut ops);
        }
        ops
    }
}

/// Folds a changes stream, across reconnects, into the rows a reader holds.
///
/// Feed every message of every stream to one fold. A `Snapshot` opens a staging set
/// while the current rows stay visible; `Ready` swaps it in and returns only what
/// differs, so a reconnect costs readers just the rows that changed. A snapshot is the
/// entry's whole view: an incomplete key keeps the last good row the entry holds, which
/// the snapshot sends before the mark, so every reader that finished one agrees with
/// the entry.
#[derive(Clone, Debug, Default)]
pub struct RuntimeRows {
    current: RuntimeView,
    staging: Option<RuntimeView>,
    ready: bool,
}

impl RuntimeRows {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one message. Returns the ops a reader of [`Self::view`] applies to stay
    /// equal: none during a snapshot, the diff against the previous rows at `Ready`, and
    /// each live op that changed a row after it.
    ///
    /// # Errors
    ///
    /// Returns when rows or `Ready` arrive with no snapshot open, or rows arrive before
    /// the first snapshot. The fold keeps its rows; the reader reconnects.
    pub fn apply(&mut self, change: RuntimeChange) -> Result<Vec<RowOp>, RowsError> {
        match change {
            RuntimeChange::Snapshot { entry } => {
                self.staging = Some(RuntimeView {
                    entry: Some(entry),
                    at: None,
                    slots: BTreeMap::new(),
                });
                Ok(Vec::new())
            }
            RuntimeChange::Rows { ops, at } => {
                if let Some(staging) = &mut self.staging {
                    for op in ops {
                        staging.apply(op);
                    }
                    staging.at = Some(at);
                    return Ok(Vec::new());
                }
                if !self.ready {
                    return Err(RowsError::RowsBeforeSnapshot);
                }
                self.current.at = Some(at);
                Ok(self.current.update(ops))
            }
            RuntimeChange::Unrecognized => Ok(Vec::new()),
            RuntimeChange::Ready => {
                let mut next = self.staging.take().ok_or(RowsError::ReadyWithoutSnapshot)?;
                if next.at.is_none() {
                    next.at = self.current.at.clone();
                }
                let ops = self.current.diff(&next);
                self.current = next;
                self.ready = true;
                Ok(ops)
            }
        }
    }

    /// Whether a snapshot has completed since this fold was made.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The current rows. Before the first `Ready`, empty.
    #[must_use]
    pub fn view(&self) -> &RuntimeView {
        &self.current
    }
}

/// A slow reader queues keys. The producer holds the only copy of their values.
/// A mark alone preserves the reader's row. After a put or delete the reader
/// must also see that value, even when the latest observation was incomplete.
#[derive(Clone, Debug, Default)]
pub struct RuntimeOutbox {
    waiting: BTreeMap<(RowKind, String), Pending>,
}

impl RuntimeOutbox {
    pub fn push(&mut self, ops: &[RowOp]) {
        for op in ops {
            let id = match op {
                RowOp::Put(row) => (row.kind(), row.key()),
                RowOp::Del { kind, key } => (*kind, key.clone()),
                RowOp::Incomplete { kind, key } => {
                    self.waiting
                        .entry((*kind, key.clone()))
                        .or_insert(Pending::MarkOnly);
                    continue;
                }
                RowOp::Unrecognized => continue,
            };
            self.waiting.insert(id, Pending::Value);
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// Drain under the same lock as publication, from the view that produced the ops.
    pub fn take(&mut self, view: &RuntimeView) -> Vec<RowOp> {
        let mut ops = Vec::with_capacity(self.waiting.len());
        for (id, pending) in std::mem::take(&mut self.waiting) {
            view.slots
                .get(&id)
                .unwrap_or(&Slot::default())
                .emit(&id, pending, &mut ops);
        }
        ops
    }
}

impl RuntimeView {
    /// Every Server in this view: each Machine whose record decodes, and each whose record
    /// it holds incomplete.
    pub fn joined_servers(&self) -> impl Iterator<Item = crate::JoinedServer<'_>> + '_ {
        let read = self
            .decoded_machines()
            .map(|row| crate::JoinedServer::Read {
                subnet: row.machine.subnet,
                joined: row.joined_at(),
                label: row
                    .machine
                    .labels
                    .get(crate::Region::LABEL)
                    .map(|value| value.as_str()),
            });
        let unread = self
            .incomplete(crate::RowKind::Machine)
            .map(|_| crate::JoinedServer::Unread);
        read.chain(unread)
    }
}

#[cfg(test)]
#[path = "runtime_rows_tests.rs"]
mod tests;
