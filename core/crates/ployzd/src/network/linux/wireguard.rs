use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    net::{IpAddr, Ipv4Addr},
    path::Path,
    time::SystemTime,
};

use defguard_wireguard_rs::{
    InterfaceConfiguration, Kernel, WGApi, WireguardInterfaceApi,
    error::WireguardInterfaceError,
    host::{Host, Peer},
    key::Key,
    net::IpAddrMask,
};
use ipnet::IpNet;
use ployz_core::{
    LargePackets, LocalMachinePhase, Machine, MachineId, SelectedEndpoint, WireGuardPublicKey,
};
use serde::Deserialize;

use crate::network::{
    ChoiceRefused, EndpointChoice, MeshPeer, NetworkError, WIREGUARD_INTERFACE_NAME,
    WIREGUARD_KEEPALIVE_SECONDS, WIREGUARD_PORT, WireGuardPrivateKey, attach_peer_selections,
    checked_command, choose_endpoint,
    endpoint_memory::{self, EndpointMemory},
    path::{MIN_MTU, PathReport, ProbedPeer},
    peers_for, port_held_elsewhere,
};
use crate::{
    corrosion::{MachineView, ReplicatedObservations, ReplicatedStore},
    machine::{LocalMachineRecord, RecordOwner},
};

use super::{
    NetworkPlane,
    routes::{Family, IpRoute, RouteSpec, kernel_routes},
};

/// A peer's routes and the MTU set on them, kept while that peer's key holds both routes:
/// a bootstrap apply keeps routes of peers it no longer plans.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Lowered {
    pub(super) mtu: u32,
    pub(super) owner: WireGuardPublicKey,
    pub(super) routes: [IpNet; 2],
}

/// The peer each allowed IP of the device leads to. WireGuard gives an allowed IP to one
/// peer only, so when two Machine Subnets overlap the route leads wherever WireGuard sends
/// it, whatever the plan's order.
pub(super) fn route_owners<'a>(
    device: impl IntoIterator<Item = &'a Peer>,
) -> BTreeMap<IpNet, WireGuardPublicKey> {
    device
        .into_iter()
        .flat_map(|peer| {
            let owner = WireGuardPublicKey(peer.public_key.as_array());
            peer.allowed_ips
                .iter()
                .filter_map(|address| IpNet::new(address.address, address.cidr).ok())
                .map(move |route| (route, owner))
        })
        .collect()
}

/// Whether every one of `routes` leads to `owner`. A lowered MTU, or a probe report, of a
/// peer that lost a route never touches the replacement Machine that took its freed IPv4
/// subnet; that Machine starts at the full MTU, and its own probe lowers it again.
pub(super) fn owns_routes(
    owners: &BTreeMap<IpNet, WireGuardPublicKey>,
    owner: WireGuardPublicKey,
    routes: &[IpNet; 2],
) -> bool {
    routes.iter().all(|route| owners.get(route) == Some(&owner))
}

