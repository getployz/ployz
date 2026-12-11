use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    path::Path,
    process::{Command, Output},
    time::{Duration, SystemTime},
};

use ipnet::IpNet;
use ployz_core::{
    AdvertisedEndpoint, Machine, MachineId, MachineName, SelectedEndpoint, WireGuardPublicKey,
};
pub use ployz_core::{CORROSION_GOSSIP_PORT, MACHINE_API_PORT, UNREGISTRY_PORT, WIREGUARD_PORT};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

mod docker_firewall;
mod endpoint_memory;
mod endpoints;
mod firewall;
mod linux;
mod path;

pub use crate::docker::TUNNEL_NETWORK_NAME;
pub use endpoints::{DiscoveredNetwork, discover_network};
pub(crate) use endpoints::{has_ipv4_route, interface_addresses};
pub use firewall::{
    BridgeFence, Installed, Restored, apply_firewall_rules, fence_builder, remove_unknown_retired,
};
pub(crate) use linux::bridge;
pub use linux::bridge::DOCKER_NETWORK_NAME;
pub use linux::bridge::retired::Retired;
pub use linux::{Leftover, NetworkPlane};
pub use path::PathBook;

pub const WIREGUARD_INTERFACE_NAME: &str = "ployz-wg";
pub const WIREGUARD_KEEPALIVE_SECONDS: u16 = 25;
pub const ENDPOINT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(15);
pub const PEER_DOWN_INTERVAL: Duration = Duration::from_secs(180 + 5 + 90);
/// The longest a down peer keeps one endpoint before the next is tried. Each try
/// without a handshake doubles the wait from [`ENDPOINT_CONNECTION_TIMEOUT`].
const ROTATION_CAP: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireGuardPrivateKey([u8; 32]);

impl WireGuardPrivateKey {
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn generate() -> Self {
        Self(defguard_wireguard_rs::key::Key::generate().as_array())
    }

    #[must_use]
    pub fn public_key(&self) -> WireGuardPublicKey {
        WireGuardPublicKey(
            defguard_wireguard_rs::key::Key::new(self.0)
                .public_key()
                .as_array(),
        )
    }

    pub(crate) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn encoded(&self) -> String {
        defguard_wireguard_rs::key::Key::new(self.0).to_string()
    }
}

impl std::fmt::Debug for WireGuardPrivateKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("WireGuardPrivateKey(REDACTED)")
    }
}

#[derive(Debug, Error)]
pub enum NetworkError {
    #[error(
        "refusing to change the retained WireGuard interface: {reason}; safe recovery: {recovery}"
    )]
    WireGuardConflict {
        reason: &'static str,
        recovery: &'static str,
    },
    #[error(
        "refusing to replace the existing Docker network: {reason}; expected: {expected}; observed: {observed}; safe recovery: {recovery}"
    )]
    DockerNetworkConflict {
        reason: String,
        expected: String,
        observed: String,
        recovery: &'static str,
    },
    #[error("network I/O failed")]
    Io(#[from] std::io::Error),
    #[error("Docker network operation failed")]
    Docker(#[from] bollard::errors::Error),
    #[error("WireGuard operation failed")]
    WireGuard(#[from] defguard_wireguard_rs::error::WireguardInterfaceError),
    #[error(
        "the Docker bridge was fenced from the mesh, but the fence can no longer be kept: {cause}"
    )]
    BridgeUnfenced { cause: String },
    #[error(
        "Docker doesn't pass forwarded IPv4 through iptables' DOCKER-USER chain{}, so Ployz's rules for the bridge never run. Ployz needs Docker's iptables firewall backend: fix Docker's settings, then `systemctl restart docker` and `systemctl restart ployz`",
        cause.as_deref().map(|cause| format!(" ({cause})")).unwrap_or_default()
    )]
    DockerFirewallBackend { cause: Option<String> },
    #[error("endpoint discovery request failed")]
    Http(#[from] reqwest::Error),
    #[error("endpoint discovery output is invalid")]
    Json(#[from] serde_json::Error),
    #[error("{program} failed: {stderr}")]
    Command { program: String, stderr: String },
    #[error(
        "traffic between Containers on this Server has to pass the firewall, which needs the kernel's br_netfilter module, and {cause}"
    )]
    BridgeFilterMissing { cause: String },
    #[error(
        "UDP port {port} is in use by {}, so WireGuard can't listen; find it with sudo ss -ulpn 'sport = :{port}' and free the port",
        holder.as_deref().unwrap_or("another program")
    )]
    WireGuardPortInUse {
        port: u16,
        holder: Option<String>,
        #[source]
        source: defguard_wireguard_rs::error::WireguardInterfaceError,
    },
}

