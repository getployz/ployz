//! Authored document admission and compilation contracts.

use ployz_core::config::{
    EnvironmentNodeType, PUBLIC_DOMAIN_KEY, ReviewNodeIdentity, SavedVariableValue,
    ServiceManagedHostname, ServiceRoute, compile_environment_intent, is_reserved_variable,
    parse_environment_intent, provides_built_in, provides_public_domain, public_domain,
};
use serde_json::json;

fn intent() -> serde_json::Value {
    json!({"version":1,"environmentSlug":"production","services":[{
        "id":"00000000-0000-4000-8000-000000000002","lineageId":"00000000-0000-4000-8000-000000000003","slug":"web",
        "config":{"version":2,"privateDns":"web","source":{"type":"image","version":1,"image":"nginx","credentials":{"type":"none"}},"preDeployCommand":null,"startCommand":null,"healthcheck":{"type":"none"},"restartPolicy":"unless-stopped"},
        "variables":[{"id":"00000000-0000-4000-8000-000000000004","key":"HOST","description":null,"exported":true,"valueFingerprint":"plain","value":{"kind":"literal","value":"db"}}],
        "volumeAttachments":[{"volumeResourceId":"00000000-0000-4000-8000-000000000006","mountPath":"/data"}]}],
        "volumes":[{"resourceId":"00000000-0000-4000-8000-000000000006","resourceLineageId":"00000000-0000-4000-8000-000000000007","name":"Data","storage":{"kind":"provisioned","maximumBytes":5000000000_i64}}]})
}

#[test]
fn authored_service_variables_compile_with_volume_mounts() {
    let compiled = serde_json::to_value(compile_environment_intent(
        "00000000-0000-4000-8000-000000000001",
        parse_environment_intent(intent()).unwrap(),
    ))
    .unwrap();
    assert_eq!(
        compiled
            .get("variableProducers")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|producer| producer.get("key").and_then(|value| value.as_str()) == Some("PORT"))
            .unwrap()
            .pointer("/value/value")
            .unwrap(),
        "8080"
    );
    assert_eq!(
        compiled
            .pointer("/nodeSnapshots")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        compiled
            .pointer("/nodeSnapshots/0/config/env/HOST/value")
            .unwrap(),
        "db"
    );
    assert_eq!(
        compiled
            .pointer("/nodeSnapshots/0/config/mounts/0/volumeName")
            .unwrap(),
        "Data"
    );
    assert_eq!(
        compiled.pointer("/nodeSnapshots/1/config/storage").unwrap(),
        &json!({"kind":"provisioned","maximumBytes":5000000000_i64})
    );
}

#[test]
fn saved_volumes_require_an_explicit_valid_storage_choice() {
    for storage in [
        json!({"kind":"provisioned","maximumBytes":0}),
        json!({"kind":"docker","maximumBytes":5}),
    ] {
        let mut value = intent();
        *value.pointer_mut("/volumes/0/storage").unwrap() = storage;
        assert!(parse_environment_intent(value).is_err());
    }
    let mut value = intent();
    value
        .pointer_mut("/volumes/0")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("storage");
    assert!(parse_environment_intent(value).is_err());
}

#[test]
fn authored_documents_reject_derived_service_fields() {
    let mut value = intent();
    value
        .pointer_mut("/services/0/config")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("env".to_owned(), json!({}));
    assert!(parse_environment_intent(value).is_err());
}

#[test]
fn a_document_from_before_configs_writes_the_same_bytes_as_one_with_empty_configs() {
    let canonical = serde_json::to_vec(&parse_environment_intent(intent()).unwrap()).unwrap();
    let text = String::from_utf8(canonical.clone()).unwrap();
    assert!(
        !text.contains("configs") && !text.contains("configAttachments"),
        "{text}"
    );
    let reparsed = parse_environment_intent(serde_json::from_slice(&canonical).unwrap()).unwrap();
    assert_eq!(serde_json::to_vec(&reparsed).unwrap(), canonical);

    let mut empty = intent();
    empty
        .as_object_mut()
        .unwrap()
        .insert("configs".into(), json!([]));
    empty
        .pointer_mut("/services/0")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("configAttachments".into(), json!([]));
    let written = serde_json::to_vec(&parse_environment_intent(empty).unwrap()).unwrap();
    assert_eq!(written, canonical);
}

