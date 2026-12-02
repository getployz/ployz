//! The routes `ployz-wg` carries to its peers, and the one writer that changes them.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::{IpAddr, Ipv4Addr},
};

use ipnet::IpNet;
use ployz_core::WireGuardPublicKey;
use serde::Deserialize;

use crate::network::{NetworkError, WIREGUARD_INTERFACE_NAME, checked_command};

/// A route on `ployz-wg` as Ployz writes it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RouteSpec {
    /// The WireGuard peer whose allowed IPs hold the route's prefix.
    pub(super) owner: WireGuardPublicKey,
    /// Preferred source, set on IPv4 routes only.
    pub(super) source: Option<Ipv4Addr>,
    /// Caps the packets sent on the route below the device MTU; the kernel also derives
    /// the TCP MSS it advertises to that peer from it.
    pub(super) mtu: Option<u32>,
}

pub(super) trait RouteWriter {
    fn replace(&mut self, prefix: IpNet, route: &RouteSpec) -> Result<(), NetworkError>;
    fn delete(&mut self, prefix: IpNet) -> Result<(), NetworkError>;
}

/// Writes routes with `ip`.
pub(super) struct IpRoute;

impl RouteWriter for IpRoute {
    fn replace(&mut self, prefix: IpNet, route: &RouteSpec) -> Result<(), NetworkError> {
        let family = Family::of(&prefix);
        let prefix = prefix.to_string();
        let mut args = vec![
            family.flag(),
            "route",
            "replace",
            prefix.as_str(),
            "dev",
            WIREGUARD_INTERFACE_NAME,
        ];
        let source = route.source.map(|source| source.to_string());
        if let Some(source) = &source {
            args.extend(["src", source.as_str()]);
        }
        let mtu = route.mtu.map(|mtu| mtu.to_string());
        if let Some(mtu) = &mtu {
            args.extend(["mtu", mtu.as_str()]);
        }
        checked_command("ip", &args).map(|_| ())
    }

    /// A route already gone counts as deleted.
    fn delete(&mut self, prefix: IpNet) -> Result<(), NetworkError> {
        let family = Family::of(&prefix);
        let prefix = prefix.to_string();
        match checked_command(
            "ip",
            &[
                family.flag(),
                "route",
                "del",
                prefix.as_str(),
                "dev",
                WIREGUARD_INTERFACE_NAME,
            ],
        ) {
            Err(NetworkError::Command { stderr, .. }) if stderr.ends_with("No such process") => {
                Ok(())
            }
            deleted => deleted.map(|_| ()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Family {
    V4,
    V6,
}

impl Family {
    fn of(prefix: &IpNet) -> Self {
        match prefix {
            IpNet::V4(_) => Self::V4,
            IpNet::V6(_) => Self::V6,
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Self::V4 => "-4",
            Self::V6 => "-6",
        }
    }
}

impl fmt::Display for Family {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::V4 => "IPv4",
            Self::V6 => "IPv6",
        })
    }
}

/// A route the kernel holds on `ployz-wg`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct KernelRoute {
    pub(super) source: Option<IpAddr>,
    pub(super) mtu: Option<u32>,
}

impl KernelRoute {
    fn carries(self, route: &RouteSpec) -> bool {
        self.source == route.source.map(IpAddr::V4) && self.mtu == route.mtu
    }
}

/// The main table's routes on `ployz-wg` for `family`, by prefix.
pub(super) fn kernel_routes(family: Family) -> Result<BTreeMap<IpNet, KernelRoute>, NetworkError> {
    let output = checked_command(
        "ip",
        &[
            "-json",
            family.flag(),
            "route",
            "show",
            "dev",
            WIREGUARD_INTERFACE_NAME,
        ],
    )?;
    parse_routes(&output.stdout).map_err(NetworkError::from)
}

