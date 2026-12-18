//! The images this daemon runs for the Ingress Proxy and Private Access, and the
//! reserved specs built on them. The daemon pins every one, so every Machine on one
//! release runs the same holder, Caddy, Tunnel Connector and router, and no client
//! chooses them.

use ipnet::Ipv4Net;
use ployz_core::{
    Ciphertext, IngressPorts, Namespace, PinnedImage, PrivateAccessStateId, QualifiedService,
    ResolvedServiceSpec, ResolvedUpdateConfig, ServiceId, caddy_service_spec, holder_service_spec,
    private_access_sealed_key, private_access_service_spec, private_access_state,
    tunnel_origin_service_spec, tunnel_sealed_token, tunnel_service_spec,
};

/// Caddy v2.11.9, resolved 2026-11-07.
pub const CADDY: &str = PinnedImage::new(
    "docker.io/library/caddy:2@sha256:ce773ec7a742ce15ee6bf2bb5f65882b9e2a4487b10733e6f1484f86e6b5d8bc",
)
.as_str();

/// The holder sleeps and owns the Ingress Proxy's network namespace and host ports.
pub const PAUSE: &str = PinnedImage::new(
    "registry.k8s.io/pause:3.10@sha256:ee6521f290b2168b6e0935a181d4cff9be1ac3f505666ef0e3c98fae8199917a",
)
.as_str();

/// cloudflared 2026.10.7, resolved 2026-11-08. The Tunnel Connector.
pub(crate) const CLOUDFLARED: &str = PinnedImage::new(
    "docker.io/cloudflare/cloudflared:2026.10.7@sha256:4955524aeaa379e154023d5a027c250f7b35041a2e7e950cf13f144bc9b9c5ba",
)
.as_str();

/// Tailscale 1.104.4, resolved 2026-11-08. The Private Access router.
pub(crate) const TAILSCALE: &str = PinnedImage::new(
    "docker.io/tailscale/tailscale:v1.104.4@sha256:ed6480b33c6eb67c9cbd203ed42b9fb57e361986725b6856def71b7a3d9e276c",
)
.as_str();

pub(crate) const COLLECTOR: PinnedImage = PinnedImage::new(
    "ghcr.io/getployz/ployz-collector:0.147.0@sha256:aab30d697a4cc2c9ef2cbb320851beacab90e9b0327cb0367ab0f426add46408",
);

/// Every image this daemon runs for itself, which Image Cleanup never frees.
pub(crate) const DAEMON: [&str; 7] = [
    crate::corrosion::IMAGE,
    PAUSE,
    CADDY,
    CLOUDFLARED,
    TAILSCALE,
    COLLECTOR.as_str(),
    crate::docker::UNREGISTRY_IMAGE.as_str(),
];

/// The pinned images a Machine needs first, in the order it needs them: Corrosion before its
/// Machine API serves, then the Ingress Proxy's holder and Caddy. The installer pulls them
/// while it prepares the host, and an uninitialized daemon [`prefetch`]es them.
pub(crate) const FIRST: [&str; 3] = [crate::corrosion::IMAGE, PAUSE, CADDY];

/// Pull the pinned images a Machine on its way into a Cluster is about to need, one after
/// another, so the start or Ingress Proxy that needs one finds it here instead of pulling it
/// while a join waits: on an uninitialized Machine, Corrosion and the Ingress Proxy's holder
/// and Caddy, during the enrollment handshake; on a joining one that takes ingress, the holder
/// and Caddy, while it catches up. Ends once Docker has answered each pull or the daemon
/// stops; a pull that fails is left to the start that needs the image, which pulls it again
/// and reports.
pub async fn prefetch(
    docker: crate::docker::LocalDocker,
    images: &[&'static str],
    shutdown: tokio_util::sync::CancellationToken,
) {
    for image in images {
        let pulled = tokio::select! {
            () = shutdown.cancelled() => return,
            pulled = crate::docker_image::prepare_image(
                docker.client(),
                docker.flights(),
                image,
                ployz_core::PullPolicy::Missing,
                None,
            ) => pulled,
        };
        if let Err(error) = pulled {
            tracing::debug!(image, error = %ployz_core::error_chain::inline(&error), "prefetch left the image to its start");
        }
    }
}

/// What [`prefetch`] pulls on a Machine in `phase` that `takes_ingress`, which an
/// uninitialized Machine can't know yet.
#[must_use]
pub fn prefetched(
    phase: &ployz_core::LocalMachinePhase,
    takes_ingress: bool,
) -> &'static [&'static str] {
    match phase {
        ployz_core::LocalMachinePhase::Uninitialized => &FIRST,
        ployz_core::LocalMachinePhase::Joining if takes_ingress => &[PAUSE, CADDY],
        ployz_core::LocalMachinePhase::Joining
        | ployz_core::LocalMachinePhase::Participating
        | ployz_core::LocalMachinePhase::Resetting
        | ployz_core::LocalMachinePhase::Unrecognized(_) => &[],
    }
}

