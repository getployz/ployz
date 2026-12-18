//! Wiring of the reserved Ingress Proxy: Caddy and the holder whose network it joins.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU16,
};

use crate::{
    ContainerAddress, ContainerPath, ContainerResources, HostBind, MachinePath, Placement,
    PlacementConstraint, PortPublication, PullPolicy, QualifiedService, RawVolumeSource,
    RequestedServiceSpec, ResolvedServiceSpec, RestartPolicy, ServiceContainerSpec, ServiceMode,
    ServiceMount, ServiceMountGraph, ServiceNetwork, ServiceVolume, ServiceVolumeGraph,
    ServiceVolumeReference, TransportProtocol, UpdateConfig, tunnel_origin_service_spec,
    tunnel_sealed_token, tunnel_service_spec,
};

pub const INGRESS_CONFIG_MOUNT: &str = "/config";
const INGRESS_DATA_MOUNT: &str = "/data";
pub const INGRESS_RUNTIME_MOUNT: &str = "/run/ingress";
/// Environment variable selecting Caddy's administrative endpoint.
pub const CADDY_ADMIN_ENV: &str = "CADDY_ADMIN";
const INGRESS_PROXY_DATA_PATH: &str = "/var/lib/ployz/ingress";
const INGRESS_PROXY_RUNTIME_PATH: &str = "/run/ployz/ingress";

#[must_use]
pub fn ingress_certs_dir() -> String {
    format!("{INGRESS_CONFIG_MOUNT}/caddy/certs")
}

/// The command an older CLI's Caddy spec carries, which it still deploys and the daemon
/// recognises as a legacy Deploy.
fn caddy_ingress_command() -> Vec<String> {
    ["caddy", "run", "-c"]
        .map(str::to_owned)
        .into_iter()
        .chain([format!("{INGRESS_CONFIG_MOUNT}/caddy/Caddyfile")])
        .collect()
}

/// The daemon's Caddy starts from the JSON config the daemon writes, or, before it has
/// written one, from the Caddyfile an older daemon left, so an upgraded Machine keeps
/// serving what it served.
fn joined_caddy_command() -> Vec<String> {
    let json = format!("{INGRESS_CONFIG_MOUNT}/caddy/caddy.json");
    let caddyfile = format!("{INGRESS_CONFIG_MOUNT}/caddy/Caddyfile");
    vec![
        "sh".to_owned(),
        "-c".to_owned(),
        format!(
            "if [ -e {json} ]; then exec caddy run --config {json}; fi; exec caddy run --config {caddyfile}"
        ),
    ]
}

fn caddy_ingress_admin() -> String {
    format!("unix/{INGRESS_RUNTIME_MOUNT}/caddy/admin.sock")
}

/// The `ip:port` token an Ingress Proxy config names one upstream by.
#[must_use]
pub fn ingress_upstream(address: ContainerAddress, port: NonZeroU16) -> String {
    format!("{}:{port}", address.0)
}

/// Invalid wiring for a reserved Ingress door identity.
#[derive(Debug, thiserror::Error)]
#[error("this isn't an Ingress Proxy spec Ployz builds")]
pub struct IngressProxyServiceSpecError;

/// Whether a Machine's Ingress Proxy answers on host ports 80 and 443.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IngressPorts {
    Public,
    Closed,
}

/// Which canonical wiring a reserved Ingress door spec has.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IngressWiring {
    /// A Caddy that publishes the host ports itself, as before the holder existed.
    LegacyProxy,
    /// A Caddy that joins the holder's network and publishes nothing itself.
    JoinedProxy,
    /// The holder that owns the network namespace and, when public, the host ports.
    Holder(IngressPorts),
    /// The Tunnel Origin that owns the connector's network on its own bridge.
    TunnelOrigin,
    /// The Tunnel Connector that joins the Tunnel Origin's network and publishes nothing.
    Tunnel,
}

/// The door a door Container holds for its Server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeldDoor {
    /// The Public Door: host ports 80 and 443 answer here.
    Public,
    /// The holder that keeps the host ports closed, for the Tunnel Door.
    Closed,
    /// The Tunnel Door: a Tunnel Connector.
    Tunnel,
}

