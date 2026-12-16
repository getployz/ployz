//! The connections a Client sends a targeted call over. A call to a named Machine goes over
//! this client's own connection to that exact Machine ID, never through the entry or any
//! other Server: see `Client::routed`. The entry stays the last Machine a Device mutation
//! reaches, as the Machine-local authority of each Server asks.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ployz_core::MachineId;

use super::Client;
use crate::context::{Connection, Transport};

/// A route's dialled client, shared by every clone of the routes so a target is dialled
/// once and its connection reused. Empty until the first call, and again after a redial
/// drops it.
pub(super) type Held = Arc<tokio::sync::Mutex<Option<Client>>>;

/// The connection to each Server a command may call directly, and whether it reaches
/// only the entry with Full scope.
#[derive(Clone, Default)]
pub struct Routes {
    connections: Arc<Vec<Connection>>,
    /// One slot per exact Machine ID a connection names, the first such connection's.
    held: Arc<BTreeMap<MachineId, (usize, Held)>>,
    /// Whether only the entry Machine is reachable with Full scope, however many
    /// connections name others.
    single: bool,
    origin: Origin,
}

/// Who picked a route's endpoint. A Server reached over a route Cloud handed over doesn't
/// answer for itself whatever the transport: Cloud can name an SSH endpoint of its own.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Origin {
    /// `--connect`, a saved context, or the local socket.
    Chosen,
    /// Cloud's Server Access. The default, so a route answers for its Server only when it
    /// was built as chosen.
    #[default]
    Cloud,
}

impl Routes {
    /// Routes the person chose: `--connect`, a saved context, or the local socket.
    #[must_use]
    pub fn chosen(connections: Vec<Connection>, single: bool) -> Self {
        Self::new(connections, single, Origin::Chosen)
    }

    /// Routes Cloud's Server Access handed over.
    #[must_use]
    pub fn from_cloud(connections: Vec<Connection>, single: bool) -> Self {
        Self::new(connections, single, Origin::Cloud)
    }

    fn new(connections: Vec<Connection>, single: bool, origin: Origin) -> Self {
        let mut held = BTreeMap::new();
        for (index, connection) in connections.iter().enumerate() {
            if let Some(machine) = connection.machine_id() {
                held.entry(*machine)
                    .or_insert_with(|| (index, Held::default()));
            }
        }
        Self {
            connections: Arc::new(connections),
            held: Arc::new(held),
            single,
            origin,
        }
    }

    /// These routes, every one of them dialable on its own.
    #[must_use]
    pub fn spread(&self) -> Self {
        Self {
            single: false,
            ..self.clone()
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.connections.is_empty()
    }

    /// The connections a Full call may dial.
    #[must_use]
    pub fn connections(&self) -> &[Connection] {
        &self.connections
    }

    #[must_use]
    pub fn single(&self) -> bool {
        self.single
    }

    /// The connection that names exactly `machine`, with its held client. A name, or an ID
    /// no connection names, has none.
    pub(super) fn to(&self, machine: &str) -> Option<(&Connection, &Held)> {
        let machine = MachineId::parse(machine).ok()?;
        let (index, held) = self.held.get(&machine)?;
        Some((self.connections.get(*index)?, held))
    }

    /// Drop `machine`'s held client, so its next call dials the same connection again.
    pub(super) async fn redial(&self, machine: &str) {
        if let Some((_, held)) = self.to(machine) {
            held.lock().await.take();
        }
    }

    /// The Machines reached with Full scope: the entry and each Machine a connection names.
    /// None at all when no connection is held.
    #[must_use]
    pub fn machines(&self, entry: Option<MachineId>) -> BTreeSet<MachineId> {
        if self.connections.is_empty() {
            return BTreeSet::new();
        }
        entry
            .into_iter()
            .chain(
                self.connections
                    .iter()
                    .filter_map(|connection| connection.machine_id().copied()),
            )
            .collect()
    }

    /// Whether `machine` answers for itself: reached on a route the person chose, over a
    /// transport `own` holds as their own Full access, so what it reports is its own word
    /// and not Cloud's.
    pub fn answers_for_itself(
        &self,
        machine: &MachineId,
        entry: Option<&MachineId>,
        entry_connection: &Connection,
        own: impl Fn(&Transport) -> bool,
    ) -> bool {
        self.origin == Origin::Chosen && self.reach(machine, entry, entry_connection, own)
    }

    /// Whether `machine` is reached over a transport `full` accepts. The entry is reached
    /// over `entry_connection`; any other Machine over its own connection.
    pub fn reach(
        &self,
        machine: &MachineId,
        entry: Option<&MachineId>,
        entry_connection: &Connection,
        full: impl Fn(&Transport) -> bool,
    ) -> bool {
        if self.connections.is_empty() {
            return false;
        }
        if entry == Some(machine) {
            return full(entry_connection.transport());
        }
        self.connections.iter().any(|connection| {
            connection.machine_id() == Some(machine) && full(connection.transport())
        })
    }
}
