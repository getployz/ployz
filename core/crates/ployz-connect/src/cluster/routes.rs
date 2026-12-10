//! The Full-scope connections a Client may dial itself. A Full RPC to a named Machine goes
//! over a connection of Full scope to that Machine, not through the entry: see
//! `Client::direct_client`. The entry stays the last Machine a Device mutation reaches,
//! as the Machine-local authority of each Server asks.

use std::{collections::BTreeSet, sync::Arc};

use ployz_core::MachineId;

use crate::context::{Connection, Transport};

/// What a command that needs Full scope holds: a connection to each Server it may dial, and
/// whether it reaches only the entry that way.
#[derive(Clone, Default)]
pub struct FullRoutes {
    connections: Arc<Vec<Connection>>,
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

impl FullRoutes {
    /// Routes the person chose: `--connect`, a saved context, or the local socket.
    #[must_use]
    pub fn chosen(connections: Vec<Connection>, single: bool) -> Self {
        Self {
            connections: Arc::new(connections),
            single,
            origin: Origin::Chosen,
        }
    }

    /// Routes Cloud's Server Access handed over.
    #[must_use]
    pub fn from_cloud(connections: Vec<Connection>, single: bool) -> Self {
        Self {
            connections: Arc::new(connections),
            single,
            origin: Origin::Cloud,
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

    /// The connection of Full scope that names `machine`.
    pub(super) fn to(&self, machine: &str) -> Option<&Connection> {
        self.connections.iter().find(|connection| {
            connection
                .machine_id()
                .is_some_and(|id| id.as_str() == machine)
        })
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