#[test]
fn an_environment_with_no_region_writes_the_bytes_it_did_before_regions() {
    use sha2::Digest as _;
    let canonical = serde_json::to_vec(&parse_environment_intent(intent()).unwrap()).unwrap();
    // What the commit before regions (58aabf9f17) wrote for this document.
    let hash: String = sha2::Sha256::digest(&canonical)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        hash,
        "e3ca60a65290d5072d80eb1f643aab4ccb66a0b680e2a3f6a52c4bbf1c07614f"
    );

    let mut unset = intent();
    unset
        .as_object_mut()
        .unwrap()
        .insert("region".into(), json!(null));
    let written = serde_json::to_vec(&parse_environment_intent(unset).unwrap()).unwrap();
    assert_eq!(written, canonical);

    let mut set = intent();
    set.as_object_mut()
        .unwrap()
        .insert("region".into(), json!("FSN"));
    let written = serde_json::to_value(parse_environment_intent(set).unwrap()).unwrap();
    assert_eq!(written.get("region"), Some(&json!("fsn")));
}

fn with_config(files: serde_json::Value, mounts: serde_json::Value) -> serde_json::Value {
    let mut value = intent();
    value.as_object_mut().unwrap().insert(
        "configs".into(),
        json!([{"resourceId":"00000000-0000-4000-8000-000000000008","resourceLineageId":"00000000-0000-4000-8000-000000000009","name":"sentry","files":files}]),
    );
    value
        .pointer_mut("/services/0")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("configAttachments".into(), mounts);
    value
}

fn file(content: serde_json::Value) -> serde_json::Value {
    json!({"content":content,"mode":"0444","uid":0,"gid":0})
}

fn mount(dir: &str) -> serde_json::Value {
    json!([{"configResourceId":"00000000-0000-4000-8000-000000000008","mountDir":dir}])
}

#[test]
fn configs_compile_with_references_kept_by_service_lineage() {
    let reference = json!([{"kind":"text","value":"host: "},
        {"kind":"ref","owner":{"scope":"service","lineageId":"00000000-0000-4000-8000-000000000003"},"key":"HOST"}]);
    let value = with_config(
        json!({"config.yml":file(reference.clone()),".htpasswd":file(json!([])),"conf.d/a.xml":file(json!([]))}),
        mount("/etc/sentry"),
    );
    let compiled = serde_json::to_value(compile_environment_intent(
        "e",
        parse_environment_intent(value).unwrap(),
    ))
    .unwrap();
    let at = |path: &str| {
        compiled
            .pointer(&format!("/nodeSnapshots/2{path}"))
            .unwrap()
    };
    assert_eq!(at("/nodeType"), "config");
    assert_eq!(at("/config/name"), "sentry");
    assert_eq!(at("/config/files/config.yml/content"), &reference);
    assert_eq!(at("/config/files/config.yml/mode"), "0444");
}

