//! ployzd hands out every address on the ployz bridge itself, as a static one. Docker
//! gives dynamic addresses out anew each time it starts Containers, so after a restart
//! a route to one Container would reach whichever came back at its address. With every
//! address static, no Container takes another's at boot.

use std::{collections::BTreeSet, net::Ipv4Addr};

use bollard::models::{ContainerSummary, EndpointIpamConfig, EndpointSettings};
use ployz_core::MachineSubnet;

use super::{DOCKER_NETWORK_NAME, retired::HandedOut};

/// Why a Container got no new address on the bridge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NoAddress {
    #[error("every address on this Server's {DOCKER_NETWORK_NAME} network is taken")]
    Full,
    #[error("this Server's {DOCKER_NETWORK_NAME} network has no Machine Subnet Ployz can read")]
    UnknownSubnet,
}

/// The ployz endpoint of a Container, pinned at `ipv4`. Only a Container that
/// [`super::takes_ipv6`] takes IPv6.
pub(crate) fn endpoint(ipv6: bool, ipv4: HandedOut) -> EndpointSettings {
    pin(super::base_endpoint(ipv6).unwrap_or_default(), ipv4)
}

/// `endpoint` pinned at `ipv4`, keeping any other address it asks for.
pub(crate) fn pin(mut endpoint: EndpointSettings, ipv4: HandedOut) -> EndpointSettings {
    endpoint
        .ipam_config
        .get_or_insert_with(EndpointIpamConfig::default)
        .ipv4_address = Some(ipv4.address().to_string());
    endpoint
}

/// What a Container's current endpoint asks Docker for, so it rejoins with the same
/// aliases, links, options and MAC address. The addresses Docker assigned are
/// dropped.
pub(crate) fn reconnect(current: EndpointSettings) -> EndpointSettings {
    EndpointSettings {
        ipam_config: current.ipam_config,
        links: current.links,
        aliases: current.aliases,
        driver_opts: current.driver_opts,
        gw_priority: current.gw_priority,
        mac_address: current.mac_address.filter(|mac| !mac.is_empty()),
        ..Default::default()
    }
}

/// The address pinned on a ployz endpoint.
pub(crate) fn pinned(endpoint: &EndpointSettings) -> Option<Ipv4Addr> {
    endpoint
        .ipam_config
        .as_ref()?
        .ipv4_address
        .as_deref()?
        .parse()
        .ok()
}

/// Addresses on the bridge that a Container holds or will take when it starts.
pub(crate) fn taken(containers: &[ContainerSummary]) -> BTreeSet<Ipv4Addr> {
    containers
        .iter()
        .filter_map(|container| {
            container
                .network_settings
                .as_ref()?
                .networks
                .as_ref()?
                .get(DOCKER_NETWORK_NAME)
        })
        .flat_map(|endpoint| {
            let current = endpoint
                .ip_address
                .as_deref()
                .and_then(|address| address.parse().ok());
            [pinned(endpoint), current]
        })
        .flatten()
        .collect()
}

#[derive(Debug, Default)]
pub(crate) struct Handed {
    last: Option<Ipv4Addr>,
    unanswered: BTreeSet<Ipv4Addr>,
}

impl Handed {
    pub(crate) fn unlisted(&self, taken: &BTreeSet<Ipv4Addr>) -> u64 {
        self.unanswered.difference(taken).count() as u64
    }

    pub(crate) fn choose(
        &mut self,
        subnet: MachineSubnet,
        taken: &BTreeSet<Ipv4Addr>,
    ) -> Result<Ipv4Addr, NoAddress> {
        let taken = taken.union(&self.unanswered).copied().collect();
        let address = next(subnet, &taken, self.last).ok_or(NoAddress::Full)?;
        self.last = Some(address);
        Ok(address)
    }

    pub(crate) fn reserve(&mut self, cleared: HandedOut) {
        self.unanswered.insert(cleared.address());
    }

    /// `address`'s create has been answered, so a listing shows it taken if Docker made
    /// the Container.
    pub(crate) fn settle(&mut self, address: Ipv4Addr) {
        self.unanswered.remove(&address);
    }
}