pub use ployz_core::management_address;

pub use ployz_core::allocate_machine_subnet;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MeshPeer {
    pub machine_id: MachineId,
    pub name: MachineName,
    pub public_key: WireGuardPublicKey,
    pub allowed_ips: [IpNet; 2],
    selection: EndpointSelection,
}

impl MeshPeer {
    #[must_use]
    pub fn selected(&self) -> Option<SelectedEndpoint> {
        self.selection.selected()
    }

    /// Record in `paths` how the peer's latest handshake reads, then move to another
    /// endpoint when it reads down.
    pub(crate) fn poll(
        &mut self,
        paths: &PathBook,
        now: SystemTime,
        last_handshake: Option<SystemTime>,
        device_endpoint: Option<SocketAddr>,
    ) -> Option<SelectedEndpoint> {
        // The kernel reports a peer that never handshook at the Unix epoch.
        let last_handshake = last_handshake.filter(|handshake| *handshake > SystemTime::UNIX_EPOCH);
        paths.judge(
            self.machine_id,
            self.selection.status(now, last_handshake),
            last_handshake,
            now,
        );
        self.selection.poll(now, last_handshake, device_endpoint)
    }
}

/// An operator's Selected Endpoint for one peer, sent from the Machine API to the
/// running [`NetworkPlane`], which answers once WireGuard dials it.
#[derive(Debug)]
pub struct EndpointChoice {
    pub peer: MachineId,
    pub endpoint: SelectedEndpoint,
    pub applied: oneshot::Sender<Result<(), ChoiceRefused>>,
}

#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub enum ChoiceRefused {
    #[error("this Server has no peer {0}")]
    UnknownPeer(MachineId),
    #[error("WireGuard did not take the endpoint")]
    WireGuard,
    #[error("this Server could not save the endpoint")]
    NotSaved,
}

pub type EndpointChooser = mpsc::Sender<EndpointChoice>;

/// The peer named `peer`, now dialing `endpoint` until a handshake proves it.
fn choose_endpoint(
    peers: &mut [MeshPeer],
    peer: MachineId,
    endpoint: SelectedEndpoint,
    now: SystemTime,
) -> Result<&MeshPeer, ChoiceRefused> {
    let found = peers
        .iter_mut()
        .find(|candidate| candidate.machine_id == peer)
        .ok_or(ChoiceRefused::UnknownPeer(peer))?;
    found.selection.choose(endpoint, now);
    Ok(found)
}

#[must_use]
pub fn peers_for<'a>(
    observer_id: &MachineId,
    machines: impl IntoIterator<Item = &'a Machine>,
) -> Vec<MeshPeer> {
    machines
        .into_iter()
        .filter(|machine| machine.id != *observer_id)
        .map(|machine| MeshPeer {
            machine_id: machine.id,
            name: machine.name.clone(),
            public_key: machine.public_key,
            allowed_ips: [
                IpNet::new(IpAddr::V6(machine.management_address().0), 128)
                    .expect("IPv6 /128 is valid"),
                machine.subnet.into(),
            ],
            selection: EndpointSelection::from_advertised(machine.advertised_endpoints.clone()),
        })
        .collect()
}

