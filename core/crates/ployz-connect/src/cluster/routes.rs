//! The connections a Client sends a targeted call over. A call to a named Machine goes over
//! this client's own connection to that exact Machine ID, never through the entry or any
//! other Server. See `Client::routed`.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    sync::Arc,
};

use ployz_core::{MachineId, MachineName, MachineObservation, ManagementIdentity};
use serde::{Deserialize, Serialize};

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

/// A Server as an entry's listing names it: enough to dial it directly as a Device, and no
/// secret, so it can be remembered on disk. The Server's own report gives its Management
/// Identity and public addresses, pinned to the key its signed membership names.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub machine_id: MachineId,
    pub name: MachineName,
    #[serde(with = "identity_hex")]
    pub identity: ManagementIdentity,
    #[serde(default)]
    pub addresses: Vec<IpAddr>,
}

impl Peer {
    /// The peers `listed` names that report a Management Identity. A Server whose daemon
    /// reports none gets no route, so a call to it fails as unrouted rather than guessed.
    #[must_use]
    pub fn listed(listed: &[MachineObservation]) -> Vec<Self> {
        listed
            .iter()
            .filter_map(|observed| {
                let machine = &observed.machine;
                let addresses = machine
                    .public_ip
                    .into_iter()
                    .chain(
                        machine
                            .advertised_endpoints
                            .iter()
                            .map(|endpoint| endpoint.0.ip()),
                    )
                    .collect::<BTreeSet<_>>();
                Some(Self {
                    machine_id: machine.id,
                    name: machine.name.clone(),
                    identity: machine.runtime.management_identity?,
                    addresses: addresses.into_iter().collect(),
                })
            })
            .collect()
    }

    /// A Management connection to this Server, proving the Device whose key is `device`.
    /// The Server's management ALPN checks that key like any other caller's.
    #[must_use]
    pub fn connection(&self, device: [u8; 32]) -> Connection {
        Connection::device_to(self.identity, device)
            .with_machine_id(self.machine_id)
            .with_name(self.name.to_string())
            .with_address_hints(self.addresses.clone())
    }
}

mod identity_hex {
    use ployz_core::ManagementIdentity;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(
        identity: &ManagementIdentity,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&identity.to_hex())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<ManagementIdentity, D::Error> {
        ManagementIdentity::parse_hex(&String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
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

    /// These routes and one more for each of `peers` no route names yet, dialled as the
    /// Device whose key is `device` only when a call first goes to it.
    #[must_use]
    pub fn from_directory(&self, peers: &[Peer], device: [u8; 32]) -> Self {
        let mut connections = (*self.connections).clone();
        connections.extend(
            peers
                .iter()
                .filter(|peer| !self.held.contains_key(&peer.machine_id))
                .map(|peer| peer.connection(device)),
        );
        Self::new(connections, self.single, self.origin)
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

    pub(super) fn to(&self, machine: &str) -> Option<(&Connection, &Held)> {
        let machine = MachineId::parse(machine).ok()?;
        let (index, held) = self.held.get(&machine)?;
        Some((self.connections.get(*index)?, held))
    }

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
