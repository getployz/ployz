//! The observer-local projection of ingress state that Caddy's config is rendered from.

use ployz_core::{
    ContainerAddress, ContainerId, ContainerObservation, HttpProtocol, IngressHost, IngressLogin,
    LoginPaths, Machine, MachineId, PortPublication, ProxyRoutes, QualifiedService, Region,
    ServiceContainer, ServiceKey, ServingContainer, UserHeader, hostname_owner_services,
    published_hostnames,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    num::NonZeroU16,
    os::unix::fs::PermissionsExt,
    path::Path,
};

use super::{
    https::{Http01, Https, Pinned},
    publication_trace::PublicationTrace,
};
use crate::filesystem::set_ployz_group;

/// Fully derived observer-local input to ingress rendering and application.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct IngressProjection {
    /// Local Machine whose ingress process consumes this projection.
    pub(super) machine: Machine,
    /// Hostname-grouped ingress routes in stable hostname order.
    pub(super) sites: Vec<IngressSite>,
    /// What the public trace page reports per Service that owns a site. It is rendered, never
    /// served: a change here alone leaves Caddy's config as it is until a route changes.
    pub(super) traces: BTreeMap<QualifiedService, PublicationTrace>,
}

/// All projected ingress state for one hostname.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct IngressSite {
    /// Published hostname.
    pub(super) hostname: IngressHost,
    /// Singular Hostname Owner and its protocol publications, when published.
    pub(super) publication: Option<IngressPublication>,
    /// Admitted certificate and HTTP-01 answers, only for a hostname published over HTTPS.
    pub(super) tls: SiteTls,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub(crate) struct SiteTls {
    pub(super) pinned: Option<Pinned>,
    pub(super) challenges: BTreeSet<Http01>,
}

/// What the public HTTP listener answers for a hostname it has a site for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Serve<'a> {
    Proxy(&'a [IngressEndpoint]),
    /// The HTTPS route proxies to these; HTTP sends the visitor there.
    RedirectToHttps(&'a [IngressEndpoint]),
    /// Nothing is served in plain HTTP; the site exists for its HTTP-01 answers.
    Challenges,
}

/// A hostname's singular owner and at-most-one publication per protocol.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct IngressPublication {
    /// The name the owning copy routes under, which the site is published by.
    pub(super) owner: QualifiedService,
    /// The Service that owns the hostname: every In copy of it serves the site, whatever
    /// name a rename left it routing under.
    pub(super) owner_key: ServiceKey,
    /// Ordered Serving Container endpoints published over HTTP.
    pub(super) http: Option<Vec<IngressEndpoint>>,
    /// Ordered Serving Container endpoints published over HTTPS.
    pub(super) https: Option<Vec<IngressEndpoint>>,
    pub(super) login: Option<IngressLogin>,
    pub(super) user_headers: BTreeSet<UserHeader>,
}

/// One Serving Container address and container port.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct IngressEndpoint {
    pub(super) address: ContainerAddress,
    /// Published container port.
    pub(super) port: NonZeroU16,
    /// Whether this Container runs in the same Region as the local Ingress Proxy.
    pub(super) local_region: bool,
}

impl IngressSite {
    pub(super) fn route(&self, protocol: HttpProtocol) -> Option<&[IngressEndpoint]> {
        let publication = self.publication.as_ref()?;
        match protocol {
            HttpProtocol::Http => publication.http.as_deref(),
            HttpProtocol::Https => publication.https.as_deref(),
        }
    }