#[test]
fn configs_refuse_bare_references_and_colliding_mounts() {
    let bare = json!([{"kind":"ref","owner":{"scope":"self"},"key":"HOST"}]);
    let error =
        parse_environment_intent(with_config(json!({"a":file(bare)}), json!([]))).unwrap_err();
    assert_eq!(error.path, "configs.files.content");

    let error = parse_environment_intent(with_config(json!({"a":file(json!([]))}), mount("/data")))
        .unwrap_err();
    assert_eq!(error.path, "mountPath");
    for alias in ["/data/", "/etc//a", "/etc/./a", "/etc/x/../a", "/"] {
        let error =
            parse_environment_intent(with_config(json!({"a":file(json!([]))}), mount(alias)))
                .unwrap_err();
        assert_eq!(error.path, "configAttachments.mountDir", "{alias}");
    }

    let mut value = with_config(json!({"a":file(json!([]))}), json!([]));
    let configs = value.get_mut("configs").unwrap().as_array_mut().unwrap();
    configs.push(json!({"resourceId":"00000000-0000-4000-8000-000000000010","resourceLineageId":"00000000-0000-4000-8000-000000000011","name":"other","files":{"b":file(json!([]))}}));
    *value.pointer_mut("/services/0/configAttachments").unwrap() = json!([
        {"configResourceId":"00000000-0000-4000-8000-000000000008","mountDir":"/etc"},
        {"configResourceId":"00000000-0000-4000-8000-000000000010","mountDir":"/etc/a"}]);
    let error = parse_environment_intent(value.clone()).unwrap_err();
    assert_eq!(error.path, "configAttachments.mountDir");
    *value
        .pointer_mut("/services/0/configAttachments/1/mountDir")
        .unwrap() = json!("/etc/x");
    parse_environment_intent(value).unwrap();

    for (volume, refused) in [
        ("/etc/a", true),
        ("/etc/a/", true),
        ("/etc/a/b", true),
        ("/etc//a", true),
        ("/etc/./a", true),
        ("/etc/x/../a", true),
        ("//etc/.", true),
        ("/etc/b", false),
    ] {
        let mut value = with_config(json!({"a":file(json!([]))}), mount("/etc"));
        *value
            .pointer_mut("/services/0/volumeAttachments/0/mountPath")
            .unwrap() = json!(volume);
        match parse_environment_intent(value) {
            Err(error) => assert!(refused && error.path == "mountPath", "{volume}: {error:?}"),
            Ok(_) => assert!(!refused, "{volume} mounted over a Config file"),
        }
    }

    for mode in ["1755", "4444", "0800", "x"] {
        let mut value = with_config(json!({"a":file(json!([]))}), json!([]));
        *value.pointer_mut("/configs/0/files/a/mode").unwrap() = json!(mode);
        assert!(parse_environment_intent(value).is_err(), "{mode}");
    }
}

#[test]
fn a_volume_and_a_config_sharing_a_directory_are_refused_with_one_text() {
    for (volume, config) in [
        ("/data", "/data"),
        ("/data/", "/data"),
        ("/x/../data", "/data"),
    ] {
        let mut value = with_config(json!({"a":file(json!([]))}), mount(config));
        *value
            .pointer_mut("/services/0/volumeAttachments/0/mountPath")
            .unwrap() = json!(volume);
        let error = parse_environment_intent(value).unwrap_err();
        assert_eq!(error.path, "mountPath", "{volume}");
        assert_eq!(
            error.message, "A Volume and a Config share one directory",
            "{volume}"
        );
    }
}

#[test]
fn a_stored_service_slug_that_is_not_a_service_name_still_decodes() {
    for slug in ["Web", "web_app", "web-", &"a".repeat(64)] {
        let mut value = intent();
        *value.pointer_mut("/services/0/slug").unwrap() = json!(slug);
        let parsed = parse_environment_intent(value).unwrap();
        assert_eq!(parsed.services.first().unwrap().slug, slug);
    }
}

#[test]
fn a_saved_document_names_its_nodes_and_joins_an_attachment_to_its_resource() {
    let mut saved = parse_environment_intent(intent()).unwrap();
    let nodes: Vec<_> = saved
        .nodes()
        .map(|node| (node.kind, node.lineage, node.name))
        .collect();
    assert_eq!(
        nodes,
        [
            (
                EnvironmentNodeType::Service,
                "00000000-0000-4000-8000-000000000003",
                "web"
            ),
            (
                EnvironmentNodeType::Volume,
                "00000000-0000-4000-8000-000000000007",
                "Data"
            ),
        ]
    );
    let data = saved.node_by_lineage("00000000-0000-4000-8000-000000000007");
    assert_eq!(data.unwrap().id, "00000000-0000-4000-8000-000000000006");
    let identity = ReviewNodeIdentity {
        node_type: EnvironmentNodeType::Volume,
        id: "00000000-0000-4000-8000-000000000006".to_owned(),
    };
    assert_eq!(saved.node_by_identity(&identity).unwrap().name, "Data");

    let service = saved.services.first().unwrap();
    let mount = service.volume_attachments.first().unwrap();
    assert_eq!(saved.volume_of(mount).unwrap().name, "Data");
    let variable = service.variables.first().unwrap();
    assert_eq!(
        service.variable_like("elsewhere", "HOST").unwrap().id,
        variable.id
    );
    assert_eq!(
        service
            .variable_like_key_first(&variable.id, "OTHER")
            .unwrap()
            .key,
        "HOST"
    );
    assert!(service.variable_like("elsewhere", "OTHER").is_none());

    let detached = saved.detach_resource(EnvironmentNodeType::Volume, &identity.id);
    assert_eq!(
        detached.into_iter().collect::<Vec<_>>(),
        ["00000000-0000-4000-8000-000000000003"]
    );
    assert!(
        saved
            .services
            .first()
            .unwrap()
            .volume_attachments
            .is_empty()
    );
    assert!(
        saved
            .detach_resource(EnvironmentNodeType::Volume, &identity.id)
            .is_empty()
    );
}

