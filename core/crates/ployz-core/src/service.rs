use std::{collections::BTreeMap, fmt};
use ts_rs::TS;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    Container, ContainerId, ContainerObservation, ContainerRef, DeploymentLogId, HookContainer,
    PartialResult, QualifiedService, ResolvedServiceSpec, ServiceContainer, ServiceId, ServiceMode,
    ServiceSelector,
};

mod eligibility;
pub mod reach;
mod serving;

pub use eligibility::{
    ServicePlacementEligibility, ServicePlacementIneligibleReason, ServicePlacementUnknownReason,
    requested_placement_eligibility, resolved_placement_eligibility, storage_placement_eligibility,
};
pub use serving::{
    ProxyRoutes, ServingContainer, SlotOccupancy, carried_in_view, proxy_routes,
    publishes_hostname_anywhere, reachable_routes, serving_containers, signed_view,
};

/// One observer-derived grouping. Every container keeps its own historical spec.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceObservation {
    pub identity: QualifiedService,
    pub service_id: ServiceId,
    #[serde(default)]
    pub containers: Vec<ServiceContainer>,
    #[serde(default)]
    pub hook_containers: Vec<HookContainer>,
}

impl ServiceObservation {
    /// True when this Service's logical name equals `selector`.
    #[must_use]
    pub fn has_name(&self, selector: &str) -> bool {
        self.identity.name.as_str() == selector
    }

    #[must_use]
    pub fn key(&self) -> crate::ServiceKey {
        crate::ServiceKey::new(self.identity.namespace.clone(), self.service_id)
    }

    /// True when any copy of this Service serves, under whatever name.
    #[must_use]
    pub fn serves(&self) -> bool {
        self.containers
            .iter()
            .any(|container| serving(container.as_observation()))
    }

    /// True when a copy of this Service that serves carries `name`: In, or from before
    /// rotation, and running. A Pending, Out, stopped or hook copy routes nothing, so it
    /// holds no name.
    #[must_use]
    pub fn holds_name(&self, name: &crate::ServiceName) -> bool {
        self.containers.iter().any(|container| {
            let observation = container.as_observation();
            observation.service_name() == name && serving(observation)
        })
    }

    /// Every role-proven member of this Service.
    pub fn members(&self) -> impl Iterator<Item = ContainerRef<'_>> {
        self.containers
            .iter()
            .map(ContainerRef::Service)
            .chain(self.hook_containers.iter().map(ContainerRef::Hook))
    }

    /// Resolved Service Spec carried by the newest observed Container when it is Global.
    ///
    /// The spec retains that Container's provenance; selecting it does not
    /// create canonical Service intent.
    #[must_use]
    pub fn observed_global_slot_spec(&self) -> Option<&ResolvedServiceSpec> {
        let spec = &self.newest_container()?.as_observation().resolved_spec;
        (spec.mode == ServiceMode::Global).then_some(spec)
    }

    /// Observer-derived Global identity and newest Resolved Service Spec.
    #[must_use]
    pub fn observed_global_slot(&self) -> Option<ObservedGlobalSlotSpec> {
        let source = self.newest_container()?.as_observation();
        let spec = &source.resolved_spec;
        if spec.mode != ServiceMode::Global {
            return None;
        }
        Some(ObservedGlobalSlotSpec {
            identity: QualifiedService::new(self.identity.namespace.clone(), spec.name.clone()),
            resolved_spec: spec.clone(),
            source: source.container_id,
            source_deploy: source.deploy_label(),
        })
    }

    /// The newest Service Container, the one whose spec stands for the Service.
    #[must_use]
    pub fn newest_container(&self) -> Option<&ServiceContainer> {
        self.containers
            .iter()
            .max_by_key(|container| container.as_observation().recency_key())
    }

    /// Service Containers for Start and Restart; both roles for Stop and Remove.
    pub fn containers_for(
        &self,
        action: ContainerAction,
    ) -> impl Iterator<Item = ContainerRef<'_>> {
        let hooks = match action {
            ContainerAction::Start | ContainerAction::Restart => &[][..],
            ContainerAction::Stop | ContainerAction::Remove => self.hook_containers.as_slice(),
        };
        self.containers
            .iter()
            .map(ContainerRef::Service)
            .chain(hooks.iter().map(ContainerRef::Hook))
    }
}

