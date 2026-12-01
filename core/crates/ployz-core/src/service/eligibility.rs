//! Shared placement and storage eligibility policy for Services on Machines.

use std::{collections::BTreeMap, num::NonZeroU32};

use crate::{
    Machine, MachineStorageObservation, Placement, Pool, Region, ReplicaRowSpec,
    RequestedServiceSpec, ResolvedServiceSpec, ServiceVolumeGraph, machine_matches_placement,
};

/// Whether one Machine can host a Service under current placement and storage evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServicePlacementEligibility {
    /// Placement matches and every mounted storage requirement is known to be supported.
    Eligible,
    /// The Machine is known not to satisfy one Service requirement.
    Ineligible(ServicePlacementIneligibleReason),
    /// Placement matches, but required storage capability could not be observed.
    Unknown(ServicePlacementUnknownReason),
}

/// Why a Machine is known not to be eligible for a Service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServicePlacementIneligibleReason {
    /// The Machine does not match the Service's placement selectors.
    PlacementMismatch,
    /// The Machine does not accept this kind of new work.
    WorkNotAccepted,
    /// The Machine is known not to support mounted Provisioned Volumes.
    ProvisionedStorageUnsupported,
}

/// Why a Machine's eligibility for a Service cannot be determined.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServicePlacementUnknownReason {
    /// Mounted Provisioned Volumes require storage evidence that is unavailable.
    MissingStorageEvidence,
}

impl RequestedServiceSpec {
    /// Assess role admission for this spec under its qualified identity.
    ///
    /// Identity alone decides the role gate. The two Ingress door identities
    /// need `accepts_ingress` whatever their shape, because the daemon is what
    /// admits or refuses the shape.
    #[must_use]
    pub fn placement_eligibility_in_namespace(
        &self,
        namespace: &crate::Namespace,
        machine: &Machine,
        storage: Option<&MachineStorageObservation>,
    ) -> ServicePlacementEligibility {
        if preview_elsewhere(namespace, machine) {
            return ServicePlacementEligibility::Ineligible(
                ServicePlacementIneligibleReason::PlacementMismatch,
            );
        }
        let gate = RoleGate::of(&crate::QualifiedService::new(
            namespace.clone(),
            self.name.clone(),
        ));
        placement_eligibility(
            Where {
                placement: &self.placement,
                regions: &self.regions,
                rows: &self.rows,
                skips_pools: skips_pools(&self.mode, namespace),
            },
            self.volume_graph(),
            machine,
            storage,
            gate,
        )
    }
}

impl ResolvedServiceSpec {
    /// Assess role admission for this spec under its qualified identity.
    ///
    /// Identity alone decides the role gate. The two Ingress door identities
    /// need `accepts_ingress` whatever their shape, because the daemon is what
    /// admits or refuses the shape.
    #[must_use]
    pub fn placement_eligibility_in_namespace(
        &self,
        namespace: &crate::Namespace,
        machine: &Machine,
        storage: Option<&MachineStorageObservation>,
    ) -> ServicePlacementEligibility {
        if preview_elsewhere(namespace, machine) {
            return ServicePlacementEligibility::Ineligible(
                ServicePlacementIneligibleReason::PlacementMismatch,
            );
        }
        let gate = RoleGate::of(&crate::QualifiedService::new(
            namespace.clone(),
            self.name.clone(),
        ));
        placement_eligibility(
            Where {
                placement: &self.placement,
                regions: &self.regions,
                rows: &self.rows,
                skips_pools: skips_pools(&self.mode, namespace),
            },
            self.volume_graph(),
            machine,
            storage,
            gate,
        )
    }
}

impl crate::ServiceStorageSpec {
    /// Recheck storage requirements and selectors on the preparing Machine.
    #[must_use]
    pub fn placement_eligibility(
        &self,
        machine: &Machine,
        storage: Option<&MachineStorageObservation>,
    ) -> ServicePlacementEligibility {
        placement_eligibility(
            Where {
                placement: &self.placement,
                regions: &BTreeMap::new(),
                rows: &[],
                skips_pools: false,
            },
            self.volume_graph(),
            machine,
            storage,
            RoleGate::Services,
        )
    }
}