    /// The public HTTP listener's answer. An HTTPS route is never served in plain HTTP: an
    /// HTTPS-only hostname redirects while its certificate is served, and otherwise answers
    /// like one nothing publishes.
    #[must_use]
    pub(super) fn http(&self) -> Option<Serve<'_>> {
        if let Some(endpoints) = self.route(HttpProtocol::Http) {
            return Some(Serve::Proxy(endpoints));
        }
        if let Some((_, endpoints)) = self.https() {
            return Some(Serve::RedirectToHttps(endpoints));
        }
        (!self.tls.challenges.is_empty()).then_some(Serve::Challenges)
    }

    /// The HTTPS route and the certificate the public HTTPS listener serves it under.
    #[must_use]
    pub(super) fn https(&self) -> Option<(&Pinned, &[IngressEndpoint])> {
        Some((self.tls.pinned.as_ref()?, self.route(HttpProtocol::Https)?))
    }

    /// What the public listeners dial: the HTTP route and a served HTTPS route.
    fn public(&self) -> impl Iterator<Item = &IngressEndpoint> {
        let http = match self.http() {
            Some(Serve::Proxy(endpoints)) => endpoints,
            _ => &[],
        };
        let https = self.https().map_or(&[][..], |(_, endpoints)| endpoints);
        http.iter().chain(https)
    }

    #[must_use]
    pub(super) fn login(&self) -> Option<&IngressLogin> {
        self.publication.as_ref()?.login.as_ref()
    }

    /// The endpoints the loopback listener proxies to. The door terminates TLS itself, so
    /// material does not matter: the HTTPS route is what the visitor asked for through the
    /// door, and an HTTP-only hostname serves its HTTP route to the visitor the door sends on.
    #[must_use]
    pub(super) fn door(&self) -> Option<&[IngressEndpoint]> {
        self.route(HttpProtocol::Https)
            .or_else(|| self.route(HttpProtocol::Http))
    }
}

impl IngressProjection {
    pub(super) fn trace(&self, owner: &QualifiedService) -> &PublicationTrace {
        static UNKNOWN: PublicationTrace = PublicationTrace {
            deploy: None,
            placement: BTreeMap::new(),
        };
        self.traces.get(owner).unwrap_or(&UNKNOWN)
    }

    pub(super) fn derive_with_regions(
        machine: &Machine,
        containers: &[ServiceContainer],
        routes: &ProxyRoutes,
        regions: &BTreeMap<MachineId, Region>,
        https: &Https,
    ) -> Self {
        let proxy_region = regions
            .get(&machine.id)
            .cloned()
            .unwrap_or_else(|| Region::of(machine));
        let is_local_region = |machine_id: &MachineId| {
            regions
                .get(machine_id)
                .is_none_or(|region| *region == proxy_region)
        };
        let owners =
            hostname_owner_services(containers.iter().map(ServiceContainer::as_observation));
        let owner_of = |hostname: &IngressHost| {
            owners
                .get(hostname)
                .map(|(name, id)| (name.clone(), ServiceKey::new(name.namespace.clone(), *id)))
        };
        let mut sites = BTreeMap::<IngressHost, SiteBuilder>::new();
        for (hostname, owner, protocol) in
            published_hostnames(containers.iter().map(ServiceContainer::as_observation))
        {
            sites.entry(hostname).or_default().publish(owner, protocol);
        }

        let mut user_headers = BTreeMap::<QualifiedService, BTreeSet<UserHeader>>::new();
        let mut serving: Vec<_> = routes.values().flatten().collect();
        serving.sort_by_key(|serving| {
            let observation = serving.as_observation();
            container_order(
                &machine.id,
                is_local_region(&observation.machine_id),
                serving.as_container(),
            )
        });
        for serving in serving {
            let observation = serving.as_observation();
            let address = serving.address();
            let key = observation.service_key();
            let local_region = is_local_region(&observation.machine_id);
            for port in &observation.resolved_spec.ports {
                let PortPublication::Ingress {
                    hostname,
                    container_port,
                    http_protocol,
                    login,
                    ..
                } = port
                else {
                    continue;
                };
                // A copy of the owning Service serves the site under the owner's name,
                // whatever name it routes under itself.
                let Some((owner, _)) = owner_of(hostname).filter(|(_, owner)| *owner == key) else {
                    continue;
                };
                if let Some(header) = login.as_ref().and_then(|login| login.user_header.clone()) {
                    user_headers
                        .entry(owner.clone())
                        .or_default()
                        .insert(header);
                }
                {
                    let site = sites
                        .get_mut(hostname)
                        .expect("published hostname was collected above");
                    site.logins.push(login.clone());
                    site.publish(owner.clone(), *http_protocol)
                        .push(IngressEndpoint {
                            address,
                            port: *container_port,
                            local_region,
                        });
                }
            }
        }

        let mut traces = PublicationTrace::by_service(containers);
        traces.retain(|service, _| {
            sites
                .values()
                .any(|site| site.owner.as_ref() == Some(service))
        });
        let sites = sites
            .into_iter()
            .map(|(hostname, site)| {
                let owner_key = owner_of(&hostname).map(|(_, key)| key);
                site.into_site(hostname, owner_key, &user_headers, https)
            })
            .collect();
        Self {
            machine: machine.clone(),
            sites,
            traces,
        }
    }
}