/// Observer-derived identity and Global spec that cannot be desynchronized.
#[derive(Clone, Debug, PartialEq)]
pub struct ObservedGlobalSlotSpec {
    identity: QualifiedService,
    resolved_spec: ResolvedServiceSpec,
    source: ContainerId,
    source_deploy: Option<DeploymentLogId>,
}

impl ObservedGlobalSlotSpec {
    /// The Container whose spec this is, and the deploy its label names.
    #[must_use]
    pub fn provenance(&self) -> (ContainerId, Option<&DeploymentLogId>) {
        (self.source, self.source_deploy.as_ref())
    }

    /// Qualified identity of the observed Global Service.
    #[must_use]
    pub fn identity(&self) -> &QualifiedService {
        &self.identity
    }

    /// Resolved spec carried by the newest observer-visible Service Container.
    #[must_use]
    pub fn resolved_spec(&self) -> &ResolvedServiceSpec {
        &self.resolved_spec
    }

    /// Split this observed slot into its still-matched identity and spec.
    #[must_use]
    pub fn into_parts(self) -> (QualifiedService, ResolvedServiceSpec) {
        (self.identity, self.resolved_spec)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Remove,
}

impl fmt::Display for ContainerAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Remove => "remove",
        })
    }
}

/// Entry-relative Live Observations: the container PartialResult.
/// Service grouping is derived on demand; there is no completeness flag.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LiveServices<E> {
    pub containers: PartialResult<Vec<ContainerObservation>, E>,
}

impl<E> LiveServices<E> {
    /// Observer-derived Service groupings from successful container observations.
    #[must_use]
    pub fn services(&self) -> Vec<ServiceObservation> {
        derive_services(
            self.containers
                .successes
                .iter()
                .flat_map(|success| success.value.iter().cloned()),
        )
    }
}

#[must_use]
pub fn derive_live_services<E>(
    containers: PartialResult<Vec<ContainerObservation>, E>,
) -> LiveServices<E> {
    LiveServices { containers }
}

/// Group `containers` by the Service ID each carries, so two Services that share a name
/// stay two. A group takes the name its newest member carries, so a rename keeps one
/// Service.
#[must_use]
pub fn derive_services(
    containers: impl IntoIterator<Item = ContainerObservation>,
) -> Vec<ServiceObservation> {
    let mut services = BTreeMap::<(crate::Namespace, ServiceId), ServiceObservation>::new();
    for observation in containers {
        let service = services
            .entry((observation.namespace.clone(), observation.service_id()))
            .or_insert_with(|| ServiceObservation {
                identity: observation.identity(),
                service_id: observation.service_id(),
                containers: Vec::new(),
                hook_containers: Vec::new(),
            });
        match Container::from(observation) {
            Container::Service(container) => service.containers.push(container),
            Container::Hook(container) => service.hook_containers.push(container),
        }
    }
    let mut services = services
        .into_values()
        .map(|mut service| {
            if let Some(newest) = crate::newest(service.members().map(ContainerRef::as_observation))
            {
                service.identity = newest.identity();
            }
            service
        })
        .collect::<Vec<_>>();
    services.sort_by(|left, right| {
        (&left.identity, left.service_id).cmp(&(&right.identity, right.service_id))
    });
    services
}