/// Whether `namespace` is a preview homed on another Server than `machine`: the Namespace
/// fixes the one Server that runs it, so it is placed nowhere else.
fn preview_elsewhere(namespace: &crate::Namespace, machine: &Machine) -> bool {
    crate::PreviewNamespace::of(namespace).is_some_and(|preview| !preview.homed_on(&machine.id))
}

/// The role a Machine needs for work, decided by the work's identity alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RoleGate {
    /// Any Service: the Machine accepts services.
    Services,
    /// The reserved Ingress doors: the Machine accepts ingress.
    Ingress,
    /// The reserved Private Access router: every Machine, whatever its roles.
    Router,
}

impl RoleGate {
    fn of(identity: &crate::QualifiedService) -> Self {
        if identity.is_ingress_door() {
            Self::Ingress
        } else if identity.is_private_access_router() {
            Self::Router
        } else {
            Self::Services
        }
    }

    fn admits(self, machine: &Machine) -> bool {
        match self {
            Self::Services => machine.accepts_services,
            Self::Ingress => machine.accepts_ingress,
            Self::Router => true,
        }
    }
}

/// Which Servers a spec may run on, beside its storage and role.
struct Where<'a> {
    placement: &'a Placement,
    regions: &'a BTreeMap<Region, NonZeroU32>,
    rows: &'a [ReplicaRowSpec],
    /// Whether a pooled Server is left out unless a row names its pool.
    skips_pools: bool,
}

/// A pooled Server takes only the copies a row naming its pool places there. That holds
/// for a user's replicated Service alone: a Global Service, Ployz's own Services and
/// builds run on every Server they did before.
fn skips_pools(mode: &crate::ServiceMode, namespace: &crate::Namespace) -> bool {
    matches!(mode, crate::ServiceMode::Replicated { .. }) && !namespace.is_system()
}