/// The reserved Ingress door specs this daemon builds for one set of Doors: the
/// holder, the Caddy that joins it, and the Tunnel Door's pair when it is open.
#[derive(Clone, Debug, PartialEq)]
pub struct DoorSpecs {
    pub holder: ResolvedServiceSpec,
    pub proxy: ResolvedServiceSpec,
    pub tunnel: Option<TunnelSpecs>,
}

/// The Tunnel Door: the Tunnel Origin that owns the network namespace, and the
/// Tunnel Connector that joins it.
#[derive(Clone, Debug, PartialEq)]
pub struct TunnelSpecs {
    pub origin: ResolvedServiceSpec,
    pub connector: ResolvedServiceSpec,
}

impl TunnelSpecs {
    /// The pair for the Ingress Proxy Service `proxy` and the tunnel `sealed_token`
    /// names.
    #[must_use]
    pub(crate) fn new(proxy: ServiceId, sealed_token: &Ciphertext) -> Self {
        Self {
            origin: tunnel_origin_spec(tunnel_origin_service_id(proxy)),
            connector: tunnel_spec(tunnel_service_id(proxy), sealed_token),
        }
    }

    /// The origin, then the connector, in the order they are placed.
    pub(crate) fn specs(&self) -> [&ResolvedServiceSpec; 2] {
        [&self.origin, &self.connector]
    }
}

impl DoorSpecs {
    /// The holder publishing host ports 80 and 443, and the Caddy that joins it, for
    /// the Ingress Proxy Service `proxy`.
    #[must_use]
    pub fn public(proxy: ServiceId) -> Self {
        Self::new(proxy, IngressPorts::Public, None)
    }

    /// The holder with `ports`, the Caddy that joins it, and the Tunnel Door's pair
    /// running the tunnel `sealed_token` names, when there is one.
    #[must_use]
    pub fn new(proxy: ServiceId, ports: IngressPorts, sealed_token: Option<&Ciphertext>) -> Self {
        Self {
            holder: holder_spec(holder_service_id(proxy), ports),
            proxy: proxy_spec(proxy),
            tunnel: sealed_token.map(|token| TunnelSpecs::new(proxy, token)),
        }
    }

    /// Whether `spec` at `namespace` is a door spec this daemon builds: the Caddy
    /// for its own Service id, the holder for any proxy id with either Door, the
    /// Tunnel Origin, or the Tunnel Connector for the sealed token it carries.
    #[must_use]
    pub(crate) fn built_here(namespace: &Namespace, spec: &ResolvedServiceSpec) -> bool {
        let identity = QualifiedService::new(namespace.clone(), spec.name.clone());
        if identity == QualifiedService::system_ingress() {
            *spec == proxy_spec(spec.service_id)
        } else if identity == QualifiedService::system_ingress_holder() {
            [IngressPorts::Public, IngressPorts::Closed]
                .into_iter()
                .any(|ports| *spec == holder_spec(spec.service_id, ports))
        } else if identity == QualifiedService::system_tunnel_origin() {
            *spec == tunnel_origin_spec(spec.service_id)
        } else if identity == QualifiedService::system_tunnel() {
            tunnel_sealed_token(&spec.container.labels)
                .is_some_and(|token| *spec == tunnel_spec(spec.service_id, &token))
        } else {
            false
        }
    }
}