/// The Service a Deploy of `name` updates among `services`, all in one Namespace: the one
/// whose serving copies hold the name. Only a Service with no serving copy under any name,
/// one that only stopped, answers through its other copies, and of those the one whose
/// newest copy under that name is newest. A Service serving under another name never
/// answers for a leftover that carries this one.
///
/// # Errors
///
/// Returns both Service IDs when copies of two serve the name.
pub fn service_for_name<'a>(
    services: &'a [ServiceObservation],
    name: &crate::ServiceName,
) -> Result<Option<&'a ServiceObservation>, (ServiceId, ServiceId)> {
    let mut serving = services.iter().filter(|service| service.holds_name(name));
    match (serving.next(), serving.next()) {
        (Some(first), Some(second)) => return Err((first.service_id, second.service_id)),
        (Some(only), None) => return Ok(Some(only)),
        (None, _) => {}
    }
    Ok(services
        .iter()
        .filter(|service| !service.serves())
        .filter_map(|service| {
            service
                .containers
                .iter()
                .map(ServiceContainer::as_observation)
                .filter(|copy| copy.service_name() == name)
                .map(ContainerObservation::recency_key)
                .max()
                .map(|newest| (newest, service))
        })
        .max_by_key(|(newest, _)| *newest)
        .map(|(_, service)| service))
}

/// A copy that routes: In, or from before rotation, and running.
fn serving(observation: &ContainerObservation) -> bool {
    observation.runtime.may_serve()
        && matches!(observation.rotation, None | Some(crate::CopyRotation::In))
}

/// Role-proven Service Containers from mixed wire observations. Hook Containers are dropped.
#[must_use]
pub fn service_containers(
    observations: impl IntoIterator<Item = ContainerObservation>,
) -> Vec<ServiceContainer> {
    observations
        .into_iter()
        .filter_map(|observation| match Container::from(observation) {
            Container::Service(container) => Some(container),
            Container::Hook(_) => None,
        })
        .collect()
}

#[derive(Clone, Debug, Eq, Error, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "error")]
pub enum ServiceSelectorError {
    // The name the person typed, not the runtime Namespace the CLI scoped it to.
    #[error("No running Service \"{}\"; ployz ps lists what's running", .selector.as_str().rsplit('/').next().unwrap_or_default().escape_debug())]
    NotFound { selector: ServiceSelector },
    #[error(
        "Service Name \"{selector}\" matches multiple Services: {}",
        slash_list(.matches, .service_ids)
    )]
    NameAmbiguity {
        selector: ServiceSelector,
        matches: Vec<QualifiedService>,
        /// Each match's Service ID, in the order of `matches`.
        #[serde(default)]
        service_ids: Vec<ServiceId>,
    },
}