/// The routes `ployz-wg` should carry: each allowed IP of the `device` peers but the
/// `departing` ones, leading to the peer that holds it, with `gateway` as the source of
/// IPv4 routes. A `lowered` MTU applies while its peer still holds both its routes; one
/// whose peer lost either is dropped.
pub(super) fn desired_routes<'a>(
    device: impl IntoIterator<Item = &'a Peer>,
    departing: &[&Key],
    lowered: &mut BTreeMap<MachineId, Lowered>,
    gateway: Ipv4Addr,
) -> BTreeMap<IpNet, RouteSpec> {
    let owners = route_owners(
        device
            .into_iter()
            .filter(|peer| !departing.contains(&&peer.public_key)),
    );
    lowered.retain(|_, lowered| owns_routes(&owners, lowered.owner, &lowered.routes));
    owners
        .into_iter()
        .map(|(prefix, owner)| {
            let mtu = lowered
                .values()
                .find(|lowered| lowered.owner == owner && lowered.routes.contains(&prefix))
                .map(|lowered| lowered.mtu);
            let source = prefix.addr().is_ipv4().then_some(gateway);
            (prefix, RouteSpec { owner, source, mtu })
        })
        .collect()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum PeerSet {
    /// Adds to the installed peers, which stay unless Device enforcement refuses them.
    Bootstrap,
    /// Replaces the installed peers. `answered` holds the Machines the store answered for,
    /// listed or removed; a trusted Member it doesn't answer for stays.
    Snapshot { answered: BTreeSet<MachineId> },
}

impl PeerSet {
    pub(super) fn answered(&self) -> Option<&BTreeSet<MachineId>> {
        match self {
            Self::Bootstrap => None,
            Self::Snapshot { answered } => Some(answered),
        }
    }

    pub(super) fn replaces(&self) -> bool {
        matches!(self, Self::Snapshot { .. })
    }
}

pub(super) fn read_retained_device(
    wireguard: &WGApi<Kernel>,
    private_key: &WireGuardPrivateKey,
    machine: &Machine,
) -> Result<Option<Host>, NetworkError> {
    validate_machine_identity(private_key, machine.public_key)?;
    let Some((host, addresses)) = read_device(wireguard)? else {
        return Ok(None);
    };
    validate_retained_device(&host, private_key, machine, &addresses)?;
    Ok(Some(host))
}

/// The `ployz-wg` device and, when it holds no key, its addresses.
pub(super) fn read_device(
    wireguard: &WGApi<Kernel>,
) -> Result<Option<(Host, Vec<IpAddrMask>)>, NetworkError> {
    if !wireguard_device_exists()? {
        return Ok(None);
    }
    let host = wireguard.read_interface_data()?;
    let addresses = if host.private_key.is_none() {
        wireguard_addresses()?
    } else {
        Vec::new()
    };
    Ok(Some((host, addresses)))
}

pub(super) fn wireguard_device_exists() -> io::Result<bool> {
    Path::new("/sys/class/net")
        .join(WIREGUARD_INTERFACE_NAME)
        .try_exists()
}

const RETAINED_DEVICE_RECOVERY: &str = "run `systemctl stop ployz.socket ployz`; run `ip link delete ployz-wg`; run `systemctl reset-failed ployz.socket ployz`; run `systemctl start ployz`";

pub(super) fn validate_machine_identity(
    private_key: &WireGuardPrivateKey,
    machine_key: WireGuardPublicKey,
) -> Result<(), NetworkError> {
    if private_key.public_key() != machine_key {
        return Err(NetworkError::WireGuardConflict {
            reason: "the private key identity differs from the Machine record",
            recovery: "rerun the Ployz install command with `--reset` at the end; this removes every container Ployz runs on the server",
        });
    }
    Ok(())
}

pub(super) fn validate_retained_device(
    host: &Host,
    private_key: &WireGuardPrivateKey,
    machine: &Machine,
    addresses: &[IpAddrMask],
) -> Result<(), NetworkError> {
    validate_machine_identity(private_key, machine.public_key)?;
    let Some(key) = &host.private_key else {
        let management = IpAddrMask::host(IpAddr::V6(machine.management_address().0));
        return if host.peers.is_empty() && addresses.iter().all(|address| *address == management) {
            Ok(())
        } else {
            Err(NetworkError::WireGuardConflict {
                reason: "the keyless device has peers or unrelated addresses",
                recovery: RETAINED_DEVICE_RECOVERY,
            })
        };
    };
    if WireGuardPublicKey(key.public_key().as_array()) != machine.public_key {
        return Err(NetworkError::WireGuardConflict {
            reason: "the existing device identity differs from the Machine record",
            recovery: RETAINED_DEVICE_RECOVERY,
        });
    }
    if host.listen_port != WIREGUARD_PORT {
        return Err(NetworkError::WireGuardConflict {
            reason: "the existing device listen port differs from the mesh port",
            recovery: RETAINED_DEVICE_RECOVERY,
        });
    }
    Ok(())
}

fn wireguard_addresses() -> Result<Vec<IpAddrMask>, NetworkError> {
    #[derive(Deserialize)]
    struct Interface {
        addr_info: Vec<Address>,
    }
    #[derive(Deserialize)]
    struct Address {
        local: IpAddr,
        prefixlen: u8,
    }
    let output = checked_command(
        "ip",
        &["-json", "address", "show", "dev", WIREGUARD_INTERFACE_NAME],
    )?;
    let interfaces: Vec<Interface> = serde_json::from_slice(&output.stdout)?;
    Ok(interfaces
        .into_iter()
        .flat_map(|interface| interface.addr_info)
        .map(|address| IpAddrMask::new(address.local, address.prefixlen))
        .collect())
}

pub(super) fn seed_retained_selections(
    planned: &[MeshPeer],
    previous: &mut Vec<MeshPeer>,
    installed: &HashMap<Key, Peer>,
    now: SystemTime,
) {
    for peer in planned {
        if previous
            .iter()
            .any(|previous| previous.machine_id == peer.machine_id)
        {
            continue;
        }
        if let Some(endpoint) = installed
            .get(&Key::new(peer.public_key.0))
            .and_then(|peer| peer.endpoint)
        {
            let mut peer = peer.clone();
            peer.selection.bind(Some(SelectedEndpoint(endpoint)), now);
            previous.push(peer);
        }
    }
}

/// The peers a snapshot plans. A store that never held a row for another Machine, such as
/// one recreated after its `store.db` was lost, can't say who left: it plans the bootstrap
/// peers too, and its plan only adds (a [`PeerSet::Bootstrap`]), so the peers that carry
/// its gossip stay, unless Device enforcement refuses them. A removed Machine's row leaves
/// its key behind, so a removal still prunes.
pub(super) fn snapshot_peers(
    machine_id: &MachineId,
    snapshot: &ReplicatedObservations<Machine, MachineId>,
    accepts: impl Fn(&Machine) -> bool,
    bootstrap: &[MeshPeer],
    joining: bool,
    held_another_machine: bool,
) -> Option<Vec<MeshPeer>> {
    if !snapshot.incomplete_ids.is_empty() {
        return None;
    }
    let mut peers = peers_for(
        machine_id,
        snapshot
            .observations
            .iter()
            .filter(|machine| accepts(machine)),
    );
    if joining || !held_another_machine {
        let known = peers
            .iter()
            .map(|peer| peer.machine_id)
            .collect::<BTreeSet<_>>();
        peers.extend(
            bootstrap
                .iter()
                .filter(|peer| !known.contains(&peer.machine_id))
                .cloned(),
        );
    }
    Some(peers)
}

pub(super) struct PeerChanges<'peers> {
    pub(super) updates: Vec<&'peers Peer>,
    pub(super) removals: Vec<&'peers Key>,
    /// `false` while the device keeps a peer the plan doesn't list, or while a bootstrap
    /// plan has peers on either side, so the caller applies a later read again.
    pub(super) settled: bool,
}