impl HeldDoor {
    /// The door a door spec stands for. A Caddy that joins the holder's network and the
    /// Tunnel Origin stand for none, and neither does a spec Ployz doesn't build.
    #[must_use]
    pub fn of_spec(spec: &ResolvedServiceSpec) -> Option<Self> {
        match validate_ingress_service_spec(spec).ok()? {
            IngressWiring::LegacyProxy | IngressWiring::Holder(IngressPorts::Public) => {
                Some(Self::Public)
            }
            IngressWiring::Holder(IngressPorts::Closed) => Some(Self::Closed),
            IngressWiring::Tunnel => Some(Self::Tunnel),
            IngressWiring::JoinedProxy | IngressWiring::TunnelOrigin => None,
        }
    }
}

impl IngressWiring {
    /// The host ports this wiring answers on.
    #[must_use]
    pub fn ports(self) -> IngressPorts {
        match self {
            Self::LegacyProxy | Self::Holder(IngressPorts::Public) => IngressPorts::Public,
            Self::JoinedProxy
            | Self::Holder(IngressPorts::Closed)
            | Self::TunnelOrigin
            | Self::Tunnel => IngressPorts::Closed,
        }
    }
}

/// Build the reserved Caddy that joins the Ingress holder's network.
///
/// The daemon's image pins in `ployzd/src/images.rs` are its only production
/// input. The CLI must not call it.
#[must_use]
pub fn caddy_service_spec(image: &str) -> RequestedServiceSpec {
    let mut spec = legacy_caddy_spec(image.to_owned(), BTreeSet::new());
    spec.container.command = joined_caddy_command();
    spec.container.network = Some(ServiceNetwork::IngressHolder);
    spec.ports = Vec::new();
    spec
}

/// Build the reserved holder that owns the Ingress Proxy's network namespace.
///
/// The daemon's image pins in `ployzd/src/images.rs` are its only production
/// input. The CLI must not call it.
#[must_use]
pub fn holder_service_spec(image: &str, ports: IngressPorts) -> RequestedServiceSpec {
    RequestedServiceSpec {
        name: QualifiedService::system_ingress_holder().name,
        mode: ServiceMode::Global,
        container: holder_container(image.to_owned()),
        placement: Placement::default(),
        regions: BTreeMap::new(),
        rows: Vec::new(),
        preferences: None,
        ports: match ports {
            IngressPorts::Public => caddy_ports(),
            IngressPorts::Closed => Vec::new(),
        },
        mount_graph: ServiceMountGraph::default(),
        pre_deploy: None,
        update: UpdateConfig::default(),
    }
}

fn legacy_caddy_spec(
    image: String,
    constraints: BTreeSet<PlacementConstraint>,
) -> RequestedServiceSpec {
    RequestedServiceSpec {
        name: QualifiedService::system_ingress().name,
        mode: ServiceMode::Global,
        container: caddy_container(image),
        placement: Placement { constraints },
        regions: BTreeMap::new(),
        rows: Vec::new(),
        preferences: None,
        ports: caddy_ports(),
        mount_graph: ServiceMountGraph::parse(caddy_volume_graph(), Default::default())
            .expect("built-in Caddy mounts are valid"),
        pre_deploy: None,
        update: UpdateConfig::default(),
    }
}

/// Every canonical door spec with this spec's image, placement and, for the Tunnel
/// Connector, sealed token, in recognition order.
///
/// Image and placement are free for every family, and the token label for the
/// connector. Every other field is fixed.
fn canonical_doors(
    container: &ServiceContainerSpec,
    constraints: &BTreeSet<PlacementConstraint>,
) -> Vec<(IngressWiring, RequestedServiceSpec)> {
    let image = container.image.as_str();
    let placed = |mut spec: RequestedServiceSpec| {
        spec.placement.constraints.clone_from(constraints);
        spec
    };
    let tunnel = tunnel_sealed_token(&container.labels).map(|token| {
        (
            IngressWiring::Tunnel,
            placed(tunnel_service_spec(image, &token)),
        )
    });
    vec![
        (
            IngressWiring::LegacyProxy,
            legacy_caddy_spec(image.to_owned(), constraints.clone()),
        ),
        (
            IngressWiring::JoinedProxy,
            placed(caddy_service_spec(image)),
        ),
        (
            IngressWiring::Holder(IngressPorts::Public),
            placed(holder_service_spec(image, IngressPorts::Public)),
        ),
        (
            IngressWiring::Holder(IngressPorts::Closed),
            placed(holder_service_spec(image, IngressPorts::Closed)),
        ),
        (
            IngressWiring::TunnelOrigin,
            placed(tunnel_origin_service_spec(image)),
        ),
    ]
    .into_iter()
    .chain(tunnel)
    .collect()
}