/// Routes as `ip -json route show` lists them. A host route's prefix length is implied, and
/// an entry that doesn't read as a route to a prefix, such as `default`, is skipped.
pub(super) fn parse_routes(json: &[u8]) -> Result<BTreeMap<IpNet, KernelRoute>, serde_json::Error> {
    #[derive(Deserialize)]
    struct Listed {
        dst: String,
        prefsrc: Option<IpAddr>,
        #[serde(default)]
        metrics: Vec<Metrics>,
    }
    #[derive(Deserialize)]
    struct Metrics {
        mtu: Option<u32>,
    }
    let listed: Vec<serde_json::Value> = serde_json::from_slice(json)?;
    Ok(listed
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<Listed>(entry).ok())
        .filter_map(|listed| {
            let prefix = listed
                .dst
                .parse::<IpNet>()
                .or_else(|_| listed.dst.parse::<IpAddr>().map(IpNet::from))
                .ok()?;
            let route = KernelRoute {
                source: listed.prefsrc,
                mtu: listed.metrics.iter().find_map(|metrics| metrics.mtu),
            };
            Some((prefix, route))
        })
        .collect())
}

/// The prefixes Ployz manages on `ployz-wg`, each with the route last confirmed there, or
/// `None` while what the kernel holds for it is unknown. A prefix stays managed until its
/// route is confirmed deleted or absent.
#[derive(Debug, Default)]
pub(super) struct ManagedRoutes(BTreeMap<IpNet, Option<RouteSpec>>);

impl ManagedRoutes {
    /// Prefixes whose routes may or may not be installed, such as a retained device's.
    pub(super) fn unconfirmed(prefixes: impl IntoIterator<Item = IpNet>) -> Self {
        Self(prefixes.into_iter().map(|prefix| (prefix, None)).collect())
    }

    /// Write each route of `desired` that isn't confirmed as it is. Every write is tried;
    /// the first failure is returned.
    pub(super) fn install(
        &mut self,
        desired: &BTreeMap<IpNet, RouteSpec>,
        writer: &mut impl RouteWriter,
    ) -> Result<(), NetworkError> {
        let mut failure = None;
        for (prefix, route) in desired {
            if self.0.get(prefix) == Some(&Some(*route)) {
                continue;
            }
            if let Err(error) = self.write(*prefix, *route, writer) {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Delete each managed prefix `desired` lacks. One whose delete fails stays managed, so
    /// a later prune or audit deletes it, or finds it gone.
    pub(super) fn prune(
        &mut self,
        desired: &BTreeMap<IpNet, RouteSpec>,
        writer: &mut impl RouteWriter,
    ) {
        self.0
            .retain(|prefix, _| desired.contains_key(prefix) || writer.delete(*prefix).is_err());
    }

    /// Repair `family`'s managed and desired routes against `table`, what the kernel holds for that
    /// family on `ployz-wg`. With no `table`, as when it couldn't be read, each desired route
    /// is written again and no prefix is dropped unless its delete succeeds. Every write is
    /// tried; the first failure is returned.
    pub(super) fn audit(
        &mut self,
        family: Family,
        table: Option<&BTreeMap<IpNet, KernelRoute>>,
        desired: &BTreeMap<IpNet, RouteSpec>,
        writer: &mut impl RouteWriter,
    ) -> Result<(), NetworkError> {
        let prefixes = self
            .0
            .keys()
            .chain(desired.keys())
            .filter(|prefix| Family::of(prefix) == family)
            .copied()
            .collect::<BTreeSet<_>>();
        let mut failure = None;
        for prefix in prefixes {
            let held = table.map(|table| table.get(&prefix));
            match desired.get(&prefix) {
                Some(route) if held.flatten().is_some_and(|held| held.carries(route)) => {
                    self.0.insert(prefix, Some(*route));
                }
                Some(route) => {
                    if let Err(error) = self.write(prefix, *route, writer) {
                        failure.get_or_insert(error);
                    }
                }
                None if held == Some(None) => {
                    self.0.remove(&prefix);
                }
                None => {
                    if writer.delete(prefix).is_ok() {
                        self.0.remove(&prefix);
                    }
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn write(
        &mut self,
        prefix: IpNet,
        route: RouteSpec,
        writer: &mut impl RouteWriter,
    ) -> Result<(), NetworkError> {
        let written = writer.replace(prefix, &route);
        self.0.insert(prefix, written.is_ok().then_some(route));
        written
    }
}
