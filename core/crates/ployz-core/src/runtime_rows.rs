//! Runtime rows: one snapshot, then keyed row changes, and the fold every reader shares.
//!
//! `ployz.runtime.changes.v1` sends `Snapshot`, the rows in batches, `Ready`, then
//! batches of row ops. [`RuntimeRows`] folds that stream for ployzd, Cloud, the SDK and
//! the CLI alike, so the snapshot cut, the diff after a reconnect and the rule that an
//! incomplete row is never a delete live in one place.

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
    /// Begins a full replacement, at stream start or after a change too large for one message.
    Snapshot { entry: MachineId },
    /// `at` is when the entry applied the newest of these ops, RFC 3339.
    Rows { ops: Vec<RowOp>, at: String },
    /// The snapshot is complete. Replace the previous view atomically.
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

impl RuntimeChangesRequest {
    #[must_use]
    pub fn project(self, mut ops: Vec<RowOp>) -> Vec<RowOp> {
        if self.compact_machines {
            for op in &mut ops {
                if let RowOp::Put(Row::Machine(row)) = op {
                    row.machine.join_approval = None;
                }
            }
        }
        ops
    }
}

/// How much JSON one `Rows` message carries before the next one starts.
pub const ROWS_PAGE_BYTES: usize = 1024 * 1024;

/// The most one snapshot may stage, on the entry that publishes it and on every reader
/// that folds it.
///
/// `rows` counts the keys the snapshot holds. `bytes` counts the JSON of each op it
/// stages, as [`rows_pages`] measures it, whether the op arrives on one page or many.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuntimeLimits {
    pub rows: usize,
    pub bytes: usize,
}

/// The limits every production fold uses.
///
/// A default /16 holds 256 Server subnets. The shared budget allows an average
/// of 256 rows per Server and one Machine RPC message of JSON across all pages.
pub const RUNTIME_LIMITS: RuntimeLimits = RuntimeLimits {
    rows: 256 * 256,
    bytes: crate::MACHINE_RPC_MESSAGE_SIZE_LIMIT,
};

impl Default for RuntimeLimits {
    fn default() -> Self {
        RUNTIME_LIMITS
    }
}

/// The length of `op` as JSON plus one, without building it.
fn encoded_len(op: &RowOp) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(1);
    serde_json::to_writer(&mut count, op).map_or(usize::MAX, |()| count.0)
}

/// `ops` cut into `Rows` messages of at most `page_bytes` of JSON each. An op larger than
/// that goes alone.
#[must_use]
pub fn rows_pages(ops: Vec<RowOp>, at: &str, page_bytes: usize) -> Vec<RuntimeChange> {
    let mut pages = Vec::new();
    let mut page = Vec::new();
    let mut bytes = 0_usize;
    for op in ops {
        let size = encoded_len(&op);
        if !page.is_empty() && bytes.saturating_add(size) > page_bytes {
            pages.push(RuntimeChange::Rows {
                ops: std::mem::take(&mut page),
                at: at.to_owned(),
            });
            bytes = 0;
        }
        bytes = bytes.saturating_add(size);
        page.push(op);
    }
    if !page.is_empty() {
        pages.push(RuntimeChange::Rows {
            ops: page,
            at: at.to_owned(),
        });
    }
    pages
}