/// The matches by name, each with its Service ID when another match shares its name.
fn slash_list(matches: &[QualifiedService], service_ids: &[ServiceId]) -> String {
    matches
        .iter()
        .enumerate()
        .map(|(index, identity)| {
            let shared = matches.iter().filter(|other| *other == identity).count() > 1;
            match service_ids.get(index) {
                Some(id) if shared => format!("{identity} ({id})"),
                _ => identity.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Resolve a Service by exact Service ID, then unique Qualified Service, then unique
/// Service Name.
///
/// # Errors
///
/// Returns [`ServiceSelectorError::NotFound`] when no Service matches, or
/// [`ServiceSelectorError::NameAmbiguity`] when a name matches more than one Service.
pub fn select_service<'a>(
    services: &'a [ServiceObservation],
    selector: &ServiceSelector,
) -> Result<&'a ServiceObservation, ServiceSelectorError> {
    if let Ok(service_id) = ServiceId::parse(selector.as_str())
        && let Some(service) = services
            .iter()
            .find(|service| service.service_id == service_id)
    {
        return Ok(service);
    }
    let qualified = QualifiedService::parse(selector.as_str()).ok();
    let mut matches = services
        .iter()
        .filter(|service| match &qualified {
            Some(identity) => service.identity == *identity,
            None => service.has_name(selector.as_str()),
        })
        .collect::<Vec<_>>();
    matches.sort_by(|left, right| {
        (&left.identity, left.service_id).cmp(&(&right.identity, right.service_id))
    });
    match matches.as_slice() {
        [] => Err(ServiceSelectorError::NotFound {
            selector: selector.clone(),
        }),
        [service] => Ok(service),
        _ => Err(ServiceSelectorError::NameAmbiguity {
            selector: selector.clone(),
            matches: matches
                .iter()
                .map(|service| service.identity.clone())
                .collect(),
            service_ids: matches.iter().map(|service| service.service_id).collect(),
        }),
    }
}

#[cfg(test)]
mod grouping_tests;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use crate::{
        ContainerId, ContainerKind, ContainerObservation, ContainerRef,
        ContainerRuntimeObservation, MachineFailure, MachineId, MachineSuccess, Namespace,
        PartialResult, QualifiedService, ResolvedServiceSpec, RpcError, RpcErrorCode,
        ServiceContainer, ServiceId, ServiceName, ServiceSelector,
    };

    #[test]
    fn mixed_wire_observations_convert_to_service_containers_without_hooks() {
        let service_id = ServiceId::parse("a".repeat(32)).unwrap();
        let regular = observation(
            '1',
            &service_id,
            "api",
            ContainerKind::ServiceContainer,
            "v1",
        );
        let hook = observation(
            '2',
            &service_id,
            "api",
            ContainerKind::PreDeployHook,
            "hook",
        );

        let containers = super::service_containers([regular.clone(), hook]);

        assert_eq!(
            containers
                .iter()
                .map(ServiceContainer::as_observation)
                .collect::<Vec<_>>(),
            vec![&regular]
        );
    }

    #[test]
    fn services_are_derived_in_one_pass_without_losing_history_or_hooks() {
        let service_id = ServiceId::parse("a".repeat(32)).unwrap();
        let regular = observation(
            '1',
            &service_id,
            "api",
            ContainerKind::ServiceContainer,
            "v1",
        );
        let changed = observation(
            '2',
            &service_id,
            "api",
            ContainerKind::ServiceContainer,
            "v2",
        );
        let hook = observation(
            '3',
            &service_id,
            "api",
            ContainerKind::PreDeployHook,
            "hook",
        );
        let hook_only_id = ServiceId::parse("b".repeat(32)).unwrap();
        let hook_only = observation(
            '4',
            &hook_only_id,
            "worker",
            ContainerKind::PreDeployHook,
            "hook-only",
        );

        let services = super::derive_services([regular, changed, hook, hook_only]);

        assert_eq!(services.len(), 2);
        let service = services
            .iter()
            .find(|service| service.service_id == service_id)
            .unwrap();
        assert_eq!(service.containers.len(), 2);
        assert_eq!(service.hook_containers.len(), 1);
        assert_ne!(
            service
                .containers
                .first()
                .unwrap()
                .as_observation()
                .resolved_spec,
            service
                .containers
                .get(1)
                .unwrap()
                .as_observation()
                .resolved_spec
        );
        let hook_only = services
            .iter()
            .find(|service| service.service_id == hook_only_id)
            .unwrap();
        assert!(hook_only.containers.is_empty());
        assert_eq!(hook_only.hook_containers.len(), 1);
    }

    #[test]
    fn the_newest_container_breaks_a_creation_tie_by_container_id() {
        let created = |id: char, created_at: i64, image: &str| {
            let mut observed = observation(
                id,
                &ServiceId::parse("a".repeat(32)).unwrap(),
                "api",
                ContainerKind::ServiceContainer,
                image,
            );
            observed
                .try_update(|parts| {
                    parts.created_at_unix_nanos = created_at;
                    parts.resolved_spec.mode = crate::ServiceMode::Global;
                })
                .unwrap();
            observed
        };

        for order in [['5', '7', '9'], ['9', '7', '5'], ['7', '9', '5']] {
            let containers = order.map(|id| match id {
                '5' => created('5', 8, "lower-id"),
                '7' => created('7', 8, "tie"),
                _ => created('9', 3, "older"),
            });
            let services = super::derive_services(containers);
            let [service] = services.as_slice() else {
                panic!("one Service ID is one Service");
            };
            let slot = service.observed_global_slot().unwrap();
            assert_eq!(slot.source, ContainerId::parse("7".repeat(64)).unwrap());
            assert_eq!(slot.resolved_spec().container.image, "tie");
        }
    }

    #[test]
    fn service_selectors_resolve_qualified_names_and_unique_short_names() {
        let staging_id = ServiceId::parse("a".repeat(32)).unwrap();
        let prod_id = ServiceId::parse("b".repeat(32)).unwrap();
        let collision_id = ServiceId::parse("c".repeat(32)).unwrap();
        let unique_id = ServiceId::parse("d".repeat(32)).unwrap();
        let leftover_id = ServiceId::parse("e".repeat(32)).unwrap();
        let services = super::derive_services([
            in_namespace(
                observation(
                    '1',
                    &staging_id,
                    "web",
                    ContainerKind::ServiceContainer,
                    "v1",
                ),
                "shop-staging",
            ),
            in_namespace(
                observation('2', &prod_id, "web", ContainerKind::ServiceContainer, "v2"),
                "shop-prod",
            ),
            observation(
                '3',
                &collision_id,
                staging_id.as_str(),
                ContainerKind::ServiceContainer,
                "collision",
            ),
            observation(
                '4',
                &unique_id,
                "unique",
                ContainerKind::ServiceContainer,
                "unique",
            ),
            in_namespace(
                observation(
                    '5',
                    &leftover_id,
                    "web",
                    ContainerKind::ServiceContainer,
                    "old",
                ),
                "shop-staging",
            ),
        ]);

        assert_eq!(
            services.len(),
            5,
            "a leftover under another Service ID stays its own"
        );
        let staging_web = QualifiedService::parse("shop-staging/web").unwrap();
        assert!(matches!(
            super::select_service(
                &services,
                &ServiceSelector::parse("shop-staging/web").unwrap()
            ),
            Err(super::ServiceSelectorError::NameAmbiguity { .. })
        ));
        for id in [&staging_id, &leftover_id] {
            let selected = super::select_service(&services, &ServiceSelector::from(id)).unwrap();
            assert_eq!(selected.identity, staging_web);
            assert_eq!(selected.service_id, *id);
        }
        assert_eq!(
            super::select_service(&services, &ServiceSelector::parse("unique").unwrap())
                .unwrap()
                .service_id,
            unique_id
        );
        assert!(matches!(
            super::select_service(&services, &ServiceSelector::parse("missing").unwrap()),
            Err(super::ServiceSelectorError::NotFound { selector })
                if selector.as_str() == "missing"
        ));
        assert!(matches!(
            super::select_service(&services, &ServiceSelector::parse("shop-prod/missing").unwrap()),
            Err(super::ServiceSelectorError::NotFound { selector })
                if selector.as_str() == "shop-prod/missing"
        ));
        let error = super::select_service(&services, &ServiceSelector::parse("web").unwrap())
            .expect_err("short name web is ambiguous");
        assert_eq!(
            error.to_string(),
            format!(
                "Service Name \"web\" matches multiple Services: shop-prod/web, shop-staging/web ({staging_id}), shop-staging/web ({leftover_id})"
            )
        );
        assert!(matches!(
            error,
            super::ServiceSelectorError::NameAmbiguity { selector, matches, .. }
                if selector.as_str() == "web"
                    && matches
                        == [
                            QualifiedService::parse("shop-prod/web").unwrap(),
                            staging_web.clone(),
                            staging_web,
                        ]
        ));
        assert!(ServiceSelector::parse("").is_err());
        assert!(ServiceSelector::parse("SHOP/web").is_err());
        assert!(ServiceSelector::parse("shop/web/extra").is_err());
    }

    #[test]
    fn partial_live_results_keep_every_machine_outcome_and_only_derive_successes() {
        let service_id = ServiceId::parse("a".repeat(32)).unwrap();
        let success_id = MachineId::parse("1".repeat(32)).unwrap();
        let failed_id = MachineId::parse("2".repeat(32)).unwrap();
        let omitted_id = MachineId::parse("3".repeat(32)).unwrap();
        let partial = PartialResult {
            successes: vec![MachineSuccess {
                machine_id: success_id,
                value: vec![observation(
                    '1',
                    &service_id,
                    "api",
                    ContainerKind::ServiceContainer,
                    "v1",
                )],
            }],
            failures: vec![MachineFailure {
                machine_id: failed_id,
                error: RpcError::new(RpcErrorCode::Unavailable, "offline"),
            }],
            omissions: vec![omitted_id],
        };

        let live = super::derive_live_services(partial);
        let services = live.services();

        assert_eq!(services.len(), 1);
        assert_eq!(
            services
                .first()
                .unwrap()
                .containers
                .first()
                .unwrap()
                .as_observation()
                .machine_id,
            success_id
        );
        assert_eq!(
            live.containers.failures.first().unwrap().machine_id,
            failed_id
        );
        assert_eq!(live.containers.omissions, vec![omitted_id]);
    }

    #[test]
    fn mutating_containers_updates_derived_services() {
        let service_id = ServiceId::parse("a".repeat(32)).unwrap();
        let first = observation(
            '1',
            &service_id,
            "api",
            ContainerKind::ServiceContainer,
            "v1",
        );
        let second = observation(
            '2',
            &service_id,
            "api",
            ContainerKind::ServiceContainer,
            "v2",
        );
        let mut live = super::derive_live_services::<()>(PartialResult {
            successes: vec![MachineSuccess {
                machine_id: first.machine_id,
                value: vec![first.clone()],
            }],
            failures: Vec::new(),
            omissions: Vec::new(),
        });

        assert_eq!(live.services().len(), 1);
        assert_eq!(live.services().first().unwrap().containers.len(), 1);

        live.containers
            .successes
            .first_mut()
            .unwrap()
            .value
            .push(second.clone());

        let services = live.services();
        assert_eq!(services.len(), 1);
        assert_eq!(services.first().unwrap().containers.len(), 2);
        assert_eq!(
            services
                .first()
                .unwrap()
                .containers
                .get(1)
                .unwrap()
                .as_observation()
                .container_id,
            second.container_id
        );

        live.containers.successes.clear();
        assert!(live.services().is_empty());
    }

    #[test]
    fn live_services_json_has_no_completeness_flag_when_every_target_succeeds() {
        let service_id = ServiceId::parse("a".repeat(32)).unwrap();
        let live = super::derive_live_services::<()>(PartialResult {
            successes: vec![MachineSuccess {
                machine_id: MachineId::parse("1".repeat(32)).unwrap(),
                value: vec![observation(
                    '1',
                    &service_id,
                    "api",
                    ContainerKind::ServiceContainer,
                    "v1",
                )],
            }],
            failures: Vec::new(),
            omissions: Vec::new(),
        });

        assert!(live.containers.all_targets_succeeded());
        let json = serde_json::to_value(&live).unwrap();
        assert_eq!(json.get("complete"), None);
        assert_eq!(json.get("services"), None);
    }

    #[test]
    fn derived_service_observations_reject_cross_role_collections() {
        let service_id = ServiceId::parse("a".repeat(32)).unwrap();
        let regular = observation(
            '1',
            &service_id,
            "api",
            ContainerKind::ServiceContainer,
            "v1",
        );
        let hook = observation(
            '2',
            &service_id,
            "api",
            ContainerKind::PreDeployHook,
            "hook",
        );

        assert!(
            serde_json::from_value::<super::ServiceObservation>(json!({
                "service_id": service_id,
                "containers": [hook],
                "hook_containers": []
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<super::ServiceObservation>(json!({
                "service_id": service_id,
                "containers": [],
                "hook_containers": [regular]
            }))
            .is_err()
        );

        let derived = super::derive_services([regular, hook]).pop().unwrap();
        let inspected = serde_json::to_value(&derived).unwrap();
        assert_eq!(inspected.get("service_id"), Some(&json!(service_id)));
        assert_eq!(inspected.get("identity"), Some(&json!("app/api")));
        assert_eq!(
            inspected.pointer("/containers/0/kind"),
            Some(&json!("service_container"))
        );
        assert_eq!(
            inspected.pointer("/hook_containers/0/kind"),
            Some(&json!("pre_deploy_hook"))
        );
        for pointer in [
            "/containers/0/container_id",
            "/containers/0/display_name",
            "/containers/0/machine_id",
            "/containers/0/resolved_spec/service_id",
            "/containers/0/resolved_spec/name",
            "/containers/0/runtime",
            "/containers/0/resolved_spec",
            "/hook_containers/0/container_id",
            "/hook_containers/0/kind",
            "/hook_containers/0/resolved_spec",
        ] {
            assert!(
                inspected.pointer(pointer).is_some(),
                "inspect JSON missing {pointer}"
            );
        }
        assert_eq!(
            serde_json::from_value::<super::ServiceObservation>(inspected).unwrap(),
            derived
        );
    }

    #[test]
    fn derived_service_observation_rejects_name_without_namespace_identity() {
        let service_id = ServiceId::parse("a".repeat(32)).unwrap();
        let derived = super::derive_services([observation(
            '1',
            &service_id,
            "api",
            ContainerKind::ServiceContainer,
            "v1",
        )])
        .pop()
        .unwrap();
        let mut json = serde_json::to_value(&derived).unwrap();
        let object = json
            .as_object_mut()
            .expect("Service observation serializes as an object");
        object.remove("identity");
        object.insert("name".into(), json!("api"));
        assert!(serde_json::from_value::<super::ServiceObservation>(json).is_err());
    }

    #[test]
    fn start_excludes_hooks_while_stop_and_remove_include_them() {
        let service_id = ServiceId::parse("a".repeat(32)).unwrap();
        let service = super::derive_services([
            observation(
                '1',
                &service_id,
                "api",
                ContainerKind::ServiceContainer,
                "v1",
            ),
            observation(
                '2',
                &service_id,
                "api",
                ContainerKind::PreDeployHook,
                "hook",
            ),
        ])
        .pop()
        .unwrap();

        let start = service
            .containers_for(super::ContainerAction::Start)
            .collect::<Vec<_>>();
        assert_eq!(
            start,
            service
                .containers
                .iter()
                .map(ContainerRef::Service)
                .collect::<Vec<_>>()
        );
        let stop = service
            .containers_for(super::ContainerAction::Stop)
            .collect::<Vec<_>>();
        let both = service.members().collect::<Vec<_>>();
        assert_eq!(stop, both);
        assert!(matches!(stop.first(), Some(ContainerRef::Service(_))));
        assert!(matches!(stop.get(1), Some(ContainerRef::Hook(_))));
        assert_eq!(
            service
                .containers_for(super::ContainerAction::Remove)
                .collect::<Vec<_>>(),
            both
        );

        let changed = PartialResult {
            successes: vec![MachineSuccess {
                machine_id: MachineId::parse("1".repeat(32)).unwrap(),
                value: ContainerId::parse("1".repeat(64)).unwrap(),
            }],
            failures: vec![MachineFailure {
                machine_id: MachineId::parse("2".repeat(32)).unwrap(),
                error: RpcError::new(RpcErrorCode::Unavailable, "partitioned"),
            }],
            omissions: Vec::new(),
        };
        assert!(!changed.all_targets_succeeded());
    }

    pub(super) fn observation(
        id: char,
        service_id: &ServiceId,
        name: &str,
        kind: ContainerKind,
        image: &str,
    ) -> ContainerObservation {
        let service_name = ServiceName::parse(name).unwrap();
        let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
            "service_id": service_id,
            "name": service_name,
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": image, "pull_policy": "missing" }
        }))
        .unwrap();
        ContainerObservation::try_from(crate::ContainerObservationParts {
            rotation: None,
            r#gen: None,
            container_id: ContainerId::parse(id.to_string().repeat(64)).unwrap(),
            display_name: format!("{name}-{id}"),
            created_at_unix_nanos: 0,
            machine_id: MachineId::parse(id.to_string().repeat(32)).unwrap(),
            namespace: Namespace::parse("app").unwrap(),
            kind,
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

    fn in_namespace(
        mut observation: ContainerObservation,
        namespace: &str,
    ) -> ContainerObservation {
        observation
            .try_update(|parts| parts.namespace = Namespace::parse(namespace).unwrap())
            .unwrap();
        observation
    }
}