/// Recognise a requested spec as one canonical Ingress door wiring.
///
/// # Errors
///
/// Returns [`IngressProxyServiceSpecError`] when the spec matches no canonical wiring.
#[cfg(test)]
pub fn validate_requested_ingress_service_spec(
    spec: &RequestedServiceSpec,
) -> Result<IngressWiring, IngressProxyServiceSpecError> {
    canonical_doors(&spec.container, &spec.placement.constraints)
        .into_iter()
        .find_map(|(wiring, expected)| (expected == *spec).then_some(wiring))
        .ok_or(IngressProxyServiceSpecError)
}

/// Recognise a resolved spec as one canonical Ingress door wiring.
///
/// # Errors
///
/// Returns [`IngressProxyServiceSpecError`] when the spec matches no canonical
/// wiring or sets a health monitor window.
pub fn validate_ingress_service_spec(
    spec: &ResolvedServiceSpec,
) -> Result<IngressWiring, IngressProxyServiceSpecError> {
    if spec.update.monitor_millis.is_some() {
        return Err(IngressProxyServiceSpecError);
    }
    canonical_doors(&spec.container, &spec.placement.constraints)
        .into_iter()
        .find_map(|(wiring, expected)| {
            let expected = expected
                .to_resolved(spec.service_id, spec.update.clone())
                .expect("built-in door mounts are resolved");
            (expected == *spec).then_some(wiring)
        })
        .ok_or(IngressProxyServiceSpecError)
}

fn holder_container(image: String) -> ServiceContainerSpec {
    ServiceContainerSpec {
        command: Vec::new(),
        environment: BTreeMap::new(),
        ..caddy_container(image)
    }
}

pub(crate) fn caddy_container(image: String) -> ServiceContainerSpec {
    ServiceContainerSpec {
        shared_writes: Default::default(),
        image,
        command: caddy_ingress_command(),
        entrypoint: Vec::new(),
        environment: BTreeMap::from([(CADDY_ADMIN_ENV.into(), caddy_ingress_admin().into())]),
        sealed_identity: None,
        labels: Default::default(),
        hostname: None,
        extra_hosts: Vec::new(),
        cap_add: Vec::new(),
        cap_drop: Vec::new(),
        healthcheck: None,
        pull_policy: PullPolicy::Missing,
        init: None,
        user: None,
        working_directory: None,
        tty: false,
        open_stdin: false,
        privileged: false,
        pid_mode: None,
        resources: ContainerResources::default(),
        stop_timeout_secs: None,
        stop_signal: None,
        sysctls: BTreeMap::new(),
        restart: RestartPolicy::default(),
        network: None,
    }
}

fn caddy_ports() -> Vec<PortPublication> {
    let host_port = |port, transport_protocol| PortPublication::Host {
        bind: HostBind::All,
        published_port: NonZeroU16::new(port).expect("Caddy ports are non-zero"),
        container_port: NonZeroU16::new(port).expect("Caddy ports are non-zero"),
        transport_protocol,
    };
    vec![
        host_port(80, TransportProtocol::Tcp),
        host_port(443, TransportProtocol::Tcp),
        host_port(443, TransportProtocol::Udp),
    ]
}

fn caddy_volume_graph() -> ServiceVolumeGraph {
    let data = ServiceVolumeReference::parse("ingress-data").expect("static volume is valid");
    let runtime = ServiceVolumeReference::parse("ingress-runtime").expect("static volume is valid");
    ServiceVolumeGraph::parse(
        vec![
            bind_volume(data.clone(), INGRESS_PROXY_DATA_PATH),
            bind_volume(runtime.clone(), INGRESS_PROXY_RUNTIME_PATH),
        ],
        vec![
            mount(&data, INGRESS_CONFIG_MOUNT),
            mount(&data, INGRESS_DATA_MOUNT),
            mount(&runtime, INGRESS_RUNTIME_MOUNT),
        ],
    )
    .expect("static Caddy Volume graph is valid")
}

fn bind_volume(
    reference: ServiceVolumeReference,
    machine_path: impl Into<String>,
) -> ServiceVolume {
    ServiceVolume {
        reference,
        source: RawVolumeSource::Bind {
            machine_path: MachinePath::parse(machine_path).expect("static data path is valid"),
            create_machine_path: true,
            propagation: None,
            recursive: None,
        }
        .admit()
        .expect("built-in Caddy volume is valid"),
    }
}

