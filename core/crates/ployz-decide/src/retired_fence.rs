//! Which ployz bridge addresses answer a new TCP connection with a reset. A Container's
//! address is fenced from before Docker removes it until the allocator hands it out again,
//! so a proxy still dialing a removed copy fails at once and retries another. The fence only
//! speeds that failure up: it never holds an address back from reuse.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
};

use ployz_core::{ContainerId, QualifiedService};

/// What the fence holds after a Container holding `addresses` is armed, ahead of Docker's
/// remove, or `None` when it already fences all of them and nothing needs writing.
#[must_use]
pub fn arm(
    fenced: &BTreeSet<Ipv4Addr>,
    addresses: &BTreeSet<Ipv4Addr>,
) -> Option<BTreeSet<Ipv4Addr>> {
    (!addresses.is_subset(fenced)).then(|| fenced.union(addresses).copied().collect())
}

/// What the fence holds once `addresses` belong to a Container again, or `None` when it
/// fences none of them and nothing needs writing.
#[must_use]
pub fn clear(
    fenced: &BTreeSet<Ipv4Addr>,
    addresses: &BTreeSet<Ipv4Addr>,
) -> Option<BTreeSet<Ipv4Addr>> {
    (!fenced.is_disjoint(addresses)).then(|| fenced.difference(addresses).copied().collect())
}

/// How Docker's remove of an armed Container ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Remove {
    Removed,
    /// Docker had no such Container.
    Gone,
    /// The Container may still exist.
    Failed,
}

/// Whether the armed addresses are cleared after the remove: a Container that may still
/// exist is never left fenced.
#[must_use]
pub const fn disarms(remove: Remove) -> bool {
    matches!(remove, Remove::Failed)
}

/// What this daemon process's own Ingress Proxy has published since it started.
#[derive(Clone, Copy, Debug)]
pub struct OwnRoutes<'a> {
    /// How many publishes this process made; 0 until its first after a start.
    pub count: u64,
    /// The copies its last publish routed, by Service.
    pub routes: &'a BTreeMap<QualifiedService, BTreeSet<ContainerId>>,
    /// Whether this process has confirmed what Caddy serves.
    pub confirmed: bool,
}

/// Whether this Machine's own Ingress Proxy has published a config without `copy`, so a
/// Gone's drain may fence it: always when the Machine runs no Ingress Proxy (`None`). A
/// proxy with nothing published since this process started, or whose Caddy is
/// unconfirmed, may still route it.
#[must_use]
pub fn own_proxy_dropped(
    own: Option<&OwnRoutes<'_>>,
    service: &QualifiedService,
    copy: &ContainerId,
) -> bool {
    let Some(own) = own else {
        return true;
    };
    own.count > 0
        && own.confirmed
        && own
            .routes
            .get(service)
            .is_none_or(|routed| !routed.contains(copy))
}

/// The fence at daemon start: what the kernel's chain still names, less every address a
/// Container holds or is pinned to.
#[must_use]
pub fn rebuild(in_kernel: &BTreeSet<Ipv4Addr>, held: &BTreeSet<Ipv4Addr>) -> BTreeSet<Ipv4Addr> {
    in_kernel.difference(held).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(lasts: &[u8]) -> BTreeSet<Ipv4Addr> {
        lasts
            .iter()
            .map(|last| Ipv4Addr::new(10, 210, 3, *last))
            .collect()
    }

    #[test]
    fn an_address_is_fenced_from_its_removal_until_it_is_handed_out_again() {
        let fenced = arm(&addresses(&[4]), &addresses(&[9])).unwrap();
        assert_eq!(fenced, addresses(&[4, 9]));
        assert_eq!(arm(&fenced, &addresses(&[9])), None);
        assert_eq!(clear(&fenced, &addresses(&[7])), None);
        assert_eq!(clear(&fenced, &addresses(&[9])), Some(addresses(&[4])));
    }

    #[test]
    fn a_container_that_may_still_exist_is_never_left_fenced() {
        assert!(disarms(Remove::Failed));
        assert!(!disarms(Remove::Removed));
        assert!(!disarms(Remove::Gone));
        assert_eq!(
            rebuild(&addresses(&[4, 9, 12]), &addresses(&[9, 30])),
            addresses(&[4, 12])
        );
    }
}

#[cfg(test)]
mod own_proxy_tests {
    use super::*;

    fn api() -> QualifiedService {
        QualifiedService::new(
            ployz_core::Namespace::parse("app").unwrap(),
            ployz_core::ServiceName::parse("api").unwrap(),
        )
    }

    fn copy(hex: char) -> ContainerId {
        ContainerId::parse(hex.to_string().repeat(64)).unwrap()
    }

    #[test]
    fn a_drain_fences_a_copy_only_once_its_own_proxy_surely_dropped_it() {
        let (old, new) = (copy('a'), copy('b'));
        let listing = BTreeMap::from([(api(), BTreeSet::from([old, new]))]);
        let dropped = BTreeMap::from([(api(), BTreeSet::from([new]))]);
        let disabled = BTreeMap::new();
        let routes = |count, routes, confirmed| OwnRoutes {
            count,
            routes,
            confirmed,
        };
        let cases = [
            ("no proxy", None, true),
            (
                "nothing published since start",
                Some(routes(0, &dropped, true)),
                false,
            ),
            ("Caddy unconfirmed", Some(routes(3, &dropped, false)), false),
            ("still listed", Some(routes(3, &listing, true)), false),
            ("unlisted", Some(routes(3, &dropped, true)), true),
            (
                "disabled, acks dropped",
                Some(routes(3, &disabled, true)),
                true,
            ),
        ];
        for (case, own, expected) in cases {
            assert_eq!(
                own_proxy_dropped(own.as_ref(), &api(), &old),
                expected,
                "{case}"
            );
        }
    }
}