/// Membership Observation is intentionally a consumer concern. Provisioned
/// maxima are enforced ceilings and are not compared with current free bytes.
#[must_use]
fn placement_eligibility(
    at: Where<'_>,
    volumes: &ServiceVolumeGraph,
    machine: &Machine,
    storage: Option<&MachineStorageObservation>,
    gate: RoleGate,
) -> ServicePlacementEligibility {
    let in_its_rows = if at.rows.is_empty() {
        (at.regions.is_empty() || at.regions.contains_key(&Region::of(machine)))
            && !(at.skips_pools && Pool::of(machine).is_some())
    } else {
        at.rows.iter().any(|row| row.admits(machine))
    };
    if !in_its_rows || !machine_matches_placement(machine, at.placement) {
        return ServicePlacementEligibility::Ineligible(
            ServicePlacementIneligibleReason::PlacementMismatch,
        );
    }
    if !gate.admits(machine) {
        return ServicePlacementEligibility::Ineligible(
            ServicePlacementIneligibleReason::WorkNotAccepted,
        );
    }
    if !volumes.has_mounted_provisioned_volume() {
        return ServicePlacementEligibility::Eligible;
    }
    match storage {
        Some(MachineStorageObservation::Ready | MachineStorageObservation::Pool { .. }) => {
            ServicePlacementEligibility::Eligible
        }
        Some(MachineStorageObservation::Stateless) => ServicePlacementEligibility::Ineligible(
            ServicePlacementIneligibleReason::ProvisionedStorageUnsupported,
        ),
        None => ServicePlacementEligibility::Unknown(
            ServicePlacementUnknownReason::MissingStorageEvidence,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        num::{NonZeroU32, NonZeroU64},
    };

    use serde_json::json;

    use crate::{
        ContainerPath, DockerVolumeName, Machine, MachineId, MachineName,
        MachineStorageObservation, Placement, ProvisionedVolumeMaximumBytes, RequestedServiceSpec,
        ResolvedUpdateConfig, ServiceId, ServiceMode, ServiceMount, ServiceVolume,
        ServiceVolumeGraph, ServiceVolumeReference, VolumeSource, WireGuardPublicKey,
    };

    use super::{
        ServicePlacementEligibility, ServicePlacementIneligibleReason,
        ServicePlacementUnknownReason,
    };

    #[test]
    fn whole_specs_assess_placement_and_only_mounted_provisioned_storage() {
        let machine = machine("storage");
        let namespace = crate::Namespace::parse("shop").unwrap();
        let other = Placement {
            constraints: [crate::PlacementConstraint::parse("node.id==other").unwrap()].into(),
        };
        let provisioned = volume_graph(
            crate::RawVolumeSource::Provisioned {
                name: DockerVolumeName::parse("data").unwrap(),
                maximum_bytes: ProvisionedVolumeMaximumBytes::new(NonZeroU64::new(100).unwrap()),
                labels: BTreeMap::new(),
                birth: None,
            }
            .admit()
            .expect("valid volume declaration"),
            true,
        );
        assert!(
            crate::ServiceStorageSpec::try_from(&requested(
                Placement::default(),
                provisioned.clone()
            ))
            .is_err()
        );
        let unused_provisioned = volume_graph(
            crate::RawVolumeSource::Provisioned {
                name: DockerVolumeName::parse("unused").unwrap(),
                maximum_bytes: ProvisionedVolumeMaximumBytes::new(NonZeroU64::new(100).unwrap()),
                labels: BTreeMap::new(),
                birth: None,
            }
            .admit()
            .expect("valid volume declaration"),
            false,
        );
        let external = volume_graph(
            crate::RawVolumeSource::External {
                name: DockerVolumeName::parse("external").unwrap(),
            }
            .admit()
            .expect("valid volume declaration"),
            true,
        );
        let pool = MachineStorageObservation::Pool {
            size_bytes: NonZeroU64::new(10).unwrap(),
            used_bytes: 9,
            free_bytes: 1,
        };
        let cases = [
            (
                requested(other, provisioned.clone()),
                Some(MachineStorageObservation::Ready),
                ServicePlacementEligibility::Ineligible(
                    ServicePlacementIneligibleReason::PlacementMismatch,
                ),
            ),
            (
                requested(Placement::default(), ServiceVolumeGraph::default()),
                None,
                ServicePlacementEligibility::Eligible,
            ),
            (
                requested(Placement::default(), provisioned.clone()),
                Some(MachineStorageObservation::Ready),
                ServicePlacementEligibility::Eligible,
            ),
            (
                requested(Placement::default(), provisioned.clone()),
                Some(pool),
                ServicePlacementEligibility::Eligible,
            ),
            (
                requested(Placement::default(), provisioned.clone()),
                Some(MachineStorageObservation::Stateless),
                ServicePlacementEligibility::Ineligible(
                    ServicePlacementIneligibleReason::ProvisionedStorageUnsupported,
                ),
            ),
            (
                requested(Placement::default(), provisioned),
                None,
                ServicePlacementEligibility::Unknown(
                    ServicePlacementUnknownReason::MissingStorageEvidence,
                ),
            ),
            (
                requested(Placement::default(), unused_provisioned),
                None,
                ServicePlacementEligibility::Eligible,
            ),
            (
                requested(Placement::default(), external),
                None,
                ServicePlacementEligibility::Eligible,
            ),
        ];

        for (mut requested, storage, expected) in cases {
            requested
                .set_volume_graph(
                    requested
                        .volume_graph()
                        .clone()
                        .scope_to_namespace(&namespace)
                        .unwrap(),
                )
                .unwrap();
            let storage_spec = crate::ServiceStorageSpec::try_from(&requested).unwrap();
            let mut wire = serde_json::to_value(&storage_spec).unwrap();
            assert_eq!(
                serde_json::from_value::<crate::ServiceStorageSpec>(wire.clone()).unwrap(),
                storage_spec
            );
            if let Some(volume) = wire
                .get_mut("volumes")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|volume| {
                    matches!(
                        volume.get("source").unwrap().get("kind").unwrap().as_str(),
                        Some("ordinary" | "provisioned")
                    )
                })
            {
                volume
                    .get_mut("source")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("scope");
                assert!(serde_json::from_value::<crate::ServiceStorageSpec>(wire).is_err());
            }

            assert_eq!(
                storage_spec.placement_eligibility(&machine, storage.as_ref()),
                expected
            );
            assert_eq!(
                requested.placement_eligibility_in_namespace(
                    &namespace,
                    &machine,
                    storage.as_ref()
                ),
                expected
            );
            let resolved = requested
                .to_resolved(ServiceId::random(), ResolvedUpdateConfig::default())
                .expect("volume graph is scoped");
            assert_eq!(
                resolved.placement_eligibility_in_namespace(&namespace, &machine, storage.as_ref()),
                expected
            );
            assert_eq!(crate::ServiceStorageSpec::from(&resolved), storage_spec);
        }
    }

    /// A preview's Namespace names the one Server it runs on, so a Deploy places it
    /// there and on no other Server, which would refuse it.
    #[test]
    fn a_preview_is_placed_only_on_its_home() {
        let home = machine("home");
        let mut other = machine("other");
        other.id = MachineId::parse("2".repeat(32)).unwrap();
        let rule = crate::authority::RuleId::from_bytes([7; 16]);
        let preview = crate::PreviewNamespace::mint(&rule, &home.id, [1; 4]);
        let spec = requested(Placement::default(), ServiceVolumeGraph::default());
        let resolved = spec
            .to_resolved(ServiceId::random(), ResolvedUpdateConfig::default())
            .unwrap();
        let elsewhere = ServicePlacementEligibility::Ineligible(
            ServicePlacementIneligibleReason::PlacementMismatch,
        );
        for (machine, expected) in [
            (&home, ServicePlacementEligibility::Eligible),
            (&other, elsewhere),
        ] {
            let namespace = preview.namespace();
            assert_eq!(
                spec.placement_eligibility_in_namespace(namespace, machine, None),
                expected
            );
            assert_eq!(
                resolved.placement_eligibility_in_namespace(namespace, machine, None),
                expected
            );
        }
        let ordinary = crate::Namespace::parse("shop").unwrap();
        assert_eq!(
            spec.placement_eligibility_in_namespace(&ordinary, &other, None),
            ServicePlacementEligibility::Eligible
        );
    }

    #[test]
    fn role_admission_follows_the_door_identities_whatever_the_shape() {
        let mut machine = machine("edge");
        machine.accepts_services = false;
        machine.accepts_ingress = true;
        let reserved = crate::Namespace::system();
        let app = crate::Namespace::parse("app").unwrap();
        let denied = ServicePlacementEligibility::Ineligible(
            ServicePlacementIneligibleReason::WorkNotAccepted,
        );
        let at = |name: &str| {
            let mut spec = requested(Placement::default(), ServiceVolumeGraph::default());
            spec.name = crate::ServiceName::parse(name).unwrap();
            spec
        };

        for door in ["ingress", "ingress-holder"] {
            let noncanonical = at(door);
            let resolved = noncanonical
                .to_resolved(ServiceId::random(), ResolvedUpdateConfig::default())
                .unwrap();
            assert_eq!(
                noncanonical.placement_eligibility_in_namespace(&reserved, &machine, None),
                ServicePlacementEligibility::Eligible,
                "{door} is gated on accepts_ingress",
            );
            assert_eq!(
                resolved.placement_eligibility_in_namespace(&reserved, &machine, None),
                ServicePlacementEligibility::Eligible,
                "{door} is gated on accepts_ingress",
            );
            assert_eq!(
                noncanonical.placement_eligibility_in_namespace(&app, &machine, None),
                denied,
                "{door} outside ployz-system is an ordinary Service",
            );
        }
        let ordinary = at("metrics");
        assert_eq!(
            ordinary.placement_eligibility_in_namespace(&reserved, &machine, None),
            denied
        );

        machine.accepts_ingress = false;
        machine.accepts_services = true;
        for door in ["ingress", "ingress-holder"] {
            assert_eq!(
                at(door).placement_eligibility_in_namespace(&reserved, &machine, None),
                denied,
                "{door} needs accepts_ingress",
            );
        }
        assert_eq!(
            ordinary.placement_eligibility_in_namespace(&reserved, &machine, None),
            ServicePlacementEligibility::Eligible
        );
    }

    #[test]
    fn the_private_access_router_is_eligible_on_every_machine_whatever_its_roles() {
        let reserved = crate::Namespace::system();
        let app = crate::Namespace::parse("app").unwrap();
        let mut router = requested(Placement::default(), ServiceVolumeGraph::default());
        router.name = crate::QualifiedService::system_tailscale().name;
        let denied = ServicePlacementEligibility::Ineligible(
            ServicePlacementIneligibleReason::WorkNotAccepted,
        );
        for (services, ingress) in [(false, true), (true, false), (false, false), (true, true)] {
            let mut machine = machine("edge");
            machine.accepts_services = services;
            machine.accepts_ingress = ingress;
            assert_eq!(
                router.placement_eligibility_in_namespace(&reserved, &machine, None),
                ServicePlacementEligibility::Eligible,
                "services={services} ingress={ingress}",
            );
            assert_eq!(
                router.placement_eligibility_in_namespace(&app, &machine, None),
                if services {
                    ServicePlacementEligibility::Eligible
                } else {
                    denied
                },
                "outside ployz-system it is an ordinary Service",
            );
        }
    }

    #[test]
    fn replicas_by_region_run_only_on_servers_in_those_regions() {
        let namespace = crate::Namespace::parse("shop").unwrap();
        let mut spec = requested(Placement::default(), ServiceVolumeGraph::default());
        spec.regions = [(crate::Region::parse("fsn").unwrap(), NonZeroU32::MIN)].into();
        let resolved = spec
            .to_resolved(ServiceId::random(), ResolvedUpdateConfig::default())
            .unwrap();
        let mut machine = machine("edge");
        for (region, expected) in [(None, false), (Some("syd"), false), (Some("fsn"), true)] {
            machine.labels = region
                .map(|region| ("region".parse().unwrap(), region.parse().unwrap()))
                .into_iter()
                .collect();
            for eligibility in [
                spec.placement_eligibility_in_namespace(&namespace, &machine, None),
                resolved.placement_eligibility_in_namespace(&namespace, &machine, None),
            ] {
                assert_eq!(
                    eligibility == ServicePlacementEligibility::Eligible,
                    expected,
                    "{region:?}"
                );
            }
        }
    }

    fn machine(name: &str) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse("1".repeat(32)).unwrap(),
            name: MachineName::parse(name).unwrap(),
            subnet: "10.210.1.0/24".parse().unwrap(),
            public_key: WireGuardPublicKey([1; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    fn volume_graph(source: VolumeSource, mounted: bool) -> ServiceVolumeGraph {
        let reference = ServiceVolumeReference::parse("volume").unwrap();
        ServiceVolumeGraph::parse(
            vec![ServiceVolume {
                reference: reference.clone(),
                source,
            }],
            mounted
                .then(|| ServiceMount {
                    volume: reference,
                    target: ContainerPath::parse("/data").unwrap(),
                    read_only: false,
                    no_copy: false,
                    subpath: None,
                })
                .into_iter()
                .collect(),
        )
        .unwrap()
    }

    fn requested(placement: Placement, volume_graph: ServiceVolumeGraph) -> RequestedServiceSpec {
        let mode = serde_json::to_value(ServiceMode::Global).unwrap();
        let mut spec: RequestedServiceSpec = serde_json::from_value(json!({
            "name": "api",
            "mode": mode,
            "container": { "image": "alpine:3.23.3", "pull_policy": "missing" }
        }))
        .unwrap();
        spec.placement = placement;
        spec.set_volume_graph(volume_graph).unwrap();
        spec
    }
}