fn attach_peer_selections(
    planned: Vec<MeshPeer>,
    previous: Vec<MeshPeer>,
    persisted: &BTreeMap<MachineId, SelectedEndpoint>,
    now: SystemTime,
) -> Vec<MeshPeer> {
    let mut previous = previous
        .into_iter()
        .map(|peer| (peer.machine_id, peer.selection))
        .collect::<BTreeMap<_, _>>();
    planned
        .into_iter()
        .map(|mut peer| {
            let persisted = persisted.get(&peer.machine_id).copied();
            if let Some(mut selection) = previous.remove(&peer.machine_id) {
                selection.replace_candidates(&peer.selection.candidates, persisted, now);
                peer.selection = selection;
            } else {
                peer.selection.bind(persisted, now);
            }
            peer
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeerStatus {
    Unknown,
    Up,
    Down,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndpointSelection {
    candidates: Vec<AdvertisedEndpoint>,
    state: EndpointState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EndpointState {
    Unselected,
    Testing {
        endpoint: SelectedEndpoint,
        since: SystemTime,
        /// Endpoints tried before this one since the peer last read up.
        tries: u32,
    },
    Established(SelectedEndpoint),
    /// An operator's endpoint, which may lie outside the peer's stale advertised set.
    /// Kept until a handshake after `since` establishes it or the device roams.
    Chosen {
        endpoint: SelectedEndpoint,
        since: SystemTime,
    },
}

impl EndpointSelection {
    fn from_advertised(candidates: Vec<AdvertisedEndpoint>) -> Self {
        Self {
            candidates,
            state: EndpointState::Unselected,
        }
    }

    fn bind(&mut self, selected: Option<SelectedEndpoint>, now: SystemTime) {
        self.state = initial_endpoint_state(&self.candidates, selected, now);
    }

    #[must_use]
    pub fn new(
        candidates: &[AdvertisedEndpoint],
        selected: Option<SelectedEndpoint>,
        now: SystemTime,
    ) -> Self {
        Self {
            candidates: candidates.to_vec(),
            state: initial_endpoint_state(candidates, selected, now),
        }
    }

    #[must_use]
    pub fn selected(&self) -> Option<SelectedEndpoint> {
        match self.state {
            EndpointState::Unselected => None,
            EndpointState::Testing { endpoint, .. }
            | EndpointState::Chosen { endpoint, .. }
            | EndpointState::Established(endpoint) => Some(endpoint),
        }
    }

    pub fn replace_candidates(
        &mut self,
        candidates: &[AdvertisedEndpoint],
        fallback: Option<SelectedEndpoint>,
        now: SystemTime,
    ) {
        self.candidates = candidates.to_vec();
        if self.state == EndpointState::Unselected {
            self.state = initial_endpoint_state(candidates, fallback, now);
        }
    }

    #[must_use]
    pub fn status(&self, now: SystemTime, last_handshake: Option<SystemTime>) -> PeerStatus {
        let since_handshake = elapsed(now, last_handshake);
        let since = match self.state {
            EndpointState::Unselected => return PeerStatus::Unknown,
            EndpointState::Established(_) => {
                return if since_handshake < PEER_DOWN_INTERVAL {
                    PeerStatus::Up
                } else {
                    PeerStatus::Down
                };
            }
            EndpointState::Testing { since, .. } | EndpointState::Chosen { since, .. } => since,
        };
        let since_change = now.duration_since(since).unwrap_or_default();
        let handshook_after_change = last_handshake.is_some_and(|time| time > since);
        if since_change > PEER_DOWN_INTERVAL {
            if since_handshake < PEER_DOWN_INTERVAL {
                PeerStatus::Up
            } else {
                PeerStatus::Down
            }
        } else if since_change < ENDPOINT_CONNECTION_TIMEOUT {
            if handshook_after_change {
                PeerStatus::Up
            } else {
                PeerStatus::Unknown
            }
        } else if handshook_after_change {
            PeerStatus::Up
        } else {
            PeerStatus::Down
        }
    }

    pub fn poll(
        &mut self,
        now: SystemTime,
        last_handshake: Option<SystemTime>,
        device_endpoint: Option<std::net::SocketAddr>,
    ) -> Option<SelectedEndpoint> {
        if let Some(endpoint) = device_endpoint
            && self.selected().map(|selected| selected.0) != Some(endpoint)
        {
            let endpoint = SelectedEndpoint(endpoint);
            self.state = EndpointState::Established(endpoint);
            return Some(endpoint);
        }

        if let EndpointState::Chosen { endpoint, since } = self.state {
            if last_handshake.is_some_and(|handshake| handshake > since) {
                self.state = EndpointState::Established(endpoint);
            }
            return None;
        }

        let status = self.status(now, last_handshake);
        if status == PeerStatus::Up
            && let EndpointState::Testing { tries, .. } = &mut self.state
        {
            *tries = 0;
        }
        if status != PeerStatus::Down {
            return None;
        }
        let tries = match self.state {
            EndpointState::Testing { since, tries, .. } => {
                let held = now.duration_since(since).unwrap_or_default();
                let hold = ENDPOINT_CONNECTION_TIMEOUT
                    .saturating_mul(1 << tries.min(16))
                    .min(ROTATION_CAP);
                if held < hold {
                    return None;
                }
                tries + 1
            }
            EndpointState::Unselected
            | EndpointState::Established(_)
            | EndpointState::Chosen { .. } => 0,
        };
        let endpoint = self.next_endpoint()?;
        self.state = EndpointState::Testing {
            endpoint,
            since: now,
            tries,
        };
        Some(endpoint)
    }

    fn choose(&mut self, endpoint: SelectedEndpoint, now: SystemTime) {
        self.state = EndpointState::Chosen {
            endpoint,
            since: now,
        };
    }

    fn next_endpoint(&self) -> Option<SelectedEndpoint> {
        let selected = self.selected()?;
        let next = self
            .candidates
            .iter()
            .position(|endpoint| endpoint.0 == selected.0)
            .and_then(|index| {
                (self.candidates.len() > 1).then_some((index + 1) % self.candidates.len())
            })
            .unwrap_or(0);
        self.candidates
            .get(next)
            .map(|endpoint| SelectedEndpoint(endpoint.0))
    }
}

fn initial_endpoint_state(
    candidates: &[AdvertisedEndpoint],
    selected: Option<SelectedEndpoint>,
    now: SystemTime,
) -> EndpointState {
    selected.map_or_else(
        || {
            candidates
                .first()
                .map_or(EndpointState::Unselected, |endpoint| {
                    EndpointState::Testing {
                        endpoint: SelectedEndpoint(endpoint.0),
                        since: now,
                        tries: 0,
                    }
                })
        },
        EndpointState::Established,
    )
}

fn elapsed(now: SystemTime, earlier: Option<SystemTime>) -> Duration {
    earlier
        .and_then(|earlier| now.duration_since(earlier).ok())
        .unwrap_or(Duration::MAX)
}

#[expect(
    clippy::disallowed_methods,
    reason = "ip and sysctl answer from the kernel at once, systemd-run --wait waits only on such a sysctl, and iptables waits at most LOCK_WAIT for its lock"
)]
fn checked_command(program: &str, args: &[&str]) -> Result<Output, NetworkError> {
    checked(Command::new(program).args(args))
}

fn checked(command: &mut Command) -> Result<Output, NetworkError> {
    let output = command.output()?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(NetworkError::failed(command.get_program(), &output))
    }
}

impl NetworkError {
    fn failed(program: &std::ffi::OsStr, output: &Output) -> Self {
        Self::Command {
            program: program.to_string_lossy().into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().into(),
        }
    }
}

/// The WireGuard `failure`, named [`NetworkError::WireGuardPortInUse`] when another program holds
/// UDP `port`. Netlink reports the clash only as text, so this binds the port itself to read the
/// errno, and keeps `failure` as the cause in case an earlier step is what failed.
fn port_held_elsewhere(
    port: u16,
    failure: defguard_wireguard_rs::error::WireguardInterfaceError,
) -> NetworkError {
    let taken = |ip: IpAddr| matches!(UdpSocket::bind((ip, port)), Err(error) if error.kind() == io::ErrorKind::AddrInUse);
    if !taken(Ipv4Addr::UNSPECIFIED.into()) && !taken(Ipv6Addr::UNSPECIFIED.into()) {
        return failure.into();
    }
    NetworkError::WireGuardPortInUse {
        port,
        holder: ployz_core::port_holder::udp_holder(Path::new("/proc"), port),
        source: failure,
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, net::SocketAddr};

    use ployz_core::{MachineName, MachineRuntime};

    use super::*;

    fn endpoint(seed: u8) -> AdvertisedEndpoint {
        AdvertisedEndpoint(SocketAddr::from(([192, 0, 2, seed], 51820)))
    }

    fn machine(seed: u8, advertised: Vec<AdvertisedEndpoint>) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse(format!("{seed:032x}")).unwrap(),
            name: MachineName::parse(format!("machine-{seed}")).unwrap(),
            subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
            public_key: WireGuardPublicKey([seed; 32]),
            public_ip: None,
            advertised_endpoints: advertised,
            runtime: MachineRuntime::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    fn netlink_failure() -> defguard_wireguard_rs::error::WireguardInterfaceError {
        defguard_wireguard_rs::error::WireguardInterfaceError::NetlinkError(
            "Address in use (os error 98)".to_owned(),
        )
    }

    #[test]
    fn a_port_another_program_holds_is_named_with_its_holder() {
        let held = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let port = held.local_addr().unwrap().port();

        let error = port_held_elsewhere(port, netlink_failure());

        let NetworkError::WireGuardPortInUse { holder, .. } = &error else {
            panic!("unexpected error: {error:?}");
        };
        let holder = holder.as_deref().expect("this test process is named");
        assert!(
            holder.contains(&format!("(pid {})", std::process::id())),
            "{holder}"
        );
        assert_eq!(
            ployz_core::error_chain::inline(&error),
            format!(
                "UDP port {port} is in use by {holder}, so WireGuard can't listen; find it with sudo ss -ulpn 'sport = :{port}' and free the port: Netlink error: Address in use (os error 98)"
            )
        );
    }

    #[test]
    fn a_free_port_is_no_clash() {
        let port = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();

        let error = port_held_elsewhere(port, netlink_failure());

        assert!(matches!(error, NetworkError::WireGuard(_)), "{error:?}");
    }

    #[test]
    fn a_clash_whose_holder_is_unknown_still_names_the_port() {
        let error = NetworkError::WireGuardPortInUse {
            port: WIREGUARD_PORT,
            holder: None,
            source: netlink_failure(),
        };

        assert_eq!(
            error.to_string(),
            "UDP port 51820 is in use by another program, so WireGuard can't listen; find it with sudo ss -ulpn 'sport = :51820' and free the port"
        );
    }

    #[test]
    fn start_and_rebuild_keep_unselected_peers() {
        let now = SystemTime::UNIX_EPOCH;
        let observer = machine(1, vec![endpoint(1)]);
        let silent = machine(2, vec![]);
        let machines = [observer.clone(), silent.clone()];
        let planned = peers_for(&observer.id, &machines);

        let started = attach_peer_selections(planned, Vec::new(), &BTreeMap::new(), now);
        let started_peer = started.first().expect("start keeps the Unselected peer");
        assert_eq!(started_peer.machine_id, silent.id);
        assert_eq!(started_peer.selected(), None);

        let planned = peers_for(&observer.id, &machines);
        let rebuilt = attach_peer_selections(planned, started, &BTreeMap::new(), now);
        let rebuilt_peer = rebuilt.first().expect("rebuild keeps the Unselected peer");
        assert_eq!(rebuilt_peer.machine_id, silent.id);
        assert_eq!(rebuilt_peer.selected(), None);
    }

    #[test]
    fn an_operator_endpoint_outside_the_candidates_holds_until_a_proven_one_replaces_it() {
        let start = SystemTime::UNIX_EPOCH;
        let observer = machine(1, vec![endpoint(1)]);
        let stale = machine(2, vec![endpoint(2), endpoint(3)]);
        let mut peers = attach_peer_selections(
            peers_for(&observer.id, &[observer.clone(), stale.clone()]),
            Vec::new(),
            &BTreeMap::new(),
            start,
        );
        let seed = SelectedEndpoint(SocketAddr::from(([198, 51, 100, 7], 51820)));
        let chosen = choose_endpoint(&mut peers, stale.id, seed, start).unwrap();
        assert_eq!(chosen.selected(), Some(seed));

        let refreshed = start + PEER_DOWN_INTERVAL * 2;
        let mut peers = attach_peer_selections(
            peers_for(&observer.id, &[observer.clone(), stale]),
            peers,
            &BTreeMap::new(),
            refreshed,
        );
        let peer = peers.first_mut().unwrap();
        assert_eq!(
            peer.selected(),
            Some(seed),
            "a candidates refresh keeps the seed"
        );
        assert_eq!(
            peer.poll(&PathBook::default(), refreshed, None, Some(seed.0)),
            None,
            "no handshake yet does not rotate back to the stale candidates"
        );
        assert_eq!(
            peer.selection.state,
            EndpointState::Chosen {
                endpoint: seed,
                since: start
            }
        );
        assert_eq!(
            peer.poll(&PathBook::default(), refreshed, Some(start), Some(seed.0)),
            None,
            "a handshake from before the seed proves nothing"
        );
        assert!(matches!(peer.selection.state, EndpointState::Chosen { .. }));

        let handshake = refreshed + Duration::from_secs(1);
        assert_eq!(
            peer.poll(
                &PathBook::default(),
                handshake,
                Some(handshake),
                Some(seed.0)
            ),
            None
        );
        assert_eq!(
            peer.selection.state,
            EndpointState::Established(seed),
            "a handshake after the seed establishes it without a roam"
        );
        let quiet = handshake + PEER_DOWN_INTERVAL / 2;
        assert_eq!(
            peer.poll(&PathBook::default(), quiet, Some(handshake), Some(seed.0)),
            None
        );
        assert_eq!(peer.selected(), Some(seed), "a handshaking seed stays");

        let fresh = SocketAddr::from(([198, 51, 100, 8], 51820));
        assert_eq!(
            peer.poll(&PathBook::default(), quiet, Some(quiet), Some(fresh)),
            Some(SelectedEndpoint(fresh)),
            "a proven roam replaces the seed"
        );
    }

    /// The Machine API reports a peer down once its handshakes read down, and keeps saying
    /// so while each next endpoint is tried, until a handshake arrives.
    #[test]
    fn a_peer_whose_handshakes_stop_reads_down_until_one_arrives() {
        use ployz_core::WireGuardObservation;

        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let observer = machine(1, vec![endpoint(1)]);
        let joiner = machine(2, vec![endpoint(2), endpoint(3)]);
        let mut peers = attach_peer_selections(
            peers_for(&observer.id, &[observer.clone(), joiner.clone()]),
            Vec::new(),
            &BTreeMap::new(),
            start,
        );
        let peer = peers.first_mut().unwrap();
        let paths = PathBook::default();
        let mut poll = |now: SystemTime, handshake: Option<SystemTime>| {
            peer.poll(&paths, now, handshake, None);
            paths.wireguard_at(&joiner.id, now)
        };

        assert_eq!(poll(start, None), None, "a new peer can't tell yet");
        let timed_out = start + ENDPOINT_CONNECTION_TIMEOUT + Duration::from_secs(1);
        let never = Some(WireGuardObservation::Down {
            since_handshake_secs: None,
        });
        assert_eq!(
            poll(timed_out, Some(SystemTime::UNIX_EPOCH)),
            never,
            "the kernel's never-handshook time reads as never, not as decades ago"
        );
        for later in 1..=3 {
            assert_eq!(
                poll(timed_out + Duration::from_secs(later), None),
                never,
                "trying the next endpoint keeps it down"
            );
        }

        let handshake = timed_out + Duration::from_secs(5);
        assert_eq!(
            poll(handshake, Some(handshake)),
            Some(WireGuardObservation::Up)
        );
        let quiet = handshake + PEER_DOWN_INTERVAL + Duration::from_secs(10);
        assert_eq!(
            poll(quiet, Some(handshake)),
            Some(WireGuardObservation::Down {
                since_handshake_secs: Some(
                    (PEER_DOWN_INTERVAL + Duration::from_secs(10)).as_secs()
                ),
            })
        );
    }

    /// Choosing an endpoint again doesn't make a working link read down, and a view the
    /// network plane stopped confirming, as when the device can't be read, says nothing.
    #[test]
    fn a_live_session_reads_up_while_an_endpoint_is_rechosen_and_an_unconfirmed_view_lapses() {
        use ployz_core::WireGuardObservation;

        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let observer = machine(1, vec![endpoint(1)]);
        let peer_machine = machine(2, vec![endpoint(2)]);
        let mut peers = attach_peer_selections(
            peers_for(&observer.id, &[observer.clone(), peer_machine.clone()]),
            Vec::new(),
            &BTreeMap::new(),
            start,
        );
        let paths = PathBook::default();
        let handshake = start + Duration::from_secs(1);
        peers
            .first_mut()
            .unwrap()
            .poll(&paths, handshake, Some(handshake), None);
        assert_eq!(
            paths.wireguard_at(&peer_machine.id, handshake),
            Some(WireGuardObservation::Up)
        );

        let rechosen = handshake + Duration::from_secs(30);
        choose_endpoint(
            &mut peers,
            peer_machine.id,
            SelectedEndpoint(endpoint(2).0),
            rechosen,
        )
        .unwrap();
        let unproven = rechosen + ENDPOINT_CONNECTION_TIMEOUT + Duration::from_secs(1);
        peers
            .first_mut()
            .unwrap()
            .poll(&paths, unproven, Some(handshake), None);
        assert_eq!(
            paths.wireguard_at(&peer_machine.id, unproven),
            Some(WireGuardObservation::Up),
            "a session from a recent handshake still carries traffic"
        );

        assert_eq!(
            paths.wireguard_at(&peer_machine.id, unproven + Duration::from_secs(16)),
            None,
            "no poll has confirmed it since"
        );
    }

    /// A peer that stays down is dialed again less and less often, so a lone endpoint
    /// isn't written to WireGuard every few seconds forever.
    #[test]
    fn a_peer_that_stays_down_is_redialed_less_and_less_often() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let observer = machine(1, vec![endpoint(1)]);
        let lone = machine(2, vec![endpoint(2)]);
        let mut peers = attach_peer_selections(
            peers_for(&observer.id, &[observer.clone(), lone]),
            Vec::new(),
            &BTreeMap::new(),
            start,
        );
        let peer = peers.first_mut().unwrap();
        let paths = PathBook::default();
        let redials: Vec<u64> = (0..=1800)
            .step_by(5)
            .filter(|secs| {
                peer.poll(&paths, start + Duration::from_secs(*secs), None, None)
                    .is_some()
            })
            .collect();
        assert_eq!(redials, [15, 45, 105, 225, 465, 765, 1065, 1365, 1665]);

        let handshake = start + Duration::from_secs(1700);
        assert_eq!(peer.poll(&paths, handshake, Some(handshake), None), None);
        let down = handshake + PEER_DOWN_INTERVAL;
        assert!(
            peer.poll(&paths, down, Some(handshake), None).is_some(),
            "a peer that came back and went down again is dialed at once"
        );
    }

    #[test]
    fn an_operator_endpoint_for_an_unknown_peer_is_refused() {
        let now = SystemTime::UNIX_EPOCH;
        let observer = machine(1, vec![endpoint(1)]);
        let mut peers = attach_peer_selections(
            peers_for(&observer.id, std::slice::from_ref(&observer)),
            Vec::new(),
            &BTreeMap::new(),
            now,
        );
        let stranger = machine(9, Vec::new()).id;
        assert_eq!(
            choose_endpoint(&mut peers, stranger, SelectedEndpoint(endpoint(9).0), now).err(),
            Some(ChoiceRefused::UnknownPeer(stranger))
        );
    }

    #[test]
    fn rebuild_selects_when_an_unselected_peer_gains_advertised_endpoints() {
        let now = SystemTime::UNIX_EPOCH;
        let observer = machine(1, vec![endpoint(1)]);
        let silent = machine(2, vec![]);
        let planned = peers_for(&observer.id, &[observer.clone(), silent]);
        let started = attach_peer_selections(planned, Vec::new(), &BTreeMap::new(), now);
        let speaking = machine(2, vec![endpoint(2)]);
        let speaking_id = speaking.id;
        let planned = peers_for(&observer.id, &[observer.clone(), speaking]);
        let rebuilt = attach_peer_selections(planned, started, &BTreeMap::new(), now);
        assert_eq!(
            rebuilt
                .first()
                .expect("peer remains after advertised endpoints appear")
                .selected(),
            Some(SelectedEndpoint(endpoint(2).0))
        );
        assert_eq!(rebuilt.first().unwrap().machine_id, speaking_id);
    }
}