#[test]
fn public_domain_availability_and_producer_follow_routes() {
    assert!(is_reserved_variable(PUBLIC_DOMAIN_KEY));
    assert!(!is_reserved_variable("PORT"));

    let mut saved = parse_environment_intent(intent()).unwrap();
    let private_service = saved.services.first().unwrap();
    assert!(!provides_public_domain(private_service));
    assert!(!provides_built_in(private_service, PUBLIC_DOMAIN_KEY));
    assert_eq!(public_domain(private_service), None);
    let compiled_private = compile_environment_intent("env-1", saved.clone());
    assert!(
        !compiled_private
            .variable_producers
            .iter()
            .any(|producer| producer.key == PUBLIC_DOMAIN_KEY)
    );

    // Unexpanded generated domain counts as public for validation, without leaking a placeholder producer.
    saved
        .services
        .first_mut()
        .unwrap()
        .config
        .managed_hostnames
        .push(ServiceManagedHostname {
            prefix: "web".into(),
            target_port: None,
            login: None,
        });
    let unexpanded_service = saved.services.first().unwrap();
    assert!(provides_public_domain(unexpanded_service));
    assert!(provides_built_in(unexpanded_service, PUBLIC_DOMAIN_KEY));
    assert_eq!(public_domain(unexpanded_service), None);
    let compiled_unexpanded = compile_environment_intent("env-1", saved.clone());
    assert!(
        !compiled_unexpanded
            .variable_producers
            .iter()
            .any(|producer| producer.key == PUBLIC_DOMAIN_KEY)
    );

    // Once expanded, the first route hostname wins (custom routes precede expanded generated routes).
    let routes = &mut saved.services.first_mut().unwrap().config.routes;
    routes.push(ServiceRoute {
        id: "r1".into(),
        hostname: "app.example.com".into(),
        target_port: None,
        login: None,
    });
    routes.push(ServiceRoute {
        id: "r2".into(),
        hostname: "web.acme.ployz.app".into(),
        target_port: None,
        login: None,
    });
    assert_eq!(
        public_domain(saved.services.first().unwrap()),
        Some("app.example.com")
    );
    let compiled_public = compile_environment_intent("env-1", saved.clone());
    let producer = compiled_public
        .variable_producers
        .iter()
        .find(|producer| producer.key == PUBLIC_DOMAIN_KEY)
        .expect("public domain producer");
    assert_eq!(
        producer.value,
        SavedVariableValue::Literal {
            value: "app.example.com".into(),
        }
    );

    // Legacy authored PLOYZ_PUBLIC_DOMAIN takes precedence over the built-in producer.
    saved
        .services
        .first_mut()
        .unwrap()
        .variables
        .push(ployz_core::config::SavedVariableIntent {
            id: "var-legacy".into(),
            key: PUBLIC_DOMAIN_KEY.into(),
            description: None,
            exported: false,
            value: ployz_core::config::VariableValue::Plain {
                text: ployz_core::config::PlainText::Literal("legacy.example.com".into()),
                fingerprint: ployz_core::config::ValueFingerprint::parse("sha256:legacy").unwrap(),
            },
        });
    let compiled_legacy = compile_environment_intent("env-1", saved);
    let legacy_producers: Vec<_> = compiled_legacy
        .variable_producers
        .iter()
        .filter(|producer| producer.key == PUBLIC_DOMAIN_KEY)
        .collect();
    assert_eq!(legacy_producers.len(), 1);
    assert_eq!(
        legacy_producers.first().unwrap().value,
        SavedVariableValue::Literal {
            value: "legacy.example.com".into(),
        }
    );
}