fn mount(volume: &ServiceVolumeReference, target: &str) -> ServiceMount {
    ServiceMount {
        volume: volume.clone(),
        target: ContainerPath::parse(target).expect("static mount path is valid"),
        read_only: false,
        no_copy: false,
        subpath: None,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use crate::{
        ConfigSpec, PlacementConstraint, ResolvedUpdateConfig, ServiceConfigGraph, ServiceId,
        ServiceMode, ServiceName, ServiceVolumeGraph, UpdateOrder,
    };

    use super::*;

    #[test]
    fn the_proxy_paths_keep_their_values() {
        assert_eq!(ingress_certs_dir(), "/config/caddy/certs");
        assert_eq!(
            caddy_ingress_command(),
            ["caddy", "run", "-c", "/config/caddy/Caddyfile"]
        );
        assert_eq!(
            joined_caddy_command(),
            [
                "sh",
                "-c",
                "if [ -e /config/caddy/caddy.json ]; then exec caddy run --config /config/caddy/caddy.json; fi; exec caddy run --config /config/caddy/Caddyfile"
            ]
        );
        assert_eq!(caddy_ingress_admin(), "unix//run/ingress/caddy/admin.sock");
        assert_eq!(INGRESS_PROXY_DATA_PATH, "/var/lib/ployz/ingress");
        assert_eq!(INGRESS_PROXY_RUNTIME_PATH, "/run/ployz/ingress");
        assert_eq!(
            crate::TUNNEL_ORIGIN_MACHINE_DIR,
            format!("{INGRESS_PROXY_RUNTIME_PATH}/tunnel"),
            "Caddy reaches the origin socket through its runtime mount"
        );
    }

    fn edge() -> BTreeSet<PlacementConstraint> {
        [PlacementConstraint::parse("node.labels.edge==true").unwrap()].into()
    }

    fn placed(mut spec: RequestedServiceSpec) -> RequestedServiceSpec {
        spec.placement.constraints = edge();
        spec
    }

    fn wiring_of(requested: &RequestedServiceSpec) -> Option<IngressWiring> {
        let wiring = validate_requested_ingress_service_spec(requested).ok();
        for order in [UpdateOrder::StartFirst, UpdateOrder::StopFirst] {
            let resolved = requested
                .to_resolved(
                    ServiceId::random(),
                    ResolvedUpdateConfig {
                        order,
                        monitor_millis: None,
                        snapshot_before_start: Vec::new(),
                    },
                )
                .expect("built-in door mounts are resolved");
            assert_eq!(validate_ingress_service_spec(&resolved).ok(), wiring);
        }
        wiring
    }

    #[test]
    fn each_canonical_door_is_recognised_with_any_image_and_placement() {
        let image = "example.test/ingress:override";
        let cases = [
            (
                legacy_caddy_spec(image.into(), edge()),
                IngressWiring::LegacyProxy,
                IngressPorts::Public,
            ),
            (
                placed(caddy_service_spec(image)),
                IngressWiring::JoinedProxy,
                IngressPorts::Closed,
            ),
            (
                placed(holder_service_spec(image, IngressPorts::Public)),
                IngressWiring::Holder(IngressPorts::Public),
                IngressPorts::Public,
            ),
            (
                holder_service_spec(image, IngressPorts::Closed),
                IngressWiring::Holder(IngressPorts::Closed),
                IngressPorts::Closed,
            ),
            (
                placed(crate::tunnel_origin_service_spec(image)),
                IngressWiring::TunnelOrigin,
                IngressPorts::Closed,
            ),
        ];

        for (spec, wiring, ports) in cases {
            assert_eq!(wiring_of(&spec), Some(wiring));
            assert_eq!(wiring.ports(), ports);
        }
    }

    #[test]
    fn a_door_spec_stands_for_the_door_its_wiring_names() {
        let image = "example.test/ingress:override";
        let token = crate::Ciphertext::from_bytes(vec![7; 48]);
        let cases = [
            (
                legacy_caddy_spec(image.into(), edge()),
                Some(HeldDoor::Public),
            ),
            (placed(caddy_service_spec(image)), None),
            (
                placed(holder_service_spec(image, IngressPorts::Public)),
                Some(HeldDoor::Public),
            ),
            (
                holder_service_spec(image, IngressPorts::Closed),
                Some(HeldDoor::Closed),
            ),
            (placed(crate::tunnel_origin_service_spec(image)), None),
            (
                placed(crate::tunnel_service_spec(image, &token)),
                Some(HeldDoor::Tunnel),
            ),
            (requested_without_a_door(), None),
        ];

        for (spec, door) in cases {
            let resolved = spec
                .to_resolved(ServiceId::random(), ResolvedUpdateConfig::default())
                .expect("built-in door mounts are resolved");
            assert_eq!(HeldDoor::of_spec(&resolved), door, "{}", spec.name);
        }
    }

    fn requested_without_a_door() -> RequestedServiceSpec {
        let mut spec = holder_service_spec("example.test/ingress:1", IngressPorts::Public);
        spec.container.command = vec!["sleep".into()];
        spec
    }

    #[test]
    fn caddy_and_holder_split_the_legacy_wiring() {
        let legacy = legacy_caddy_spec("caddy:test".into(), BTreeSet::new());
        let joined = caddy_service_spec("caddy:test");
        let holder = holder_service_spec("pause:test", IngressPorts::Public);

        assert_eq!(
            joined.container.network,
            Some(ServiceNetwork::IngressHolder)
        );
        assert!(joined.ports.is_empty());
        assert!(joined.container.environment.contains_key(CADDY_ADMIN_ENV));
        assert_eq!(holder.ports, legacy.ports);
        assert_eq!(holder.container.network, None);
        assert!(holder.container.command.is_empty());
        assert!(holder.container.entrypoint.is_empty());
        assert!(holder.container.environment.is_empty());
        assert!(holder.volume_graph().volumes().is_empty());
        assert_eq!(holder.container.pull_policy, PullPolicy::Missing);
        assert!(
            holder_service_spec("pause:test", IngressPorts::Closed)
                .ports
                .is_empty()
        );
    }

    #[test]
    fn a_door_with_mixed_wiring_is_refused() {
        let mut publishing_joined = caddy_service_spec("caddy:test");
        publishing_joined.ports = caddy_ports();
        let mut commanded_holder = holder_service_spec("pause:test", IngressPorts::Public);
        commanded_holder.container.command = vec!["sh".into()];
        let mut holder_named_caddy = holder_service_spec("pause:test", IngressPorts::Public);
        holder_named_caddy.name = QualifiedService::system_ingress().name;
        let mut caddy_named_holder = caddy_service_spec("caddy:test");
        caddy_named_holder.name = QualifiedService::system_ingress_holder().name;

        for malformed in [
            publishing_joined,
            commanded_holder,
            holder_named_caddy,
            caddy_named_holder,
        ] {
            assert_eq!(wiring_of(&malformed), None);
        }
    }

    #[test]
    fn validators_reject_noncanonical_whole_spec_fields() {
        let requested = legacy_caddy_spec("caddy:test".into(), Default::default());

        let mut wrong_mode = requested.clone();
        wrong_mode.mode = ServiceMode::Replicated {
            replicas: NonZeroU32::new(1).unwrap(),
        };
        let mut wrong_entrypoint = requested.clone();
        wrong_entrypoint.container.entrypoint.push("proxy".into());
        let mut wrong_name = requested.clone();
        wrong_name.name = ServiceName::parse("proxy").unwrap();
        let mut wrong_environment = requested.clone();
        wrong_environment
            .container
            .environment
            .insert("UNEXPECTED".into(), "1".into());
        let mut wrong_ports = requested.clone();
        wrong_ports.ports.pop();
        let mut wrong_volume_graph = requested.clone();
        wrong_volume_graph
            .set_volume_graph(ServiceVolumeGraph::default())
            .unwrap();
        let mut wrong_config_graph = requested.clone();
        wrong_config_graph
            .set_config_graph(
                ServiceConfigGraph::parse(
                    vec![ConfigSpec {
                        name: "unexpected".into(),
                        content: Vec::new(),
                    }],
                    Vec::new(),
                )
                .unwrap(),
            )
            .unwrap();
        let mut wrong_requested_update = requested.clone();
        wrong_requested_update.update.order = Some(UpdateOrder::StopFirst);
        let mut unrecognized_network = requested.clone();
        unrecognized_network.container.network = Some(ServiceNetwork::Unrecognized);

        for malformed in [
            wrong_mode,
            wrong_entrypoint,
            wrong_name,
            wrong_environment,
            wrong_ports,
            wrong_volume_graph,
            wrong_config_graph,
            wrong_requested_update,
            unrecognized_network,
        ] {
            assert!(validate_requested_ingress_service_spec(&malformed).is_err());
        }

        for door in [
            requested,
            caddy_service_spec("caddy:test"),
            holder_service_spec("pause:test", IngressPorts::Public),
        ] {
            let mut monitored = door
                .to_resolved(ServiceId::random(), ResolvedUpdateConfig::default())
                .expect("built-in door mounts are resolved");
            monitored.update.monitor_millis = Some(1);
            assert!(validate_ingress_service_spec(&monitored).is_err());
        }
    }
}
