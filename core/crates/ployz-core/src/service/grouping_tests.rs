use std::collections::BTreeMap;

use serde_json::json;

use crate::*;

fn observation(kind: ContainerKind) -> ContainerObservation {
    let (id, image) = match kind {
        ContainerKind::ServiceContainer => ('1', "api"),
        ContainerKind::PreDeployHook => ('2', "hook"),
    };
    let service_id = ServiceId::parse("a".repeat(32)).unwrap();
    let service_name = ServiceName::parse("api").unwrap();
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
        display_name: format!("api-{id}"),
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

#[test]
fn wire_identity_and_grouping_come_from_each_retained_spec() {
    let mut old = observation(ContainerKind::ServiceContainer);
    old.try_update(|parts| {
        parts.runtime = ContainerRuntimeObservation::Unknown {
            raw: json!({"state": "future"}),
        };
        parts.resolved_spec.mode = crate::ServiceMode::Global;
    })
    .unwrap();
    let mut newer = old.clone();
    newer
        .try_update(|parts| {
            parts.container_id = ContainerId::parse("3".repeat(64)).unwrap();
            parts.created_at_unix_nanos = 1;
            parts.resolved_spec.container.image = "api:new".into();
            parts.resolved_spec.service_id = ServiceId::parse("b".repeat(32)).unwrap();
        })
        .unwrap();
    let wire = serde_json::to_value(&newer).unwrap();
    assert!(wire.get("service_name").is_none());
    assert!(wire.get("service_id").is_none());
    assert_eq!(
        serde_json::from_value::<ContainerObservation>(wire).unwrap(),
        newer
    );
    let mut hook = observation(ContainerKind::PreDeployHook);
    hook.try_update(|parts| {
        parts
            .labels
            .insert("ployz.service.hook".into(), "future-hook".into());
    })
    .unwrap();
    let grouped = crate::derive_services([old, newer, hook]);
    assert_eq!(grouped.len(), 1);
    let group = grouped.first().unwrap();
    assert_eq!(group.identity.to_string(), "app/api");
    assert_eq!(group.containers.len(), 2);
    assert_eq!(group.hook_containers.len(), 1);
    let slot = group.observed_global_slot().unwrap();
    assert_eq!(slot.identity().to_string(), "app/api");
    assert_eq!(slot.resolved_spec().container.image, "api:new");
}