#[derive(Default)]
struct SiteBuilder {
    owner: Option<QualifiedService>,
    http: Option<Vec<IngressEndpoint>>,
    https: Option<Vec<IngressEndpoint>>,
    logins: Vec<Option<IngressLogin>>,
}

impl SiteBuilder {
    fn publish(
        &mut self,
        owner: QualifiedService,
        protocol: HttpProtocol,
    ) -> &mut Vec<IngressEndpoint> {
        debug_assert!(self.owner.as_ref().is_none_or(|current| current == &owner));
        self.owner.get_or_insert(owner);
        match protocol {
            HttpProtocol::Http => self.http.get_or_insert_default(),
            HttpProtocol::Https => self.https.get_or_insert_default(),
        }
    }

    fn strictest_login(&self) -> Option<IngressLogin> {
        let first = self.logins.first()?;
        if self.logins.iter().all(|login| login == first) {
            return first.clone();
        }
        let asked = self.logins.iter().flatten().collect::<Vec<_>>();
        let user_header = asked
            .first()
            .and_then(|login| login.user_header.clone())
            .filter(|header| {
                asked
                    .iter()
                    .all(|login| login.user_header.as_ref() == Some(header))
            });
        Some(IngressLogin {
            paths: LoginPaths::All,
            user_header,
        })
    }

    fn into_site(
        self,
        hostname: IngressHost,
        owner_key: Option<ServiceKey>,
        user_headers: &BTreeMap<QualifiedService, BTreeSet<UserHeader>>,
        https: &Https,
    ) -> IngressSite {
        let login = self.strictest_login();
        let tls = if self.https.is_some() {
            SiteTls {
                pinned: https.certificates.get(&hostname).cloned(),
                challenges: https.challenges.get(&hostname).cloned().unwrap_or_default(),
            }
        } else {
            SiteTls::default()
        };
        let publication = self
            .owner
            .zip(owner_key)
            .map(|(owner, owner_key)| IngressPublication {
                user_headers: user_headers.get(&owner).cloned().unwrap_or_default(),
                owner,
                owner_key,
                http: self.http,
                https: self.https,
                login,
            });
        IngressSite {
            hostname,
            publication,
            tls,
        }
    }
}

fn container_order(
    local_machine: &MachineId,
    local_region: bool,
    container: &ServiceContainer,
) -> (bool, bool, QualifiedService, (i64, ContainerId)) {
    let observation = container.as_observation();
    (
        observation.machine_id != *local_machine,
        !local_region,
        observation.identity(),
        observation.recency_key(),
    )
}

pub(super) type RoutedAddresses =
    BTreeMap<QualifiedService, BTreeMap<ContainerId, ContainerAddress>>;
pub(super) type AckedCopies = BTreeMap<QualifiedService, BTreeSet<ContainerId>>;

#[cfg(test)]
pub(super) fn next_pass(
    machine: &Machine,
    containers: &[ServiceContainer],
    incomplete: &BTreeSet<ContainerId>,
    regions: &BTreeMap<MachineId, Region>,
    reach: &ployz_core::reach::Reach,
) -> (ProxyRoutes, IngressProjection) {
    let pass = reach.pass(containers, incomplete, &BTreeSet::new());
    let projection = IngressProjection::derive_with_regions(
        machine,
        &pass.view,
        &pass.reachable,
        regions,
        &Https::default(),
    );
    (pass.routes, projection)
}