/// The holder's Service id, derived from the proxy's so every Machine agrees without
/// another allocated id. Domain-separated, so no other derivation collides with it.
fn holder_service_id(proxy: ServiceId) -> ServiceId {
    derived_service_id(b"ployz-ingress-holder\0", proxy.as_str().as_bytes())
}

/// The Tunnel Connector's Service id, derived like the holder's.
fn tunnel_service_id(proxy: ServiceId) -> ServiceId {
    derived_service_id(b"ployz-ingress-tunnel\0", proxy.as_str().as_bytes())
}

/// The Tunnel Origin's Service id, derived like the holder's.
fn tunnel_origin_service_id(proxy: ServiceId) -> ServiceId {
    derived_service_id(b"ployz-ingress-tunnel-origin\0", proxy.as_str().as_bytes())
}

fn derived_service_id(domain: &[u8], seed: &[u8]) -> ServiceId {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(seed);
    let digest = hasher.finalize();
    ServiceId::parse(hex::encode(digest.get(..16).expect("SHA-256 has 32 bytes")))
        .expect("16 bytes of hex are a Service id")
}

/// The Private Access router's Service id. Every Machine derives the same one, so no
/// client allocates it.
fn private_access_service_id() -> ServiceId {
    derived_service_id(b"ployz-private-access\0", &[])
}

/// The router this daemon builds for the Cluster `network`, the auth key
/// `sealed_key` names, and the node state `state` names.
#[must_use]
pub fn private_access_router(
    network: Ipv4Net,
    sealed_key: &Ciphertext,
    state: PrivateAccessStateId,
) -> ResolvedServiceSpec {
    private_access_service_spec(TAILSCALE, network, sealed_key, state)
        .to_resolved(private_access_service_id(), ResolvedUpdateConfig::default())
        .expect("the built-in router mounts are valid")
}

/// Whether `spec` at `namespace` is the router this daemon builds for `network`.
#[must_use]
pub(crate) fn private_access_built_here(
    namespace: &Namespace,
    spec: &ResolvedServiceSpec,
    network: Ipv4Net,
) -> bool {
    QualifiedService::new(namespace.clone(), spec.name.clone()).is_private_access_router()
        && private_access_sealed_key(&spec.container.labels)
            .zip(private_access_state(&spec.container.labels))
            .is_some_and(|(key, state)| *spec == private_access_router(network, &key, state))
}

fn holder_spec(service_id: ServiceId, ports: IngressPorts) -> ResolvedServiceSpec {
    holder_service_spec(PAUSE, ports)
        .to_resolved(service_id, ResolvedUpdateConfig::default())
        .expect("the built-in holder has no mounts")
}

fn tunnel_spec(service_id: ServiceId, sealed_token: &Ciphertext) -> ResolvedServiceSpec {
    tunnel_service_spec(CLOUDFLARED, sealed_token)
        .to_resolved(service_id, ResolvedUpdateConfig::default())
        .expect("the built-in connector mounts are valid")
}

fn tunnel_origin_spec(service_id: ServiceId) -> ResolvedServiceSpec {
    tunnel_origin_service_spec(CADDY)
        .to_resolved(service_id, ResolvedUpdateConfig::default())
        .expect("the built-in tunnel origin mounts are valid")
}

fn proxy_spec(service_id: ServiceId) -> ResolvedServiceSpec {
    caddy_service_spec(CADDY)
        .to_resolved(service_id, ResolvedUpdateConfig::default())
        .expect("the built-in Caddy mounts are valid")
}