pub(super) fn peer_changes<'peers>(
    installed: &'peers HashMap<Key, Peer>,
    planned: &'peers [Peer],
    set: &PeerSet,
    keeps_unlisted: impl Fn(&Key) -> bool,
) -> PeerChanges<'peers> {
    let updates = planned
        .iter()
        .filter(|peer| {
            let Some(current) = installed.get(&peer.public_key) else {
                return true;
            };
            set.replaces()
                && (current.allowed_ips.len() != peer.allowed_ips.len()
                    || !peer
                        .allowed_ips
                        .iter()
                        .all(|ip| current.allowed_ips.contains(ip))
                    || peer
                        .endpoint
                        .is_some_and(|endpoint| current.endpoint != Some(endpoint))
                    || current.persistent_keepalive_interval != peer.persistent_keepalive_interval)
        })
        .collect::<Vec<_>>();
    let (kept, removals): (Vec<_>, Vec<_>) = installed
        .keys()
        .filter(|key| !planned.iter().any(|peer| &peer.public_key == *key))
        .partition(|key| keeps_unlisted(key));
    let settled = kept.is_empty() && (set.replaces() || installed.is_empty() && planned.is_empty());
    PeerChanges {
        updates,
        removals,
        settled,
    }
}

pub(super) fn peer_routes<'peers>(
    peers: impl Iterator<Item = &'peers Peer>,
) -> Result<BTreeSet<IpNet>, NetworkError> {
    peers
        .flat_map(|peer| &peer.allowed_ips)
        .map(|address| {
            IpNet::new(address.address, address.cidr)
                .map_err(|error| NetworkError::Io(io::Error::other(error)))
        })
        .collect()
}

