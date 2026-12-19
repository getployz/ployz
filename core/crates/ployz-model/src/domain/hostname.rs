//! Observer-derived Hostname Owner for an explicit Ingress Hostname.

use std::collections::BTreeMap;

use super::{ContainerObservation, PortPublication};
use crate::ContainerKind;
use crate::{HttpProtocol, IngressHost, QualifiedService, ServiceId};

/// Hostname Owner for each explicit Ingress Hostname in these observations.
///
/// Derived from Service Container observations that already replicate. Not a
/// persisted record. Different observation sets may select different owners;
/// the same observations always select the same owner. A Container admitted signed
/// outranks every other, so while one publishes a Hostname, no Container admitted any
/// other way owns it. Among those, one that serves outranks one that doesn't.
#[must_use]
pub fn hostname_owners<'a>(
    observations: impl IntoIterator<Item = &'a ContainerObservation>,
) -> BTreeMap<IngressHost, QualifiedService> {
    hostname_owner_services(observations)
        .into_iter()
        .map(|(hostname, (identity, _))| (hostname, identity))
        .collect()
}

/// [`hostname_owners`], with the owning copy's Service ID: a rename leaves the owner's
/// name other than the Service's new one, and the ID says they are one Service.
#[must_use]
pub fn hostname_owner_services<'a>(
    observations: impl IntoIterator<Item = &'a ContainerObservation>,
) -> BTreeMap<IngressHost, (QualifiedService, ServiceId)> {
    let mut winners: BTreeMap<IngressHost, (bool, bool, i64, QualifiedService, ServiceId)> =
        BTreeMap::new();
    for observation in observations {
        if observation.kind != ContainerKind::ServiceContainer {
            continue;
        }
        // A copy that serves outranks one that doesn't, so a stopped or Out leftover of
        // another Service never takes a hostname from one serving it.
        let rank = (
            !observation.signed(),
            !observation.serves(),
            observation.created_at_unix_nanos,
            observation.identity(),
            observation.service_id(),
        );
        for hostname in explicit_ingress_hosts(&observation.resolved_spec.ports) {
            if winners.get(hostname).is_none_or(|best| rank < *best) {
                winners.insert(hostname.clone(), rank.clone());
            }
        }
    }
    winners
        .into_iter()
        .map(|(hostname, (_, _, _, identity, service_id))| (hostname, (identity, service_id)))
        .collect()
}

/// Each Ingress Hostname a Service Container publishes, with the Service that owns the
/// Hostname and the protocol this publication asks for.
///
/// A Service, keyed by its Service ID, that does not own a Hostname publishes nothing here
/// for it, so what a
/// Service asks of a Hostname it lost never reaches a site or a certificate order.
pub fn published_hostnames<'a>(
    observations: impl IntoIterator<Item = &'a ContainerObservation>,
) -> impl Iterator<Item = (IngressHost, QualifiedService, HttpProtocol)> {
    let observations: Vec<_> = observations.into_iter().collect();
    let owners = hostname_owner_services(observations.iter().copied());
    let mut published = Vec::new();
    for observation in observations {
        if observation.kind != ContainerKind::ServiceContainer {
            continue;
        }
        let service_id = observation.service_id();
        for port in &observation.resolved_spec.ports {
            let PortPublication::Ingress {
                hostname,
                http_protocol,
                ..
            } = port
            else {
                continue;
            };
            // A copy of the owning Service publishes under the owner's name, whatever name
            // a rename left it routing under.
            if let Some((owner, owner_id)) = owners.get(hostname)
                && owner.namespace == observation.namespace
                && *owner_id == service_id
            {
                published.push((hostname.clone(), owner.clone(), *http_protocol));
            }
        }
    }
    published.into_iter()
}