/// The Caddy an older CLI deploys: it publishes the host ports itself and joins no
/// holder. Tests build it to stand in for a legacy Deploy or a pre-upgrade Container.
#[cfg(any(test, feature = "test-support"))]
pub fn legacy_caddy_for_tests(image: &str) -> ployz_core::RequestedServiceSpec {
    let mut spec = caddy_service_spec(image);
    spec.container.command = ["caddy", "run", "-c", "/config/caddy/Caddyfile"]
        .map(str::to_owned)
        .to_vec();
    spec.container.network = None;
    spec.ports = holder_service_spec(image, IngressPorts::Public).ports;
    spec
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::{IngressWiring, validate_ingress_service_spec};

    #[test]
    fn the_legacy_fixture_is_the_older_clis_caddy() {
        let legacy = legacy_caddy_for_tests("caddy:2")
            .to_resolved(proxy_id(), ResolvedUpdateConfig::default())
            .unwrap();
        assert_eq!(
            validate_ingress_service_spec(&legacy).ok(),
            Some(IngressWiring::LegacyProxy)
        );
    }

    fn proxy_id() -> ServiceId {
        ServiceId::parse("c".repeat(32)).unwrap()
    }

    #[test]
    fn the_public_doors_are_deterministic_and_canonical() {
        let specs = DoorSpecs::public(proxy_id());
        assert_eq!(specs, DoorSpecs::public(proxy_id()));
        assert_ne!(specs.holder.service_id, specs.proxy.service_id);
        assert_ne!(
            specs.holder.service_id,
            DoorSpecs::public(ServiceId::parse("d".repeat(32)).unwrap())
                .holder
                .service_id,
            "another proxy id derives another holder id"
        );
        assert_eq!(
            validate_ingress_service_spec(&specs.holder).ok(),
            Some(IngressWiring::Holder(IngressPorts::Public))
        );
        assert_eq!(
            validate_ingress_service_spec(&specs.proxy).ok(),
            Some(IngressWiring::JoinedProxy)
        );
    }

    #[test]
    fn the_tunnel_doors_close_the_holder_and_add_the_connector() {
        let token = Ciphertext::from_bytes(vec![7; 48]);
        let specs = DoorSpecs::new(proxy_id(), IngressPorts::Closed, Some(&token));
        assert_eq!(
            validate_ingress_service_spec(&specs.holder).ok(),
            Some(IngressWiring::Holder(IngressPorts::Closed))
        );
        let pair = specs.tunnel.as_ref().unwrap();
        let tunnel = &pair.connector;
        assert_eq!(
            validate_ingress_service_spec(tunnel).ok(),
            Some(IngressWiring::Tunnel)
        );
        assert_eq!(
            validate_ingress_service_spec(&pair.origin).ok(),
            Some(IngressWiring::TunnelOrigin)
        );
        assert_eq!(tunnel_sealed_token(&tunnel.container.labels), Some(token));
        let ids = [
            &specs.holder.service_id,
            &specs.proxy.service_id,
            &pair.origin.service_id,
            &tunnel.service_id,
        ];
        assert_eq!(
            ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
            ids.len(),
            "each door has its own Service id"
        );
        assert_eq!(
            DoorSpecs::new(proxy_id(), IngressPorts::Public, None),
            DoorSpecs::public(proxy_id())
        );
    }

    #[test]
    fn built_here_accepts_only_the_daemons_own_door_specs() {
        let specs = DoorSpecs::public(proxy_id());
        let system = Namespace::system();
        assert!(DoorSpecs::built_here(&system, &specs.holder));
        assert!(DoorSpecs::built_here(&system, &specs.proxy));
        let token = Ciphertext::from_bytes(vec![7; 48]);
        let tunnel = DoorSpecs::new(proxy_id(), IngressPorts::Closed, Some(&token));
        assert!(DoorSpecs::built_here(&system, &tunnel.holder));
        let pair = tunnel.tunnel.unwrap();
        assert!(DoorSpecs::built_here(&system, &pair.origin));
        assert!(DoorSpecs::built_here(&system, &pair.connector));
        let mut other_origin = pair.connector;
        other_origin.container.command.pop();
        assert!(!DoorSpecs::built_here(&system, &other_origin));
        let mut other_upstream = pair.origin;
        other_upstream.container.command.pop();
        assert!(!DoorSpecs::built_here(&system, &other_upstream));

        let mut other_image = specs.proxy.clone();
        other_image.container.image = "caddy:2.11.4".into();
        assert!(!DoorSpecs::built_here(&system, &other_image));

        let mut with_command = specs.holder.clone();
        with_command.container.command = vec!["sleep".into(), "infinity".into()];
        assert!(!DoorSpecs::built_here(&system, &with_command));

        let app = Namespace::parse("app").unwrap();
        assert!(!DoorSpecs::built_here(&app, &specs.proxy));
    }
}