pub(super) fn wireguard_peer(config: &MeshPeer, endpoint: Option<SelectedEndpoint>) -> Peer {
    let mut peer = Peer::new(Key::new(config.public_key.0));
    peer.allowed_ips = config
        .allowed_ips
        .iter()
        .map(|network| IpAddrMask::new(network.addr(), network.prefix_len()))
        .collect();
    peer.endpoint = endpoint.map(|endpoint| endpoint.0);
    peer.persistent_keepalive_interval = Some(WIREGUARD_KEEPALIVE_SECONDS);
    peer
}

pub(super) fn rebuild_selections(
    planned: Vec<MeshPeer>,
    mut previous: Vec<MeshPeer>,
    installed: &HashMap<Key, Peer>,
    persisted: &BTreeMap<MachineId, SelectedEndpoint>,
    now: SystemTime,
) -> (Vec<MeshPeer>, Vec<(MachineId, SelectedEndpoint)>) {
    let carried = previous
        .iter()
        .map(|peer| peer.machine_id)
        .collect::<BTreeSet<_>>();
    seed_retained_selections(&planned, &mut previous, installed, now);
    let peers = attach_peer_selections(planned, previous, persisted, now);
    let roamed_while_away = peers
        .iter()
        .filter(|peer| !carried.contains(&peer.machine_id))
        .filter_map(|peer| {
            let device = installed.get(&Key::new(peer.public_key.0))?;
            let endpoint = SelectedEndpoint(device.endpoint?);
            let tried = persisted.contains_key(&peer.machine_id)
                || device
                    .last_handshake
                    .is_some_and(|handshake| handshake > SystemTime::UNIX_EPOCH);
            (tried
                && peer.selected() == Some(endpoint)
                && persisted.get(&peer.machine_id) != Some(&endpoint))
            .then_some((peer.machine_id, endpoint))
        })
        .collect();
    (peers, roamed_while_away)
}

impl NetworkPlane {
    /// Set the MTU of a peer's routes to what its path carries, and record the path.
    pub(super) fn apply_path(&mut self, report: PathReport) {
        let Some(peer) = self
            .endpoint_peers
            .iter()
            .chain(&self.bootstrap_peers)
            .find(|peer| peer.machine_id == report.machine_id)
            .cloned()
        else {
            return;
        };
        // A report from a round that began before the peer lost its routes is stale. Read the
        // owners now: an endpoint write can move an overlapping subnet's allowed IP. A device
        // that can't be read owns nothing, so no report passes on a guess.
        let Ok(device) = self.wireguard.read_interface_data() else {
            return;
        };
        if !owns_routes(
            &route_owners(device.peers.values()),
            peer.public_key,
            &peer.allowed_ips,
        ) {
            return;
        }
        let name = &peer.name;
        let path = report.path;
        let before = self.paths.get(&peer.machine_id);
        let lowered = (path.mtu < self.mtu).then_some(path.mtu);
        match lowered {
            Some(mtu) => self.lowered.insert(
                peer.machine_id,
                Lowered {
                    mtu,
                    owner: peer.public_key,
                    routes: peer.allowed_ips,
                },
            ),
            None => self.lowered.remove(&peer.machine_id),
        };
        let desired = desired_routes(
            device.peers.values(),
            &[],
            &mut self.lowered,
            self.machine.subnet.gateway().0,
        );
        if let Err(error) = self.routes.install(&desired, &mut IpRoute) {
            eprintln!(
                "failed to set the MTU of the routes to {name}: {error}",
                error = ployz_core::error_chain::inline(&error),
            );
            return;
        }
        self.paths.set(peer.machine_id, path, report.rtt);
        // The prober reports every known path each round; log only a change.
        if before == Some(path) {
            return;
        }
        let full = self.mtu;
        match (path.large_packets, lowered) {
            (LargePackets::Dropped, _)
                if before.map(|path| path.large_packets) != Some(LargePackets::Dropped) =>
            {
                eprintln!(
                    "large packets to {name} are dropped: small packets cross the mesh path, but not even {MIN_MTU}-byte ones, so calls with large replies to {name} fail"
                )
            }
            (LargePackets::Carried, Some(mtu))
                if before.is_some_and(|path| path.large_packets == LargePackets::Dropped) =>
            {
                eprintln!(
                    "the mesh path to {name} carries {mtu}-byte packets again; its routes carry at most {mtu} bytes, below the WireGuard MTU of {full}"
                )
            }
            (LargePackets::Carried, Some(mtu)) => eprintln!(
                "large packets to {name} were lost on the mesh path; its routes now carry at most {mtu} bytes, below the WireGuard MTU of {full}"
            ),
            (LargePackets::Carried, None)
                if before.is_some_and(|path| {
                    path.mtu < full || path.large_packets != LargePackets::Carried
                }) =>
            {
                eprintln!(
                    "the mesh path to {name} carries {full}-byte packets again; its routes use the WireGuard MTU"
                )
            }
            _ => {}
        }
    }