/// Explicit Ingress Hostnames published by these ports.
pub fn explicit_ingress_hosts(ports: &[PortPublication]) -> impl Iterator<Item = &IngressHost> {
    ports.iter().filter_map(|port| match port {
        PortPublication::Ingress { hostname, .. } => Some(hostname),
        PortPublication::Host { .. } => None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::{hostname_owners, published_hostnames};
    use crate::{
        ContainerId, ContainerKind, ContainerObservation, ContainerRuntimeObservation,
        HttpProtocol, IngressHost, MachineId, Namespace, PortPublication, QualifiedService,
        ResolvedServiceSpec, ServiceId, ServiceName,
    };

    #[test]
    fn a_signed_publisher_owns_its_hostname_until_it_is_gone() {
        let hostname = host("shop.example.com");
        // Older, and first by name, but nothing signed it.
        let squatter = observation("app", "evil", '1', 'a', 1, hostname.as_str());
        let mut web = observation("app", "web", '2', 'b', 9, hostname.as_str());
        web.try_update(|parts| parts.admission = Some(crate::Admission::Signed))
            .unwrap();
        assert_eq!(
            hostname_owners([&squatter, &web]).get(&hostname),
            Some(&QualifiedService::parse("app/web").unwrap())
        );
        assert_eq!(
            hostname_owners([&squatter]).get(&hostname),
            Some(&QualifiedService::parse("app/evil").unwrap())
        );
    }

    #[test]
    fn oldest_container_timestamp_wins_before_qualified_name() {
        let shop = observation("shop", "web", '1', 'a', 10, "api.example.com");
        let blog = observation("blog", "web", '2', 'b', 5, "api.example.com");
        assert_eq!(
            hostname_owners([&shop, &blog]).get(&host("api.example.com")),
            Some(&QualifiedService::parse("blog/web").unwrap())
        );
    }

    #[test]
    fn equal_timestamps_break_ties_on_qualified_service_then_service_id() {
        let hostname = host("api.example.com");
        let shop_web = observation("shop", "web", '1', 'a', 7, hostname.as_str());
        let blog_web = observation("blog", "web", '9', 'b', 7, hostname.as_str());
        assert_eq!(
            hostname_owners([&shop_web, &blog_web]).get(&hostname),
            Some(&QualifiedService::parse("blog/web").unwrap())
        );

        let shop_web = observation("shop", "web", '9', 'c', 7, hostname.as_str());
        let shop_api = observation("shop", "api", '1', 'd', 7, hostname.as_str());
        assert_eq!(
            hostname_owners([&shop_web, &shop_api]).get(&hostname),
            Some(&QualifiedService::parse("shop/api").unwrap())
        );
    }

    #[test]
    fn same_observations_select_the_same_owner_and_partial_views_may_disagree() {
        let hostname = host("api.example.com");
        let shop = observation("shop", "web", '1', 'a', 1, hostname.as_str());
        let blog = observation("blog", "web", '2', 'b', 2, hostname.as_str());
        let shop_only = hostname_owners([&shop]);
        let blog_only = hostname_owners([&blog]);
        assert_eq!(
            shop_only.get(&hostname),
            Some(&QualifiedService::parse("shop/web").unwrap())
        );
        assert_eq!(
            blog_only.get(&hostname),
            Some(&QualifiedService::parse("blog/web").unwrap())
        );
        assert_ne!(shop_only, blog_only);

        let together = hostname_owners([&blog, &shop]);
        let together_again = hostname_owners([&shop, &blog]);
        assert_eq!(together, together_again);
        assert_eq!(
            together.get(&hostname),
            Some(&QualifiedService::parse("shop/web").unwrap())
        );
    }

    #[test]
    fn winning_qualified_service_keeps_every_claiming_container() {
        let old = observation("shop", "web", '1', 'a', 1, "api.example.com");
        let rolling = observation("shop", "web", '3', 'c', 3, "api.example.com");
        let other = observation("blog", "web", '2', 'b', 2, "api.example.com");
        assert_eq!(
            hostname_owners([&old, &rolling, &other]).get(&host("api.example.com")),
            Some(&QualifiedService::parse("shop/web").unwrap())
        );
    }

    #[test]
    fn hooks_do_not_claim_a_hostname() {
        let mut hook = observation("shop", "web", '1', 'a', 1, "api.example.com");
        hook.try_update(|parts| parts.kind = ContainerKind::PreDeployHook)
            .unwrap();
        assert!(hostname_owners([&hook]).is_empty());
    }

    #[test]
    fn a_losing_service_publishes_nothing_for_the_hostname_it_lost() {
        let hostname = host("api.example.com");
        let winner = observation("blog", "web", '2', 'b', 5, hostname.as_str());
        let mut loser = observation("shop", "web", '1', 'a', 10, hostname.as_str());
        loser
            .try_update(|parts| {
                parts.resolved_spec.ports = vec![
                    ingress(&hostname, HttpProtocol::Https),
                    ingress(&host("shop.example.com"), HttpProtocol::Https),
                ];
            })
            .unwrap();
        let mut hook = observation("blog", "web", '3', 'c', 1, "hook.example.com");
        hook.try_update(|parts| parts.kind = ContainerKind::PreDeployHook)
            .unwrap();

        assert_eq!(
            published_hostnames([&loser, &winner, &hook]).collect::<Vec<_>>(),
            [
                (
                    host("shop.example.com"),
                    QualifiedService::parse("shop/web").unwrap(),
                    HttpProtocol::Https
                ),
                (
                    hostname,
                    QualifiedService::parse("blog/web").unwrap(),
                    HttpProtocol::Http
                ),
            ]
        );
    }

    #[test]
    fn every_protocol_an_owner_publishes_comes_out_in_container_and_port_order() {
        let hostname = host("api.example.com");
        let mut plain = observation("shop", "web", '1', 'a', 1, hostname.as_str());
        plain
            .try_update(|parts| {
                parts.resolved_spec.ports = vec![
                    ingress(&hostname, HttpProtocol::Https),
                    ingress(&hostname, HttpProtocol::Http),
                ];
            })
            .unwrap();
        let rolling = observation("shop", "web", '1', 'b', 2, hostname.as_str());

        let owner = QualifiedService::parse("shop/web").unwrap();
        assert_eq!(
            published_hostnames([&plain, &rolling]).collect::<Vec<_>>(),
            [
                (hostname.clone(), owner.clone(), HttpProtocol::Https),
                (hostname.clone(), owner.clone(), HttpProtocol::Http),
                (hostname, owner, HttpProtocol::Http),
            ]
        );
    }

    fn ingress(hostname: &IngressHost, http_protocol: HttpProtocol) -> PortPublication {
        PortPublication::Ingress {
            hostname: hostname.clone(),
            load_balancer_port: 80.try_into().unwrap(),
            container_port: 80.try_into().unwrap(),
            http_protocol,
            login: None,
        }
    }

    fn host(name: &str) -> IngressHost {
        IngressHost::parse(name).unwrap()
    }

    fn observation(
        namespace: &str,
        name: &str,
        service_id: char,
        container: char,
        created_at: i64,
        hostname: &str,
    ) -> ContainerObservation {
        let service_id = ServiceId::parse(service_id.to_string().repeat(32)).unwrap();
        let service_name = ServiceName::parse(name).unwrap();
        let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
            "service_id": service_id,
            "name": service_name,
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "example.test/image", "pull_policy": "missing" },
            "ports": [{
                "mode": "ingress",
                "hostname": hostname,
                "load_balancer_port": 80,
                "container_port": 80,
                "http_protocol": "http"
            }]
        }))
        .unwrap();
        ContainerObservation::try_from(crate::ContainerObservationParts {
            rotation: None,
            r#gen: None,
            container_id: ContainerId::parse(container.to_string().repeat(64)).unwrap(),
            display_name: format!("{name}-{container}"),
            created_at_unix_nanos: created_at,
            machine_id: MachineId::parse("1".repeat(32)).unwrap(),
            namespace: Namespace::parse(namespace).unwrap(),
            kind: ContainerKind::ServiceContainer,
            runtime: ContainerRuntimeObservation::Created,
            effective_healthcheck: None,
            resolved_spec,
            address: None,
            labels: BTreeMap::new(),
            stopped: false,
            run: None,
            log_driver: None,
            admission: None,
            replaced_by: None,
            handed_off: None,
        })
        .unwrap()
    }
}
