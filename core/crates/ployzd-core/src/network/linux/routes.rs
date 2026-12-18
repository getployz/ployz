use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::{IpAddr, Ipv4Addr},
};

use ipnet::IpNet;
use ployz_core::WireGuardPublicKey;
use serde::Deserialize;

use crate::network::{NetworkError, WIREGUARD_INTERFACE_NAME, checked_command};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RouteSpec {
    pub(super) owner: WireGuardPublicKey,
    pub(super) source: Option<Ipv4Addr>,
    /// Caps the packets sent on the route below the device MTU; the kernel also derives
    /// the TCP MSS it advertises to that peer from it.
    pub(super) mtu: Option<u32>,
}

pub(super) trait RouteWriter {
    fn replace(&mut self, prefix: IpNet, route: &RouteSpec) -> Result<(), NetworkError>;
    fn delete(&mut self, prefix: IpNet) -> Result<(), NetworkError>;
}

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
            Err(NetworkError::Command { stderr, .. }) if stderr.ends_with(ROUTE_ABSENT) => Ok(()),
            deleted => deleted.map(|_| ()),
        }
    }
}

const ROUTE_ABSENT: &str = "No such process";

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
/// the `default` route is skipped. Any other entry that doesn't read fails the whole list.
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
    let listed: Vec<Listed> = serde_json::from_slice(json)?;
    listed
        .into_iter()
        .filter(|listed| listed.dst != "default")
        .map(|listed| {
            let prefix = listed
                .dst
                .parse::<IpNet>()
                .or_else(|_| listed.dst.parse::<IpAddr>().map(IpNet::from))
                .map_err(|_| {
                    serde::de::Error::custom(format!("unreadable route to {}", listed.dst))
                })?;
            let route = KernelRoute {
                source: listed.prefsrc,
                mtu: listed.metrics.iter().find_map(|metrics| metrics.mtu),
            };
            Ok((prefix, route))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Managed {
    Unconfirmed,
    Confirmed(RouteSpec),
}

enum Held<'table> {
    Unknown,
    Absent,
    Route(&'table KernelRoute),
}

#[derive(Debug, Default)]
pub(super) struct ManagedRoutes(BTreeMap<IpNet, Managed>);

impl ManagedRoutes {
    pub(super) fn unconfirmed(prefixes: impl IntoIterator<Item = IpNet>) -> Self {
        Self(
            prefixes
                .into_iter()
                .map(|prefix| (prefix, Managed::Unconfirmed))
                .collect(),
        )
    }

    pub(super) fn install(
        &mut self,
        desired: &BTreeMap<IpNet, RouteSpec>,
        writer: &mut impl RouteWriter,
    ) -> Result<(), NetworkError> {
        let mut failure = None;
        for (prefix, route) in desired {
            if self.0.get(prefix) == Some(&Managed::Confirmed(*route)) {
                continue;
            }
            if let Err(error) = self.write(*prefix, *route, writer) {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub(super) fn prune(
        &mut self,
        desired: &BTreeMap<IpNet, RouteSpec>,
        writer: &mut impl RouteWriter,
    ) {
        let gone = self
            .0
            .keys()
            .filter(|prefix| !desired.contains_key(prefix))
            .copied()
            .collect::<Vec<_>>();
        for prefix in gone {
            if writer.delete(prefix).is_ok() {
                self.0.remove(&prefix);
            }
        }
    }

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
            let held = match table {
                None => Held::Unknown,
                Some(table) => table.get(&prefix).map_or(Held::Absent, Held::Route),
            };
            match (desired.get(&prefix), held) {
                (Some(route), Held::Route(held)) if held.carries(route) => {
                    self.0.insert(prefix, Managed::Confirmed(*route));
                }
                (Some(route), _) => {
                    if let Err(error) = self.write(prefix, *route, writer) {
                        failure.get_or_insert(error);
                    }
                }
                (None, Held::Absent) => {
                    self.0.remove(&prefix);
                }
                (None, Held::Unknown | Held::Route(_)) => {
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
        let managed = match written {
            Ok(()) => Managed::Confirmed(route),
            Err(_) => Managed::Unconfirmed,
        };
        self.0.insert(prefix, managed);
        written
    }
}
