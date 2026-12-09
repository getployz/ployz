use std::{collections::BTreeSet, net::Ipv4Addr, num::NonZeroU16, time::Duration};

use ployz_core::{
    ContainerAddress, ContainerObservation, IngressLogin, MachineId, PortPublication, ReservedKind,
};
use tokio_util::sync::CancellationToken;

use super::firewall::Installed;
use crate::corrosion::{ChangeWatch, Debounce, ReplicatedStore, Wake, WatchPolicy};

/// The container ports that send who signed in as a header, which only the Ingress Proxies
/// may reach, since anything else could send that header itself.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LoginFence {
    /// Every Server's Ingress Proxy address on its ployz bridge.
    pub proxies: BTreeSet<Ipv4Addr>,
    /// Container ports on this Server.
    pub fenced: BTreeSet<(Ipv4Addr, NonZeroU16)>,
}

impl LoginFence {
    pub(crate) fn derive<'a>(
        machine: &MachineId,
        observations: impl IntoIterator<Item = &'a ContainerObservation>,
    ) -> Self {
        let mut fence = Self::default();
        for observation in observations {
            let Some(ContainerAddress(address)) = observation.address else {
                continue;
            };
            if matches!(
                observation.identity().reserved(),
                Some(ReservedKind::Holder | ReservedKind::Caddy)
            ) {
                if !observation.runtime.at_rest() {
                    fence.proxies.insert(address);
                }
                continue;
            }
            if observation.machine_id != *machine {
                continue;
            }
            for port in &observation.resolved_spec.ports {
                if let PortPublication::Ingress {
                    container_port,
                    login:
                        Some(IngressLogin {
                            user_header: Some(_),
                            ..
                        }),
                    ..
                } = port
                {
                    fence.fenced.insert((address, *container_port));
                }
            }
        }
        fence
    }
}

/// Keep `firewall`'s login fence matching the Containers in the store until `stop`.
pub(crate) async fn keep_login_fence(
    firewall: Installed,
    replicated: ReplicatedStore,
    machine: MachineId,
    stop: CancellationToken,
) {
    let subscribing = replicated.clone();
    let mut changes = ChangeWatch::new(
        "login fence",
        move || {
            let replicated = subscribing.clone();
            async move { Ok(vec![replicated.subscribe_container_changes().await?]) }
        },
        WatchPolicy {
            debounce: Some(Debounce {
                quiet: Duration::from_millis(50),
                limit: Duration::from_secs(2),
                settle_snapshots: true,
            }),
            refresh: Duration::from_secs(5),
            retry: Duration::from_secs(1),
        },
        stop,
    );
    loop {
        if changes.next().await == Wake::Shutdown {
            return;
        }
        let containers = match replicated.containers().await {
            Ok(containers) => containers,
            Err(error) => {
                eprintln!(
                    "failed to read the Containers the login fence covers: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                continue;
            }
        };
        let fence = LoginFence::derive(&machine, &containers.observations);
        match tokio::task::spawn_blocking(move || firewall.write_login(fence)).await {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => return,
            Ok(Err(error)) => eprintln!(
                "failed to update the login fence: {error}",
                error = ployz_core::error_chain::inline(&error),
            ),
            Err(error) => eprintln!("failed to update the login fence: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ployz_core::{
        ContainerId, ContainerKind, ContainerObservationParts, ContainerRuntimeObservation,
        HealthObservation, HttpProtocol, IngressHost, Namespace, QualifiedService, ServiceId,
        ServiceName, UserHeader,
    };
    use serde_json::json;

    use super::*;

    fn container(
        suffix: u8,
        machine_id: MachineId,
        service: QualifiedService,
        address: [u8; 4],
        ports: Vec<PortPublication>,
    ) -> ContainerObservation {
        ContainerObservation::try_from(ContainerObservationParts {
            rotation: None,
            r#gen: None,
            container_id: ContainerId::parse(format!("{suffix:x}").repeat(64)).unwrap(),
            display_name: format!("{}-{suffix}", service.name),
            created_at_unix_nanos: 0,
            machine_id,
            namespace: service.namespace.clone(),
            kind: ContainerKind::ServiceContainer,
            runtime: ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            },
            effective_healthcheck: None,
            resolved_spec: serde_json::from_value(json!({
                "service_id": ServiceId::parse(format!("{suffix:x}").repeat(32)).unwrap(),
                "name": service.name,
                "mode": { "mode": "replicated", "replicas": 1 },
                "container": { "image": "example.test/image", "pull_policy": "missing" },
                "ports": ports,
            }))
            .unwrap(),
            address: Some(ContainerAddress(address.into())),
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

    fn ingress(port: u16, user_header: Option<&str>) -> PortPublication {
        PortPublication::Ingress {
            hostname: IngressHost::parse(format!("app{port}.example.com")).unwrap(),
            load_balancer_port: 443.try_into().unwrap(),
            container_port: port.try_into().unwrap(),
            http_protocol: HttpProtocol::Https,
            login: Some(
                IngressLogin::new(
                    Vec::new(),
                    Vec::new(),
                    user_header.map(|header| UserHeader::parse(header).unwrap()),
                )
                .unwrap(),
            ),
        }
    }

    #[test]
    fn only_ports_here_that_send_who_signed_in_are_fenced_and_only_running_proxies_reach_them() {
        let here = MachineId::random();
        let there = MachineId::random();
        let app = |name: &str| {
            QualifiedService::new(
                Namespace::parse("app").unwrap(),
                ServiceName::parse(name).unwrap(),
            )
        };
        let containers = [
            container(
                1,
                here,
                app("grafana"),
                [10, 210, 1, 7],
                vec![ingress(3000, Some("X-WEBAUTH-USER")), ingress(3001, None)],
            ),
            container(
                2,
                there,
                app("grafana"),
                [10, 210, 2, 7],
                vec![ingress(3000, Some("X-WEBAUTH-USER"))],
            ),
            container(
                3,
                here,
                QualifiedService::system_ingress_holder(),
                [10, 210, 1, 2],
                Vec::new(),
            ),
            container(
                4,
                there,
                QualifiedService::system_ingress(),
                [10, 210, 2, 2],
                Vec::new(),
            ),
            container(
                5,
                here,
                QualifiedService::system_tailscale(),
                [10, 210, 1, 3],
                Vec::new(),
            ),
            {
                let mut stopped = container(
                    6,
                    here,
                    QualifiedService::system_ingress(),
                    [10, 210, 1, 4],
                    Vec::new(),
                );
                stopped
                    .try_update(|parts| {
                        parts.runtime = ContainerRuntimeObservation::Exited { code: 0 };
                    })
                    .unwrap();
                stopped
            },
        ];
        assert_eq!(
            LoginFence::derive(&here, &containers),
            LoginFence {
                proxies: BTreeSet::from([[10, 210, 1, 2].into(), [10, 210, 2, 2].into()]),
                fenced: BTreeSet::from([([10, 210, 1, 7].into(), 3000.try_into().unwrap())]),
            }
        );
    }
}