/// The copies of `routes` a proxy serving `projection` acks: each one that publishes no
/// hostname its Service owns, or that a listener dials.
pub(super) fn acked_copies(projection: &IngressProjection, routes: &ProxyRoutes) -> AckedCopies {
    let owned: BTreeSet<_> = projection
        .sites
        .iter()
        .filter_map(|site| Some((&site.publication.as_ref()?.owner_key, &site.hostname)))
        .collect();
    let dialed = dials(projection, routes, Listeners::WithDoor);
    routes
        .iter()
        .map(|(service, route)| {
            let containers = route
                .iter()
                .map(ServingContainer::as_observation)
                .filter(|copy| {
                    !publishes_owned_hostname(copy, &owned)
                        || dialed
                            .get(service)
                            .is_some_and(|dials| dials.contains_key(&copy.container_id))
                })
                .map(|copy| copy.container_id)
                .collect();
            (service.clone(), containers)
        })
        .collect()
}

/// Whether `copy` publishes a hostname its Service owns, under whatever name it routes.
fn publishes_owned_hostname(
    copy: &ContainerObservation,
    owned: &BTreeSet<(&ServiceKey, &IngressHost)>,
) -> bool {
    let key = copy.service_key();
    copy.resolved_spec.ports.iter().any(|port| {
        matches!(port, PortPublication::Ingress { hostname, .. }
            if owned.contains(&(&key, hostname)))
    })
}

/// Which listeners count as dialing a copy: the public one alone, or with the Tunnel door.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Listeners {
    Public,
    WithDoor,
}

pub(super) fn dials(
    projection: &IngressProjection,
    routes: &ProxyRoutes,
    listeners: Listeners,
) -> RoutedAddresses {
    let proxied: BTreeSet<_> = projection
        .sites
        .iter()
        .filter_map(|site| {
            // By Service: a copy a rename left routing under another name serves the site
            // its Service owns, and is dialed under the name it routes as.
            let owner = &site.publication.as_ref()?.owner_key;
            let door = (listeners == Listeners::WithDoor)
                .then(|| site.door())
                .flatten();
            let endpoints = site.public().chain(door.into_iter().flatten());
            Some(endpoints.map(move |endpoint| (owner.clone(), endpoint.address)))
        })
        .flatten()
        .collect();
    routes
        .iter()
        .filter_map(|(service, route)| {
            let addresses: BTreeMap<_, _> = route
                .iter()
                .filter(|serving| {
                    proxied.contains(&(serving.as_observation().service_key(), serving.address()))
                })
                .map(|serving| (serving.as_observation().container_id, serving.address()))
                .collect();
            (!addresses.is_empty()).then(|| (service.clone(), addresses))
        })
        .collect()
}

pub(super) fn prepare_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o750))?;
    set_ployz_group(path)
}

#[cfg(test)]
mod tests {
    use super::SiteBuilder;
    use ployz_core::{IngressLogin, LoginPath, UserHeader};
    #[test]
    fn copies_that_disagree_on_the_login_gate_every_path_in_any_order() {
        let login = |open: &[&str], header: Option<&str>| {
            Some(
                IngressLogin::new(
                    open.iter()
                        .map(|path| LoginPath::parse(*path).unwrap())
                        .collect(),
                    vec![],
                    header.map(|header| UserHeader::parse(header).unwrap()),
                )
                .unwrap(),
            )
        };
        let all = |header: Option<&str>| login(&[], header);
        let cases = [
            (vec![None, None], None),
            (
                vec![login(&["/hook/*"], Some("X-User")); 2],
                login(&["/hook/*"], Some("X-User")),
            ),
            (
                vec![None, login(&["/hook/*"], Some("X-User"))],
                all(Some("X-User")),
            ),
            (
                vec![
                    login(&["/hook/*"], Some("X-User")),
                    login(&[], Some("X-User")),
                ],
                all(Some("X-User")),
            ),
            (
                vec![
                    login(&["/hook/*"], Some("X-User")),
                    login(&["/hook/*"], Some("X-Email")),
                ],
                all(None),
            ),
            (
                vec![login(&[], Some("X-User")), login(&[], None)],
                all(None),
            ),
        ];
        for (logins, strictest) in cases {
            for order in [logins.clone(), logins.iter().rev().cloned().collect()] {
                let site = SiteBuilder {
                    logins: order.clone(),
                    ..SiteBuilder::default()
                };
                assert_eq!(site.strictest_login(), strictest, "{order:?}");
            }
        }
    }
}