fn next(
    subnet: MachineSubnet,
    taken: &BTreeSet<Ipv4Addr>,
    after: Option<Ipv4Addr>,
) -> Option<Ipv4Addr> {
    let hosts = subnet.container_hosts().collect::<Vec<_>>();
    let after = after.or_else(|| {
        taken
            .iter()
            .rev()
            .find(|address| hosts.binary_search(address).is_ok())
            .copied()
    });
    let start = after.map_or(0, |after| hosts.partition_point(|host| *host <= after));
    hosts
        .iter()
        .cycle()
        .skip(start)
        .take(hosts.len())
        .find(|address| !taken.contains(address))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subnet() -> MachineSubnet {
        MachineSubnet::parse("10.210.3.0/24").unwrap()
    }

    fn address(last: u8) -> Ipv4Addr {
        Ipv4Addr::new(10, 210, 3, last)
    }

    fn summary(networks: serde_json::Value) -> ContainerSummary {
        serde_json::from_value(serde_json::json!({
            "NetworkSettings": { "Networks": networks },
        }))
        .unwrap()
    }

    #[test]
    fn a_new_container_takes_the_address_after_the_last_one_handed_out() {
        let taken = BTreeSet::from([address(2), address(3), address(5)]);
        assert_eq!(next(subnet(), &taken, Some(address(3))), Some(address(4)));
        assert_eq!(next(subnet(), &taken, Some(address(5))), Some(address(6)));
    }

    #[test]
    fn a_freed_address_is_reused_only_after_the_rest_of_the_subnet() {
        // .2 was just freed; the next Container takes .6, not .2.
        let taken = BTreeSet::from([address(3), address(4), address(5)]);
        assert_eq!(next(subnet(), &taken, None), Some(address(6)));
        assert_eq!(next(subnet(), &taken, Some(address(254))), Some(address(2)));
    }

    #[test]
    fn every_host_but_the_gateway_is_handed_out_and_a_full_subnet_is_refused() {
        let mut handed = Handed::default();
        let mut taken = BTreeSet::from([address(1)]);
        for last in 2..=254 {
            let ipv4 = handed.choose(subnet(), &taken).unwrap();
            assert_eq!(ipv4, address(last));
            handed.reserve(HandedOut::unfenced(ipv4));
            assert_eq!(handed.unlisted(&taken), 1);
            taken.insert(ipv4);
            assert_eq!(handed.unlisted(&taken), 0);
        }
        assert_eq!(handed.choose(subnet(), &taken), Err(NoAddress::Full));
    }

    #[test]
    fn a_container_rejoins_with_its_own_aliases_and_options_at_its_pin() {
        let current: EndpointSettings = serde_json::from_value(serde_json::json!({
            "Aliases": ["db"],
            "MacAddress": "02:42:ac:11:00:09",
            "DriverOpts": { "com.docker.network.endpoint.sysctls": "x" },
            "IPAMConfig": { "IPv6Address": "fdcd::9" },
            "IPAddress": "10.210.3.9",
            "EndpointID": "e",
            "NetworkID": "n",
        }))
        .unwrap();
        let rejoined =
            serde_json::to_value(pin(reconnect(current), HandedOut::unfenced(address(9)))).unwrap();
        let at = |pointer: &str| rejoined.pointer(pointer).cloned();
        assert_eq!(at("/Aliases"), Some(serde_json::json!(["db"])));
        assert_eq!(
            at("/MacAddress"),
            Some(serde_json::json!("02:42:ac:11:00:09"))
        );
        assert_eq!(
            at("/DriverOpts/com.docker.network.endpoint.sysctls"),
            Some(serde_json::json!("x"))
        );
        assert_eq!(
            at("/IPAMConfig/IPv4Address"),
            Some(serde_json::json!("10.210.3.9"))
        );
        assert_eq!(
            at("/IPAMConfig/IPv6Address"),
            Some(serde_json::json!("fdcd::9"))
        );
        assert!(at("/EndpointID").is_none_or(|id| id.is_null()));
    }

    #[test]
    fn only_pin_writes_a_bridge_endpoints_address() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("ployzd-core lives under crates/");
        let here = crates.join("ployzd-core/src/network/linux/bridge/address.rs");
        let mut writers = Vec::new();
        let mut directories: Vec<_> = ["ployzd-core", "ployzd-api", "ployzd-volplugin", "ployzd"]
            .into_iter()
            .map(|name| crates.join(name).join("src"))
            .collect();
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(&directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    directories.push(path);
                } else if path.extension().is_some_and(|extension| extension == "rs")
                    && path != here
                {
                    let source = std::fs::read_to_string(&path).unwrap();
                    if source.contains("ipam_config") || source.contains("ipv4_address") {
                        writers.push(path);
                    }
                }
            }
        }
        assert!(
            writers.is_empty(),
            "an endpoint's IPAM config is written outside address::pin: {writers:?}"
        );
    }

    #[test]
    fn a_stopped_containers_pinned_address_stays_taken() {
        let containers = [
            summary(serde_json::json!({ "ployz": {
                "IPAMConfig": { "IPv4Address": "10.210.3.7" },
                "IPAddress": "",
            } })),
            summary(serde_json::json!({ "ployz": { "IPAddress": "10.210.3.9" } })),
            summary(serde_json::json!({ "bridge": { "IPAddress": "10.210.3.11" } })),
        ];
        assert_eq!(taken(&containers), BTreeSet::from([address(7), address(9)]));
    }
}