/// A changes stream that broke its own order. The reader drops the stream and reconnects.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum RowsError {
    #[error("Runtime rows arrived before the stream's snapshot began")]
    RowsBeforeSnapshot,
    #[error("Runtime changes said ready without a snapshot to finish")]
    ReadyWithoutSnapshot,
    /// The snapshot outgrew [`RuntimeLimits`]. The fold drops it and keeps the rows it
    /// showed last.
    #[error(
        "The runtime snapshot is larger than {} rows or {}",
        limits.rows,
        crate::Bytes(u64::try_from(limits.bytes).unwrap_or(u64::MAX))
    )]
    TooLarge { limits: RuntimeLimits },
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Slot {
    row: Option<Row>,
    incomplete: bool,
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

    /// Whether a row of `kind` exists that never decoded here, so nothing is known of it.
    #[must_use]
    pub fn unknown(&self, kind: RowKind) -> bool {
        (self.slots.iter()).any(|((slot_kind, _), slot)| *slot_kind == kind && slot.row.is_none())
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

    /// The Servers this view can answer for while they are silent: each whose record decodes
    /// and each with a copy here, whose last rows stay. An entry that restarted holds nothing
    /// of a Server that is down. None while a copy that never decoded could be any Service's.
    #[must_use]
    pub fn vouched(&self) -> BTreeSet<MachineId> {
        if self.unknown(RowKind::Container) {
            return BTreeSet::new();
        }
        (self.decoded_machines().map(|row| row.machine.id))
            .chain(self.containers().map(|copy| copy.machine_id))
            .collect()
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

    /// Services derived from the Containers.
    #[must_use]
    pub fn services(&self) -> Vec<ServiceObservation> {
        derive_services(self.containers().cloned())
    }

    /// The ops that rebuild this view from nothing: each row, then each incomplete mark.
    #[must_use]
    pub fn snapshot_ops(&self) -> Vec<RowOp> {
        let mut ops = Vec::with_capacity(self.slots.len());
        for ((kind, key), slot) in &self.slots {
            if let Some(row) = &slot.row {
                ops.push(RowOp::Put(row.clone()));
            }
            if slot.incomplete {
                ops.push(RowOp::Incomplete {
                    kind: *kind,
                    key: key.clone(),
                });
            }
        }
        ops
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
        for (kind, key) in self.slots.keys() {
            if !next.slots.contains_key(&(*kind, key.clone())) {
                ops.push(RowOp::Del {
                    kind: *kind,
                    key: key.clone(),
                });
            }
        }
        for ((kind, key), slot) in &next.slots {
            let current = self.slots.get(&(*kind, key.clone()));
            let current_row = current.and_then(|current| current.row.as_ref());
            if current_row != slot.row.as_ref() {
                match &slot.row {
                    Some(row) => ops.push(RowOp::Put(row.clone())),
                    None => ops.push(RowOp::Del {
                        kind: *kind,
                        key: key.clone(),
                    }),
                }
                if slot.incomplete {
                    ops.push(RowOp::Incomplete {
                        kind: *kind,
                        key: key.clone(),
                    });
                }
                continue;
            }
            let was_incomplete = current.is_some_and(|current| current.incomplete);
            match (was_incomplete, slot.incomplete) {
                (false, true) => ops.push(RowOp::Incomplete {
                    kind: *kind,
                    key: key.clone(),
                }),
                (true, false) => {
                    if let Some(row) = &slot.row {
                        ops.push(RowOp::Put(row.clone()));
                    }
                }
                _ => {}
            }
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
///
/// A snapshot stages at most [`RuntimeLimits`]. One that outgrows them is dropped whole
/// and the fold keeps showing its last rows, so a reader never shows part of a snapshot
/// and never loses the view it had.
#[derive(Clone, Debug, Default)]
pub struct RuntimeRows {
    current: RuntimeView,
    staging: Option<RuntimeView>,
    staged_bytes: usize,
    limits: RuntimeLimits,
    ready: bool,
}

impl RuntimeRows {
    /// A fold that stages at most [`RUNTIME_LIMITS`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A fold that stages at most `limits`.
    #[must_use]
    pub fn with_limits(limits: RuntimeLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Fold one message. Returns the ops a reader of [`Self::view`] applies to stay
    /// equal: none during a snapshot, the diff against the previous rows at `Ready`, and
    /// each live op that changed a row after it.
    ///
    /// # Errors
    ///
    /// Returns when rows or `Ready` arrive with no snapshot open, rows arrive before
    /// the first snapshot, or the open snapshot outgrows [`RuntimeLimits`], which drops
    /// it. The fold keeps its rows; the reader reconnects.
    pub fn apply(&mut self, change: RuntimeChange) -> Result<Vec<RowOp>, RowsError> {
        match change {
            RuntimeChange::Snapshot { entry } => {
                self.staging = Some(RuntimeView {
                    entry: Some(entry),
                    at: None,
                    slots: BTreeMap::new(),
                });
                self.staged_bytes = 0;
                Ok(Vec::new())
            }
            RuntimeChange::Rows { ops, at } => {
                if let Some(mut staging) = self.staging.take() {
                    for op in ops {
                        self.staged_bytes = self.staged_bytes.saturating_add(encoded_len(&op));
                        staging.apply(op);
                        if self.staged_bytes > self.limits.bytes
                            || staging.slots.len() > self.limits.rows
                        {
                            return Err(RowsError::TooLarge {
                                limits: self.limits,
                            });
                        }
                    }
                    staging.at = Some(at);
                    self.staging = Some(staging);
                    return Ok(Vec::new());
                }
                if !self.ready {
                    return Err(RowsError::RowsBeforeSnapshot);
                }
                self.current.at = Some(at);
                Ok(ops
                    .into_iter()
                    .filter_map(|op| self.current.apply(op))
                    .collect())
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

    /// Fold `snapshot`, the owner's complete rows, into the rows one reader was sent,
    /// and return the messages that carry that reader there.
    ///
    /// A change that fits one page goes as one `Rows`, which a reader applies whole.
    /// The first delivery, and a change that needs more pages, goes as a full
    /// replacement the reader shows only at its `Ready`, so no reader ever holds half
    /// of a change. A delivery cut short leaves this fold ahead of its reader: end the
    /// stream, and serve the next one from a new fold.
    ///
    /// # Errors
    ///
    /// [`RowsError::TooLarge`] when `snapshot` outgrows this fold's limits, before
    /// anything is cut into messages. The fold keeps the rows its reader was sent; end
    /// the stream. The count runs over `snapshot` before projection, so a snapshot this
    /// accepts never outgrows a reader with the same limits. Never any other error for
    /// a fold fed only through this method.
    pub fn publish(
        &mut self,
        entry: MachineId,
        snapshot: Vec<RowOp>,
        at: &str,
        request: RuntimeChangesRequest,
        page_bytes: usize,
    ) -> Result<Vec<RuntimeChange>, RowsError> {
        let first = !self.ready;
        self.apply(RuntimeChange::Snapshot { entry })?;
        self.apply(RuntimeChange::Rows {
            ops: snapshot,
            at: at.to_owned(),
        })?;
        let change = rows_pages(
            request.project(self.apply(RuntimeChange::Ready)?),
            at,
            page_bytes,
        );
        if !first && change.len() <= 1 {
            return Ok(change);
        }
        let pages = rows_pages(request.project(self.current.snapshot_ops()), at, page_bytes);
        Ok(std::iter::once(RuntimeChange::Snapshot { entry })
            .chain(pages)
            .chain([RuntimeChange::Ready])
            .collect())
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