    /// Rebuild from the view's latest snapshot while `pending`, which stays set until a
    /// rebuild settles. An unsettled rebuild may have added peers, so the same snapshot
    /// must be applied again to prune them, even when no change wakes the mesh.
    pub(super) async fn rebuild_when_pending(
        &mut self,
        replicated: &ReplicatedStore,
        machines: &MachineView,
        pending: &mut bool,
        local: &RecordOwner,
        memory: &EndpointMemory,
    ) -> io::Result<()> {
        if !*pending {
            return Ok(());
        }
        let Some(snapshot) = machines.current() else {
            return Ok(());
        };
        *pending = !self
            .rebuild(replicated, &snapshot, local, memory)
            .await
            .map_err(io::Error::other)?;
        Ok(())
    }

    /// Whether the snapshot is settled. `false` when the store couldn't be read, or when
    /// the device keeps a peer the snapshot doesn't list, so a later tick reads again. Rows
    /// the record refuses now are left out, though the store accepted them when it read
    /// the snapshot: a Forget denies the Machine here before its row is deleted.
    async fn rebuild(
        &mut self,
        replicated: &ReplicatedStore,
        snapshot: &ReplicatedObservations<Machine, MachineId>,
        local: &RecordOwner,
        memory: &EndpointMemory,
    ) -> Result<bool, NetworkError> {
        let held_another_machine = match replicated.held_another_machine(&self.machine.id).await {
            Ok(held) => held,
            Err(error) => {
                eprintln!(
                    "failed to read whether this Corrosion store has held another Machine: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                return Ok(false);
            }
        };
        let record = local.record();
        let accepted: BTreeSet<MachineId> = record
            .bootstrap()
            .iter()
            .map(|machine| machine.id)
            .collect();
        self.bootstrap_peers
            .retain(|peer| accepted.contains(&peer.machine_id));
        let listed = snapshot
            .observations
            .iter()
            .filter(|machine| record.accepts_machine(machine))
            .map(|machine| machine.id)
            .collect::<BTreeSet<_>>();
        let Some(planned) = snapshot_peers(
            &self.machine.id,
            snapshot,
            |machine| listed.contains(&machine.id),
            &self.bootstrap_peers,
            record.phase() == LocalMachinePhase::Joining,
            held_another_machine,
        ) else {
            return Ok(true);
        };
        let host = self.wireguard.read_interface_data()?;
        let set = match held_another_machine {
            false => PeerSet::Bootstrap,
            true => {
                let mut answered = listed;
                let unlisted = record.unlisted_trusted_machines(
                    |key| host.peers.contains_key(&Key::new(key.0)),
                    &answered,
                );
                match replicated.removed_machines(&unlisted).await {
                    Ok(removed) => answered.extend(removed),
                    Err(error) => {
                        eprintln!(
                            "failed to read which Machines this Corrosion store removed: {error}",
                            error = ployz_core::error_chain::inline(&error),
                        );
                        return Ok(false);
                    }
                }
                PeerSet::Snapshot { answered }
            }
        };
        let selected = &record.selected_endpoints;
        let now = SystemTime::now();
        let previous = std::mem::take(&mut self.endpoint_peers);
        let (planned, roamed_while_away) =
            rebuild_selections(planned, previous, &host.peers, selected, now);
        let settled = self.apply_peers(&planned, &set, &record)?;
        self.endpoint_peers = planned;
        for (peer, endpoint) in roamed_while_away {
            memory.remember(peer, endpoint);
        }
        Ok(settled)
    }

    pub(super) fn configure_device(
        &self,
        private_key: &WireGuardPrivateKey,
        initialize: bool,
    ) -> Result<(), NetworkError> {
        let address = IpAddrMask::host(IpAddr::V6(self.machine.management_address().0));
        if initialize {
            self.wireguard
                .configure_interface(&InterfaceConfiguration {
                    name: WIREGUARD_INTERFACE_NAME.into(),
                    prvkey: private_key.encoded(),
                    addresses: vec![address],
                    port: WIREGUARD_PORT,
                    peers: Vec::new(),
                    mtu: Some(self.mtu),
                })
                .map_err(|error| self.port_clash(error))?;
        } else {
            self.wireguard.assign_address(&address)?;
            checked_command(
                "ip",
                &[
                    "link",
                    "set",
                    "dev",
                    WIREGUARD_INTERFACE_NAME,
                    "mtu",
                    &self.mtu.to_string(),
                ],
            )?;
        }
        Ok(())
    }

    /// Names another program holding the WireGuard port, unless this interface listens on it
    /// already and the setup failed after that.
    fn port_clash(&self, failure: WireguardInterfaceError) -> NetworkError {
        let listening = self
            .wireguard
            .read_interface_data()
            .is_ok_and(|host| host.listen_port == WIREGUARD_PORT);
        if listening {
            return failure.into();
        }
        port_held_elsewhere(WIREGUARD_PORT, failure)
    }

    /// Whether the plan settled, as [`PeerChanges::settled`] says.
    pub(super) fn apply_peers(
        &mut self,
        peers: &[MeshPeer],
        set: &PeerSet,
        record: &LocalMachineRecord,
    ) -> Result<bool, NetworkError> {
        let wg_peers = peers
            .iter()
            .map(|peer| wireguard_peer(peer, peer.selected()))
            .collect::<Vec<_>>();
        let host = self.wireguard.read_interface_data()?;
        let changes = peer_changes(&host.peers, &wg_peers, set, |key| {
            record.keeps_unlisted_peer(&WireGuardPublicKey(key.as_array()), set.answered())
        });
        for peer in &changes.updates {
            self.wireguard.configure_peer(peer)?;
        }
        let written = self.wireguard.read_interface_data()?;
        let desired = desired_routes(
            written.peers.values(),
            &changes.removals,
            &mut self.lowered,
            self.machine.subnet.gateway().0,
        );
        self.paths.retain(|machine_id| {
            self.lowered.contains_key(machine_id)
                || peers.iter().any(|peer| peer.machine_id == *machine_id)
        });
        self.routes.install(&desired, &mut IpRoute)?;
        for key in changes.removals {
            self.wireguard.remove_peer(key)?;
        }
        self.routes.prune(&desired, &mut IpRoute);
        self.probed.send_replace(
            peers
                .iter()
                .map(|peer| ProbedPeer {
                    machine_id: peer.machine_id,
                    name: peer.name.clone(),
                    address: ployz_core::management_address(peer.public_key).0,
                })
                .collect(),
        );
        Ok(changes.settled)
    }

    pub(super) fn poll_endpoints(&mut self, memory: &EndpointMemory) {
        let host = match self.wireguard.read_interface_data() {
            Ok(host) => host,
            Err(error) => {
                eprintln!(
                    "failed to poll WireGuard device: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                return;
            }
        };
        let now = SystemTime::now();
        let mut wrote = false;
        for peer in &mut self.endpoint_peers {
            let key = Key::new(peer.public_key.0);
            let device = host.peers.get(&key);
            let before = peer.selected();
            let Some(endpoint) = peer.poll(
                &self.paths,
                now,
                device.and_then(|peer| peer.last_handshake),
                device.and_then(|peer| peer.endpoint),
            ) else {
                continue;
            };
            if let Err(error) = self
                .wireguard
                .configure_peer(&wireguard_peer(peer, Some(endpoint)))
            {
                eprintln!(
                    "failed to update WireGuard peer endpoint: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                continue;
            }
            wrote = true;
            if before != Some(endpoint) {
                memory.remember(peer.machine_id, endpoint);
            }
        }
        if wrote {
            self.follow_allowed_ips();
        }
    }

    /// Route each allowed IP to the peer that holds it after an endpoint write, which sends
    /// a peer's full allowed IPs and so can move an overlapping subnet from another peer.
    fn follow_allowed_ips(&mut self) {
        let device = match self.wireguard.read_interface_data() {
            Ok(device) => device,
            Err(error) => {
                eprintln!(
                    "failed to read the WireGuard device after an endpoint change: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                return;
            }
        };
        let desired = desired_routes(
            device.peers.values(),
            &[],
            &mut self.lowered,
            self.machine.subnet.gateway().0,
        );
        if let Err(error) = self.routes.install(&desired, &mut IpRoute) {
            eprintln!(
                "failed to route the mesh after an endpoint change: {error}",
                error = ployz_core::error_chain::inline(&error),
            );
        }
        self.routes.prune(&desired, &mut IpRoute);
    }

    /// Repair the managed routes the kernel lost or holds differently from what the device's
    /// peers lead to now. Routes Ployz doesn't manage are left alone.
    pub(super) fn audit_routes(&mut self) {
        let device = match self.wireguard.read_interface_data() {
            Ok(device) => device,
            Err(error) => {
                eprintln!(
                    "failed to read the WireGuard device to check its routes: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                return;
            }
        };
        let desired = desired_routes(
            device.peers.values(),
            &[],
            &mut self.lowered,
            self.machine.subnet.gateway().0,
        );
        for family in [Family::V4, Family::V6] {
            let table = kernel_routes(family)
                .inspect_err(|error| {
                    eprintln!(
                        "failed to read the {family} routes on {WIREGUARD_INTERFACE_NAME}, so each is written again: {error}",
                        error = ployz_core::error_chain::inline(error),
                    );
                })
                .ok();
            if let Err(error) = self
                .routes
                .audit(family, table.as_ref(), &desired, &mut IpRoute)
            {
                eprintln!(
                    "failed to repair a mesh route: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
            }
        }
    }

    pub(super) async fn apply_choice(&mut self, choice: EndpointChoice, memory: &EndpointMemory) {
        let EndpointChoice {
            peer,
            endpoint,
            applied,
        } = choice;
        let outcome =
            match choose_endpoint(&mut self.endpoint_peers, peer, endpoint, SystemTime::now()) {
                Ok(chosen) => self
                    .wireguard
                    .configure_peer(&wireguard_peer(chosen, Some(endpoint)))
                    .map_err(|error| {
                        eprintln!(
                            "failed to dial the operator's WireGuard endpoint: {error}",
                            error = ployz_core::error_chain::inline(&error),
                        );
                        ChoiceRefused::WireGuard
                    }),
                Err(refused) => Err(refused),
            };
        if outcome.is_ok() {
            self.follow_allowed_ips();
        }
        let outcome = match outcome {
            Ok(()) => memory.commit(peer, endpoint).await.map_err(|error| {
                endpoint_memory::log(&error);
                ChoiceRefused::NotSaved
            }),
            refused => refused,
        };
        let _ = applied.send(outcome);
    }
}
