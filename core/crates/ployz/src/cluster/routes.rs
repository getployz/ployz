//! The Full-scope connections a Client may dial itself. A Full RPC to a named Machine goes
//! over a connection of Full scope to that Machine, not through the entry: see
//! `Client::direct_client`. The entry stays the last Machine a Device mutation reaches,
//! as the Machine-local authority of each Server asks.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ployz_core::MachineId;

use crate::context::{Connection, Transport};

/// What a command that needs Full scope holds: a connection to each Server it may dial, and
/// whether it reaches only the entry that way.
#[derive(Clone, Default)]
pub(crate) struct FullRoutes {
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
    pub(crate) fn chosen(connections: Vec<Connection>, single: bool) -> Self {
        Self {
            connections: Arc::new(connections),
            single,
            origin: Origin::Chosen,
        }
    }

    /// Routes Cloud's Server Access handed over.
    pub(crate) fn from_cloud(connections: Vec<Connection>, single: bool) -> Self {
        Self {
            connections: Arc::new(connections),
            single,
            origin: Origin::Cloud,
        }
    }

    /// These routes, every one of them dialable on its own.
    pub(crate) fn spread(&self) -> Self {
        Self {
            single: false,
            ..self.clone()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.connections.is_empty()
    }

    /// The connections a Full call may dial.
    pub(crate) fn connections(&self) -> &[Connection] {
        &self.connections
    }

    pub(crate) fn single(&self) -> bool {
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

    /// The SSH destination the person chose for each Machine a connection names, as
    /// `--connect` takes it with its user masked.
    pub(crate) fn chosen_ssh(&self) -> BTreeMap<MachineId, String> {
        if self.origin != Origin::Chosen {
            return BTreeMap::new();
        }
        self.connections
            .iter()
            .filter(|connection| matches!(connection.transport(), Transport::Ssh { .. }))
            .filter_map(|connection| {
                let machine = connection.machine_id()?;
                Some((
                    *machine,
                    crate::context::redacted(&connection.to_string()).to_string(),
                ))
            })
            .collect()
    }

    /// The Machines reached with Full scope: the entry and each Machine a connection names.
    /// None at all when no connection is held.
    pub(crate) fn machines(&self, entry: Option<MachineId>) -> BTreeSet<MachineId> {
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
    pub(crate) fn answers_for_itself(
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
    pub(crate) fn reach(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::SshDestination;

    fn ssh(destination: &str, machine: MachineId) -> Connection {
        Connection::ssh(SshDestination::parse(destination).unwrap()).with_machine_id(machine)
    }

    #[test]
    fn the_ssh_destination_chosen_for_a_machine_is_named_without_its_user() {
        let (chosen, unnamed) = (MachineId::random(), MachineId::random());
        let routes = FullRoutes::chosen(
            vec![
                ssh("session-token@203.0.113.9:19040", chosen),
                Connection::unix("/run/ployz.sock")
                    .unwrap()
                    .with_machine_id(unnamed),
            ],
            false,
        );
        assert_eq!(
            routes.chosen_ssh(),
            BTreeMap::from([(chosen, "ssh://<USER>@203.0.113.9:19040".to_owned())])
        );
        assert!(
            FullRoutes::from_cloud(vec![ssh("root@203.0.113.9", chosen)], false)
                .chosen_ssh()
                .is_empty()
        );
    }
}
