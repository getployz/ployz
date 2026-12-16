//! Application template planning: the catalog fixture, collision-free naming,
//! sandboxing, secret slots, branch copy regeneration, and latency.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::{BuildMethod, ServiceGitAccess, ValuePart, parse_variable_template};
use ployz_core::{Keypair, RpcErrorCode, SealedIdentity, ServiceName, seal_value};
use ployz_store::testing::{backend, catalog};
use ployz_store::{
    Actor, AuthorizedRepository, BatchCommand, Change, ClusterDomain, ClusterDomainStatus,
    ConfigStore, CreateEnvironment, CreateProject, DiffQuery, DomainEvidence, EnvironmentId,
    EnvironmentName, EnvironmentQuery, EnvironmentRef, Hostname, OrganizationId, ProjectId,
    ProjectName, SealingRecipient, SettingPath, TemplateBuild, TemplateCommandHealthcheck,
    TemplateConfig, TemplateConfigFile, TemplateDomain, TemplateDomainChoice, TemplateEnvEntry,
    TemplateGroup, TemplateHealthcheck, TemplateHttpHealthcheck, TemplateInput,
    TemplateInputFormat, TemplateInputKind, TemplateMount, TemplatePlanQuery, TemplatePublic,
    TemplateSecretKind, TemplateService, TemplateSource, TemplateSpec, TemplateVolume, Trusted,
    template_catalog, validate_template_spec,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn uuid(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02}")
}

fn shop() -> (ConfigStore, Actor) {
    let store = backend::open();
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse(uuid(1)).unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse(uuid(2)).unwrap(),
                region: None,
            },
        )
        .unwrap();
    (store, who)
}

fn with_cluster_domain() -> (Keypair, Trusted) {
    let keypair = Keypair::generate();
    let trusted = Trusted {
        domains: DomainEvidence {
            cluster_domain: Some(ClusterDomain {
                name: Hostname::parse("org.ployz.app").unwrap(),
                status: ClusterDomainStatus::Ready,
            }),
            ..DomainEvidence::default()
        },
        sealing: Some(SealingRecipient {
            public_key: keypair.public(),
        }),
        ..Trusted::default()
    };
    (keypair, trusted)
}

fn base_spec(services: Vec<TemplateService>) -> TemplateSpec {
    TemplateSpec {
        requires: Vec::new(),
        id: Some("custom".to_owned()),
        version: None,
        variant: None,
        app_version: None,
        name: "Custom".to_owned(),
        description: "Test template".to_owned(),
        category: "test".to_owned(),
        icon: "box".to_owned(),
        inputs: Vec::new(),
        services,
        volumes: Vec::new(),
        configs: Vec::new(),
        groups: Vec::new(),
    }
}

fn image_service(key: &str, env: BTreeMap<String, TemplateEnvEntry>) -> TemplateService {
    TemplateService {
        key: key.to_owned(),
        source: TemplateSource::Image {
            image: "alpine:3.21".to_owned(),
        },
        template: None,
        start_command: None,
        replace_entrypoint: None,
        after: Vec::new(),
        pre_deploy_command: None,
        healthcheck: None,
        replicas: None,
        pre_deploy_timeout: None,
        stop_grace_period: None,
        stop_signal: None,
        restart_policy: None,
        build: None,
        public: None,
        domains: Vec::new(),
        cpu_limit: None,
        mem_limit: None,
        env,
    }
}

fn env_val(value: &str) -> TemplateEnvEntry {
    TemplateEnvEntry {
        value: value.to_owned(),
        exported: false,
        secret: false,
    }
}

#[test]
fn every_catalog_template_plans_commits_and_lowers_cleanly() {
    for (id, installed) in catalog::check(&catalog::dir()) {
        let missing =
            installed.unwrap_or_else(|err| panic!("template {id} doesn't install: {err}"));
        assert!(
            missing.is_empty(),
            "catalog template {id} has unexpected missing secrets"
        );
    }
}

#[test]
fn the_catalog_check_installs_a_template_with_a_keypair_s_public_key_and_required_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let entry = json!({
        "id": "relay",
        "version": 1,
        "name": "Relay",
        "description": "A relay and the app that trusts it.",
        "category": "networking",
        "appVersion": "1",
        "icon": "icons/relay.svg",
    });
    let service = |key: &str, env: Value| {
        json!({
            "key": key,
            "source": { "kind": "image", "image": "busybox:1" },
            "env": env,
            "template": { "id": "relay", "version": 1 },
        })
    };
    let spec = json!({
        "id": "relay",
        "version": 1,
        "name": "Relay",
        "description": "A relay and the app that trusts it.",
        "category": "networking",
        "appVersion": "1",
        "icon": "relay",
        "inputs": [
            { "key": "EMAIL", "label": "Email", "kind": "string", "required": true, "format": "email" },
            { "key": "NAME", "label": "Name", "kind": "string", "required": true, "minLength": 12, "pattern": "[a-z]+" },
            { "key": "SHORT_EMAIL", "label": "Email", "kind": "string", "required": true, "format": "email", "maxLength": 12 },
            { "key": "MID_EMAIL", "label": "Email", "kind": "string", "required": true, "format": "email", "minLength": 8, "maxLength": 16 },
            { "key": "CODE", "label": "Code", "kind": "string", "required": true, "pattern": "[0-9]{6}" },
            { "key": "PORT", "label": "Port", "kind": "number", "required": true, "min": 1024 },
            { "key": "MODE", "label": "Mode", "kind": "select", "required": true, "options": ["a", "b"] },
            { "key": "PASSWORD", "label": "Password", "kind": "secret", "required": true, "minLength": 16 },
        ],
        "services": [
            service("relay", json!({
                "RELAY_SECRET_KEY": { "value": r#"${{ keypair("ed25519", "RELAY_PUBLIC_KEY") }}"# },
                "ADMIN": { "value": "${{ inputs.EMAIL }} ${{ inputs.SHORT_EMAIL }} ${{ inputs.MID_EMAIL }} ${{ inputs.CODE }} ${{ inputs.NAME }} ${{ inputs.PORT }} ${{ inputs.MODE }}" },
                "PASSWORD": { "value": "${{ inputs.PASSWORD }}" },
            })),
            service("web", json!({
                "TRUSTED_RELAY": { "value": "${{ relay.RELAY_PUBLIC_KEY }}" },
            })),
        ],
    });
    std::fs::write(
        dir.path().join("index.json"),
        json!({ "templates": [entry] }).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("templates/relay")).unwrap();
    std::fs::write(dir.path().join("templates/relay/1.json"), spec.to_string()).unwrap();

    let checked = catalog::check(dir.path());
    let [(id, Ok(missing))] = checked.as_slice() else {
        panic!("{checked:?}");
    };
    assert_eq!(id, "relay");
    assert_eq!(
        missing
            .iter()
            .map(|secret| secret.input_key.as_str())
            .collect::<Vec<_>>(),
        ["PASSWORD"]
    );
}

#[test]
fn a_repository_service_installs_with_its_build_limits_and_domains_only_when_required() {
    let (_keypair, mut trusted) = with_cluster_domain();
    trusted.repositories = vec![AuthorizedRepository {
        repository: backend::repo_name("acme/shop"),
        repository_id: backend::repo_id(11),
        access: ServiceGitAccess::Public,
        default_branch: backend::git_branch("main"),
        branches: vec![backend::git_branch("dev")],
    }];
    let mut web = image_service("web", BTreeMap::new());
    web.source = TemplateSource::Repository {
        repository: backend::repo_name("acme/shop"),
        branch: Some(backend::git_branch("dev")),
        root_dir: Some("/apps/web".to_owned()),
    };
    web.build = Some(TemplateBuild {
        method: Some(BuildMethod::Dockerfile),
        dockerfile_path: Some("docker/web.Dockerfile".to_owned()),
        command: None,
    });
    web.cpu_limit = Some(0.5);
    web.mem_limit = Some(1.0);
    web.public = Some(TemplatePublic {
        port: Some(3000),
        login: None,
    });
    web.healthcheck = Some(TemplateHealthcheck::Http(TemplateHttpHealthcheck {
        path: "/up".to_owned(),
        port: None,
        timeout_seconds: None,
    }));
    web.domains = vec![TemplateDomain {
        hostname: Hostname::parse("shop.acme.com").unwrap(),
        port: Some(3000),
        login: None,
    }];
    let mut spec = base_spec(vec![web]);

    let (store, who) = shop();
    for (requires, missing) in [
        (vec!["domains", "limits"], "repository"),
        (vec!["repository", "limits"], "domains"),
        (vec!["repository", "domains"], "limits"),
    ] {
        spec.requires = requires.into_iter().map(str::to_owned).collect();
        let err = store
            .read(&who, &TemplatePlanQuery::of(spec.clone()))
            .unwrap_err();
        assert!(
            err.message.contains(&format!("\"{missing}\" in requires")),
            "{}",
            err.message
        );
    }
    spec.requires = vec![
        "repository".to_owned(),
        "domains".to_owned(),
        "limits".to_owned(),
    ];

    let planned = store.read(&who, &TemplatePlanQuery::of(spec)).unwrap();
    assert_eq!(
        planned
            .post_batch_domains
            .iter()
            .map(|domain| (domain.hostname.as_ref().map(Hostname::as_str), domain.port))
            .collect::<Vec<_>>(),
        [(Some("shop.acme.com"), Some(Some(3000)))]
    );
    let refused = store
        .write_trusted(&who, &planned.batch, &with_cluster_domain().1)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::NotFound);
    store.write_trusted(&who, &planned.batch, &trusted).unwrap();
    let values = json!(
        store
            .read(
                &who,
                &EnvironmentQuery {
                    environment: EnvironmentRef::default(),
                    path: Some(
                        SettingPath::parse(planned.services.get("web").unwrap().as_str()).unwrap()
                    ),
                    all: false,
                },
            )
            .unwrap()
            .values
    );
    for (setting, value) in [
        ("repository", json!("acme/shop")),
        ("branch", json!("dev")),
        ("rootDir", json!("/apps/web")),
        ("buildMethod", json!("dockerfile")),
        ("dockerfilePath", json!("docker/web.Dockerfile")),
        ("cpuLimit", json!(0.5)),
        ("memLimit", json!(1.0)),
        (
            "healthcheck",
            json!({"path": "/up", "port": 3000, "timeoutSeconds": 300}),
        ),
    ] {
        assert_eq!(values.get(setting), Some(&value), "{setting} in {values}");
    }

    let mut image = image_service("worker", BTreeMap::new());
    image.build = Some(TemplateBuild::default());
    let err = store
        .read(&who, &TemplatePlanQuery::of(base_spec(vec![image])))
        .unwrap_err();
    assert!(
        err.message.contains("build needs a repository source"),
        "{}",
        err.message
    );
}

#[test]
fn a_uuid_a_health_port_or_a_long_health_timeout_must_be_required() {
    let http = |port, timeout_seconds| {
        Some(TemplateHealthcheck::Http(TemplateHttpHealthcheck {
            path: "/up".to_owned(),
            port,
            timeout_seconds,
        }))
    };
    let uuid = image_service(
        "relay",
        BTreeMap::from([("RELAY_ID".to_owned(), env_val("${{ uuid() }}"))]),
    );
    let mut port = image_service("web", BTreeMap::new());
    port.healthcheck = http(Some(9000), None);
    let mut long = image_service("web", BTreeMap::new());
    long.healthcheck = http(None, Some(301));
    let mut long_command = image_service("web", BTreeMap::new());
    long_command.healthcheck = Some(TemplateHealthcheck::Command(TemplateCommandHealthcheck {
        command: serde_json::from_value(json!("true")).unwrap(),
        timeout_seconds: Some(3600),
    }));
    let mut short = image_service("web", BTreeMap::new());
    short.healthcheck = http(None, Some(300));

    for (service, feature) in [
        (uuid, Some("uuid")),
        (port, Some("healthcheck_port")),
        (long, Some("long_healthcheck")),
        (long_command, Some("long_healthcheck")),
        (short, None),
    ] {
        let mut spec = base_spec(vec![service]);
        let Some(feature) = feature else {
            validate_template_spec(&spec).unwrap();
            continue;
        };
        let err = validate_template_spec(&spec).unwrap_err();
        assert!(
            err.message.contains(&format!("\"{feature}\" in requires")),
            "{}",
            err.message
        );
        spec.requires = vec![feature.to_owned()];
        validate_template_spec(&spec).unwrap();
    }
}

#[test]
fn installing_n8n_twice_assigns_collision_free_names_and_rewrites_refs() {
    let (store, who) = shop();
    let (_keypair, trusted) = with_cluster_domain();

    let first = store
        .read(&who, &TemplatePlanQuery::of(catalog::spec("n8n")))
        .unwrap();
    assert_eq!(
        first.services.get("n8n").map(ServiceName::as_str),
        Some("n8n")
    );
    assert_eq!(
        first.services.get("postgres").map(ServiceName::as_str),
        Some("n8n-postgres")
    );
    assert_eq!(first.services.len(), 2);
    store.write_trusted(&who, &first.batch, &trusted).unwrap();

    let second = store
        .read(&who, &TemplatePlanQuery::of(catalog::spec("n8n")))
        .unwrap();
    assert_eq!(
        second.services.get("n8n").map(ServiceName::as_str),
        Some("n8n-2")
    );
    assert_eq!(
        second.services.get("postgres").map(ServiceName::as_str),
        Some("n8n-2-postgres")
    );
    assert_eq!(second.services.len(), 2);
    store.write_trusted(&who, &second.batch, &trusted).unwrap();

    let diff = store
        .read_trusted(
            &who,
            &DiffQuery {
                environment: EnvironmentRef::default(),
            },
            &trusted,
        )
        .unwrap();
    assert!(diff.broken.is_empty(), "broken refs: {:?}", diff.broken);
}

#[test]
fn omit_if_empty_optional_env_vars() {
    let (store, who) = shop();
    let (_keypair, trusted) = with_cluster_domain();

    for (name, tz_input, expected_present) in [
        ("n8n-omitted", None, false),
        ("n8n-empty", Some(json!("")), false),
        ("n8n-utc", Some(json!("UTC")), true),
    ] {
        let mut inputs = BTreeMap::new();
        if let Some(val) = tz_input {
            inputs.insert("TIMEZONE".to_owned(), val);
        }
        let planned = store
            .read(
                &who,
                &TemplatePlanQuery {
                    name: Some(name.to_owned()),
                    inputs,
                    ..TemplatePlanQuery::of(catalog::spec("n8n"))
                },
            )
            .unwrap();
        store.write_trusted(&who, &planned.batch, &trusted).unwrap();
        let env = store
            .read(
                &who,
                &EnvironmentQuery {
                    environment: EnvironmentRef::default(),
                    path: Some(SettingPath::parse(name).unwrap()),
                    all: false,
                },
            )
            .unwrap();
        let tz_row = env
            .settings
            .iter()
            .find(|row| row.path.to_string() == format!("{name}.env.GENERIC_TIMEZONE"));
        assert_eq!(tz_row.is_some(), expected_present, "case {name}");
        if expected_present {
            assert_eq!(tz_row.map(|r| &r.value), Some(&json!("UTC")));
        }
    }
}

#[test]
fn refuses_cross_service_reference_outside_template() {
    let (store, who) = shop();
    let mut env = BTreeMap::new();
    env.insert("STOLEN".to_owned(), env_val("${{ secret-vault.TOKEN }}"));
    let spec = base_spec(vec![image_service("app", env)]);

    let err = store.read(&who, &TemplatePlanQuery::of(spec)).unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);
    assert!(err.message.contains("outside this template"));
}

#[test]
fn refuses_config_file_secret_reference_direct_and_transitive() {
    let (store, who) = shop();
    let mut env = BTreeMap::new();
    env.insert(
        "DB_PASS".to_owned(),
        env_val(r#"${{ secret(32, "a-zA-Z0-9") }}"#),
    );
    env.insert("DB_URL".to_owned(), env_val("pg://u:${{ DB_PASS }}@h/db"));

    for content in ["pass=${{ app.DB_PASS }}", "url=${{ app.DB_URL }}"] {
        let mut spec = base_spec(vec![image_service("app", env.clone())]);
        spec.configs.push(TemplateConfig {
            key: "app-cfg".to_owned(),
            files: vec![TemplateConfigFile {
                name: ployz_core::ConfigFileName::parse("app.conf").unwrap(),
                content: content.to_owned(),
                mode: None,
                uid: None,
                gid: None,
            }],
            mounts: vec![TemplateMount {
                service: "app".to_owned(),
                path: "/etc/app".to_owned(),
            }],
        });
        let err = store.read(&who, &TemplatePlanQuery::of(spec)).unwrap_err();
        assert_eq!(err.code, RpcErrorCode::InvalidArgument);
        assert!(err.message.contains("cannot reference secret"));
    }
}

#[test]
fn refuses_variable_cycle() {
    let (store, who) = shop();
    let mut a_env = BTreeMap::new();
    a_env.insert("X".to_owned(), env_val("${{ b.Y }}"));
    let mut b_env = BTreeMap::new();
    b_env.insert("Y".to_owned(), env_val("${{ a.X }}"));
    let spec = base_spec(vec![image_service("a", a_env), image_service("b", b_env)]);

    let err = store.read(&who, &TemplatePlanQuery::of(spec)).unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);
    assert!(err.message.contains("Circular"));
}

#[test]
fn a_secret_input_two_services_read_awaits_one_answer_per_install() {
    let (store, who) = shop();
    let env = || {
        let mut env = BTreeMap::new();
        env.insert("API_KEY".to_owned(), env_val("${{ inputs.API_KEY }}"));
        env
    };
    let mut spec = base_spec(vec![
        image_service("app", env()),
        image_service("worker", env()),
    ]);
    spec.inputs.push(TemplateInput {
        key: "API_KEY".to_owned(),
        label: "API key".to_owned(),
        hint: None,
        kind: TemplateInputKind::Secret,
        required: true,
        default: None,
        min: None,
        max: None,
        options: Vec::new(),
        min_length: None,
        max_length: None,
        pattern: None,
        format: None,
    });
    let awaiting = |spec| {
        let plan = store.read(&who, &TemplatePlanQuery::of(spec)).unwrap();
        let batch = serde_json::to_string(&plan.batch).unwrap();
        batch
            .match_indices(r#""awaitInput":""#)
            .map(|(at, found)| {
                let rest = &batch[at + found.len()..];
                rest[..rest.find('"').unwrap()].to_owned()
            })
            .collect::<Vec<_>>()
    };
    let first = awaiting(spec.clone());
    let [app, worker] = first.as_slice() else {
        panic!("{first:?}");
    };
    assert_eq!(app, worker);
    assert!(app.ends_with(":API_KEY"), "{first:?}");
    assert_ne!(awaiting(spec).first(), Some(app));
}

#[test]
fn refuses_plaintext_secret_in_plan_query_and_supports_client_slots() {
    let (store, who) = shop();
    let mut env = BTreeMap::new();
    env.insert("API_KEY".to_owned(), env_val("${{ inputs.API_KEY }}"));
    let mut spec = base_spec(vec![image_service("app", env)]);
    spec.inputs.push(TemplateInput {
        key: "API_KEY".to_owned(),
        label: "API key".to_owned(),
        hint: None,
        kind: TemplateInputKind::Secret,
        required: true,
        default: None,
        min: None,
        max: None,
        options: Vec::new(),
        min_length: None,
        max_length: None,
        pattern: None,
        format: None,
    });

    // 1. Plaintext in `inputs` is refused.
    let mut bad_inputs = BTreeMap::new();
    bad_inputs.insert(
        "API_KEY".to_owned(),
        Value::String("super-secret".to_owned()),
    );
    let err = store
        .read(
            &who,
            &TemplatePlanQuery {
                inputs: bad_inputs,
                ..TemplatePlanQuery::of(spec.clone())
            },
        )
        .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);

    // 2. Omitted secret input stages without it and reports `missing_secrets`.
    let missing_plan = store
        .read(&who, &TemplatePlanQuery::of(spec.clone()))
        .unwrap();
    assert_eq!(missing_plan.missing_secrets.len(), 1);
    assert_eq!(
        missing_plan
            .missing_secrets
            .first()
            .map(|m| m.input_key.as_str()),
        Some("API_KEY")
    );

    // 3. `secret_inputs_provided` returns a UserInput slot; `apply_user_secrets` injects it
    // for client sealing (and unsealed plaintext is refused by Cloud's Store, while client-sealed commits).
    let (keypair, trusted) = with_cluster_domain();
    let mut provided = BTreeSet::new();
    provided.insert("API_KEY".to_owned());
    let mut provided_plan = store
        .read(
            &who,
            &TemplatePlanQuery {
                secret_inputs_provided: provided,
                ..TemplatePlanQuery::of(spec)
            },
        )
        .unwrap();
    assert!(provided_plan.missing_secrets.is_empty());
    let slot = provided_plan
        .secret_slots
        .iter()
        .find(|slot| {
            matches!(
                &slot.kind,
                TemplateSecretKind::UserInput { input_key } if input_key == "API_KEY"
            )
        })
        .cloned()
        .expect("UserInput secret slot present");

    let mut secrets = BTreeMap::new();
    secrets.insert("API_KEY".to_owned(), "real-secret-value".to_owned());
    provided_plan.apply_user_secrets(&secrets).unwrap();
    // Cloud refuses unsealed plaintext before client sealing.
    let unsealed_err = store
        .write_trusted(&who, &provided_plan.batch, &trusted)
        .unwrap_err();
    assert_eq!(unsealed_err.code, RpcErrorCode::InvalidArgument);

    // Replace with a client-sealed value (as CLI `seal_batch` / Dashboard `useSealing` does).
    let env_uuid = Uuid::parse_str(provided_plan.environment.id.as_str()).unwrap();
    let svc_uuid = Uuid::parse_str(slot.service_id.as_str()).unwrap();
    let sealed = seal_value(
        &keypair.public(),
        &SealedIdentity {
            organization: "org".to_owned(),
            environment: env_uuid,
            service: svc_uuid,
        },
        &slot.env_key,
        "real-secret-value",
    )
    .unwrap();
    for cmd in &mut provided_plan.batch.commands {
        if let BatchCommand::Edit(edit) = cmd {
            for change in &mut edit.changes {
                if let Change::Patch {
                    value: Value::Object(map),
                    ..
                } = change
                    && let Some(Value::Object(env_map)) = map.get_mut("env")
                {
                    env_map.insert(
                        slot.env_key.clone(),
                        json!({ "secret": serde_json::to_value(&sealed).unwrap() }),
                    );
                }
            }
        }
    }
    store
        .write_trusted(&who, &provided_plan.batch, &trusted)
        .unwrap();
}

#[test]
fn custom_domain_override_goes_to_post_batch_domains_and_none_omits() {
    let (store, who) = shop();
    let mut domains = BTreeMap::new();
    domains.insert(
        "n8n".to_owned(),
        TemplateDomainChoice::Custom {
            hostname: Hostname::parse("n8n.example.com").unwrap(),
        },
    );
    let custom_plan = store
        .read(
            &who,
            &TemplatePlanQuery {
                domains,
                ..TemplatePlanQuery::of(catalog::spec("n8n"))
            },
        )
        .unwrap();
    assert!(
        !custom_plan
            .batch
            .commands
            .iter()
            .any(|cmd| matches!(cmd, BatchCommand::AddDomain(_)))
    );
    assert_eq!(custom_plan.post_batch_domains.len(), 1);
    assert_eq!(
        custom_plan
            .post_batch_domains
            .first()
            .and_then(|d| d.hostname.as_ref())
            .map(Hostname::as_str),
        Some("n8n.example.com")
    );

    let gated_as = |login: Value, requires: &[&str]| {
        let mut spec = catalog::spec("n8n");
        spec.requires = requires.iter().map(ToString::to_string).collect();
        for service in &mut spec.services {
            if let Some(public) = &mut service.public {
                public.login = Some(serde_json::from_value(login.clone()).unwrap());
            }
        }
        store.read(&who, &TemplatePlanQuery::of(spec))
    };
    let gated = |login: Value| gated_as(login, &["login"]);
    assert_eq!(
        gated_as(json!(true), &[]).unwrap_err().code,
        RpcErrorCode::InvalidArgument
    );
    let every = gated(json!(true)).unwrap();
    let logins = every
        .batch
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            BatchCommand::AddDomain(add) => Some(add.login.clone()),
            BatchCommand::CreateService(_)
            | BatchCommand::CreateVolume(_)
            | BatchCommand::StageMove(_)
            | BatchCommand::RestoreVolume(_)
            | BatchCommand::CreateConfig(_)
            | BatchCommand::PutConfigFile(_)
            | BatchCommand::RemoveConfigFile(_)
            | BatchCommand::RenameConfig(_)
            | BatchCommand::DeleteConfig(_)
            | BatchCommand::AttachConfig(_)
            | BatchCommand::DetachConfig(_)
            | BatchCommand::Edit(_)
            | BatchCommand::Discard(_)
            | BatchCommand::RemoveService(_)
            | BatchCommand::RemoveVolume(_)
            | BatchCommand::RecordApplied(_) => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(logins, [Some(Some(Default::default()))]);
    let with = |requires: &[&str], public: Option<Value>, domains: Value| {
        let mut spec = catalog::spec("n8n");
        spec.requires = requires.iter().map(ToString::to_string).collect();
        for service in &mut spec.services {
            if let Some(slot) = &mut service.public {
                slot.login = public
                    .clone()
                    .map(|login| serde_json::from_value(login).unwrap());
                service.domains = serde_json::from_value(domains.clone()).unwrap();
            }
        }
        store.read(&who, &TemplatePlanQuery::of(spec))
    };
    let with_domains = |requires: &[&str], public: Option<Value>| {
        with(
            requires,
            public,
            json!([
                { "hostname": "admin.acme.com" },
                { "hostname": "hooks.acme.com", "login": false },
                { "hostname": "blog.acme.com", "login": { "only": ["/ghost/*"] } },
            ]),
        )
    };
    fn logins_of(
        plan: &ployz_store::TemplatePlanView,
    ) -> Vec<(
        Option<&str>,
        Option<Option<ployz_core::config::ServiceRouteLogin>>,
    )> {
        (plan.post_batch_domains.iter())
            .map(|add| {
                (
                    add.hostname.as_ref().map(Hostname::as_str),
                    add.login.clone(),
                )
            })
            .collect()
    }
    let all = ["login", "domains", "domain_login"];
    let extra = with_domains(&all, Some(json!(true))).unwrap();
    assert_eq!(
        logins_of(&extra),
        [
            (Some("admin.acme.com"), Some(Some(Default::default()))),
            (Some("hooks.acme.com"), Some(None)),
            (
                Some("blog.acme.com"),
                Some(Some(
                    serde_json::from_value(json!({ "only": ["/ghost/*"] })).unwrap()
                ))
            ),
        ]
    );
    for requires in [&["domains"][..], &["login", "domains"]] {
        assert_eq!(
            with_domains(requires, None).unwrap_err().code,
            RpcErrorCode::InvalidArgument
        );
    }
    let inherited = json!([{ "hostname": "admin.acme.com" }]);
    assert_eq!(
        with(&["login", "domains"], Some(json!(true)), inherited.clone())
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
    let left_alone = with(&["domains"], None, inherited).unwrap();
    assert_eq!(logins_of(&left_alone), [(Some("admin.acme.com"), None)]);
    let refused = gated(json!({ "open": ["/a"], "only": ["/b"] })).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    assert!(
        serde_json::from_value::<ployz_store::TemplatePublic>(json!({ "login": false })).is_err()
    );

    let mut refused_none = BTreeMap::new();
    refused_none.insert("n8n".to_owned(), TemplateDomainChoice::None);
    let err = store
        .read(
            &who,
            &TemplatePlanQuery {
                domains: refused_none,
                ..TemplatePlanQuery::of(catalog::spec("n8n"))
            },
        )
        .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);
    assert!(
        err.message.contains("PLOYZ_PUBLIC_DOMAIN"),
        "{}",
        err.message
    );

    // Umami does not reference PLOYZ_PUBLIC_DOMAIN, so --domain umami=none succeeds cleanly.
    let mut none_domains = BTreeMap::new();
    none_domains.insert("umami".to_owned(), TemplateDomainChoice::None);
    let none_plan = store
        .read(
            &who,
            &TemplatePlanQuery {
                domains: none_domains,
                ..TemplatePlanQuery::of(catalog::spec("umami"))
            },
        )
        .unwrap();
    assert!(
        !none_plan
            .batch
            .commands
            .iter()
            .any(|cmd| matches!(cmd, BatchCommand::AddDomain(_)))
    );
    assert!(none_plan.post_batch_domains.is_empty());
}

#[test]
fn sole_input_and_split_token_injection_escape_as_literals() {
    let (store, who) = shop();

    // 1. Sole-input fast path on n8n's TIMEZONE input must escape `${{` as literal text.
    let mut n8n_inputs = BTreeMap::new();
    n8n_inputs.insert(
        "TIMEZONE".to_owned(),
        json!("${{ existing-db.DATABASE_URL }}"),
    );
    let n8n_plan = store
        .read(
            &who,
            &TemplatePlanQuery {
                inputs: n8n_inputs,
                ..TemplatePlanQuery::of(catalog::spec("n8n"))
            },
        )
        .unwrap();
    let tz_val = n8n_plan
        .batch
        .commands
        .iter()
        .find_map(|cmd| {
            let BatchCommand::Edit(edit) = cmd else {
                return None;
            };
            edit.changes.iter().find_map(|change| {
                let Change::Patch { path, value } = change else {
                    return None;
                };
                (*path == SettingPath::parse("n8n").unwrap())
                    .then(|| {
                        value
                            .pointer("/env/GENERIC_TIMEZONE")
                            .and_then(Value::as_str)
                    })
                    .flatten()
            })
        })
        .expect("GENERIC_TIMEZONE patched");
    assert_eq!(tz_val, "$${{ existing-db.DATABASE_URL }}");
    let reparsed_tz = parse_variable_template(tz_val, |owner, _| Some(owner.to_owned()));
    assert!(
        reparsed_tz
            .parts
            .iter()
            .all(|part| matches!(part, ValuePart::Text { .. })),
        "sole-input injection produced live ref: {:?}",
        reparsed_tz.parts
    );

    // 2. Split-token injection across adjacent inputs (`A = "$"`, `B = "{{ existing-db.POSTGRES_PASSWORD }}"`)
    //    must escape as literal text in both env vars and mounted Config files.
    let mut env = BTreeMap::new();
    env.insert(
        "COMBINED".to_owned(),
        TemplateEnvEntry {
            value: "${{ inputs.A }}${{ inputs.B }}".to_owned(),
            exported: false,
            secret: false,
        },
    );
    let spec = TemplateSpec {
        requires: Vec::new(),
        id: Some("split-test".to_owned()),
        version: None,
        variant: None,
        app_version: None,
        name: "Split Test".to_owned(),
        description: "Tests split-token escaping".to_owned(),
        category: "test".to_owned(),
        icon: "box".to_owned(),
        inputs: vec![
            TemplateInput {
                key: "A".to_owned(),
                label: "A".to_owned(),
                hint: None,
                kind: TemplateInputKind::String,
                required: true,
                default: None,
                min: None,
                max: None,
                options: Vec::new(),
                min_length: None,
                max_length: None,
                pattern: None,
                format: None,
            },
            TemplateInput {
                key: "B".to_owned(),
                label: "B".to_owned(),
                hint: None,
                kind: TemplateInputKind::String,
                required: true,
                default: None,
                min: None,
                max: None,
                options: Vec::new(),
                min_length: None,
                max_length: None,
                pattern: None,
                format: None,
            },
        ],
        services: vec![TemplateService {
            key: "app".to_owned(),
            source: TemplateSource::Image {
                image: "alpine:3.21".to_owned(),
            },
            template: None,
            start_command: None,
            replace_entrypoint: None,
            after: Vec::new(),
            pre_deploy_command: None,
            healthcheck: None,
            replicas: None,
            pre_deploy_timeout: None,
            stop_grace_period: None,
            stop_signal: None,
            restart_policy: None,
            build: None,
            public: None,
            domains: Vec::new(),
            cpu_limit: None,
            mem_limit: None,
            env,
        }],
        volumes: Vec::new(),
        configs: vec![TemplateConfig {
            key: "cfg".to_owned(),
            files: vec![TemplateConfigFile {
                name: ployz_core::ConfigFileName::parse("app.conf").unwrap(),
                content: "secret=${{ inputs.A }}${{ inputs.B }}\n".to_owned(),
                mode: None,
                uid: None,
                gid: None,
            }],
            mounts: vec![TemplateMount {
                service: "app".to_owned(),
                path: "/etc/app".to_owned(),
            }],
        }],
        groups: Vec::new(),
    };

    let mut inputs = BTreeMap::new();
    inputs.insert("A".to_owned(), json!("$"));
    inputs.insert("B".to_owned(), json!("{{ existing-db.POSTGRES_PASSWORD }}"));
    let plan = store
        .read(
            &who,
            &TemplatePlanQuery {
                inputs,
                ..TemplatePlanQuery::of(spec)
            },
        )
        .unwrap();

    let combined_env = plan
        .batch
        .commands
        .iter()
        .find_map(|cmd| {
            let BatchCommand::Edit(edit) = cmd else {
                return None;
            };
            edit.changes.iter().find_map(|change| {
                let Change::Patch { value, .. } = change else {
                    return None;
                };
                value.pointer("/env/COMBINED").and_then(Value::as_str)
            })
        })
        .expect("COMBINED patched");
    assert_eq!(combined_env, "$${{ existing-db.POSTGRES_PASSWORD }}");
    let reparsed_env = parse_variable_template(combined_env, |owner, _| Some(owner.to_owned()));
    assert!(
        reparsed_env
            .parts
            .iter()
            .all(|part| matches!(part, ValuePart::Text { .. })),
        "split-token env injection produced live ref: {:?}",
        reparsed_env.parts
    );

    let config_content = plan
        .batch
        .commands
        .iter()
        .find_map(|cmd| {
            let BatchCommand::PutConfigFile(put) = cmd else {
                return None;
            };
            Some(put.content.as_str())
        })
        .expect("PutConfigFile present");
    assert_eq!(
        config_content,
        "secret=$${{ existing-db.POSTGRES_PASSWORD }}\n"
    );
    let reparsed_cfg = parse_variable_template(config_content, |owner, _| Some(owner.to_owned()));
    assert!(
        reparsed_cfg
            .parts
            .iter()
            .all(|part| matches!(part, ValuePart::Text { .. })),
        "split-token config injection produced live ref: {:?}",
        reparsed_cfg.parts
    );
}

#[test]
fn validate_template_spec_rejects_reserved_inputs_service_and_ambiguous_group_members() {
    let inputs_svc = TemplateSpec {
        requires: Vec::new(),
        id: None,
        version: None,
        variant: None,
        app_version: None,
        name: "Bad".to_owned(),
        description: "Reserved service key".to_owned(),
        category: "test".to_owned(),
        icon: "box".to_owned(),
        inputs: Vec::new(),
        services: vec![TemplateService {
            key: "inputs".to_owned(),
            source: TemplateSource::Image {
                image: "alpine:3.21".to_owned(),
            },
            template: None,
            start_command: None,
            replace_entrypoint: None,
            after: Vec::new(),
            pre_deploy_command: None,
            healthcheck: None,
            replicas: None,
            pre_deploy_timeout: None,
            stop_grace_period: None,
            stop_signal: None,
            restart_policy: None,
            build: None,
            public: None,
            domains: Vec::new(),
            cpu_limit: None,
            mem_limit: None,
            env: BTreeMap::new(),
        }],
        volumes: Vec::new(),
        configs: Vec::new(),
        groups: Vec::new(),
    };
    let err = validate_template_spec(&inputs_svc).unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);
    assert!(err.message.contains("inputs"), "{}", err.message);

    let ambiguous_group = TemplateSpec {
        requires: Vec::new(),
        id: None,
        version: None,
        variant: None,
        app_version: None,
        name: "Ambiguous".to_owned(),
        description: "Ambiguous group member".to_owned(),
        category: "test".to_owned(),
        icon: "box".to_owned(),
        inputs: Vec::new(),
        services: vec![TemplateService {
            key: "app".to_owned(),
            source: TemplateSource::Image {
                image: "alpine:3.21".to_owned(),
            },
            template: None,
            start_command: None,
            replace_entrypoint: None,
            after: Vec::new(),
            pre_deploy_command: None,
            healthcheck: None,
            replicas: None,
            pre_deploy_timeout: None,
            stop_grace_period: None,
            stop_signal: None,
            restart_policy: None,
            build: None,
            public: None,
            domains: Vec::new(),
            cpu_limit: None,
            mem_limit: None,
            env: BTreeMap::new(),
        }],
        volumes: vec![TemplateVolume {
            key: "app".to_owned(),
            size_gb: None,
            shared_writes: false,
            mounts: vec![TemplateMount {
                service: "app".to_owned(),
                path: "/data".to_owned(),
            }],
        }],
        configs: Vec::new(),
        groups: vec![TemplateGroup {
            name: "App".to_owned(),
            members: vec!["app".to_owned()],
            children: Vec::new(),
        }],
    };
    let err = validate_template_spec(&ambiguous_group).unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);
    assert!(err.message.contains("ambiguous"), "{}", err.message);
}

#[test]
fn a_keypair_s_public_key_is_a_plain_variable_other_services_and_configs_read() {
    let (store, who) = shop();
    let keypair = r#"${{ keypair("ed25519", "RELAY_PUBLIC_KEY") }}"#;
    let relay = image_service(
        "relay",
        BTreeMap::from([("RELAY_SECRET_KEY".to_owned(), env_val(keypair))]),
    );
    let web = image_service(
        "web",
        BTreeMap::from([(
            "TRUSTED_RELAY".to_owned(),
            env_val("${{ relay.RELAY_PUBLIC_KEY }}"),
        )]),
    );
    let mut spec = base_spec(vec![relay.clone(), web]);
    spec.configs.push(TemplateConfig {
        key: "relays".to_owned(),
        files: vec![TemplateConfigFile {
            name: ployz_core::ConfigFileName::parse("relays.yml").unwrap(),
            content: "public_key: ${{ relay.RELAY_PUBLIC_KEY }}".to_owned(),
            mode: None,
            uid: None,
            gid: None,
        }],
        mounts: vec![TemplateMount {
            service: "web".to_owned(),
            path: "/etc/relays".to_owned(),
        }],
    });
    let planned = store.read(&who, &TemplatePlanQuery::of(spec)).unwrap();
    let [slot] = planned.secret_slots.as_slice() else {
        panic!("{:?}", planned.secret_slots);
    };
    assert_eq!(slot.env_key, "RELAY_SECRET_KEY");
    assert_eq!(
        slot.kind,
        TemplateSecretKind::Generated {
            generator: r#"${{ keypair("ed25519", "RELAY_PUBLIC_KEY", "base64url") }}"#.to_owned(),
        }
    );

    let mut taken = relay;
    taken
        .env
        .insert("relay_public_key".to_owned(), env_val("chosen"));
    let error = store
        .read(&who, &TemplatePlanQuery::of(base_spec(vec![taken])))
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert!(error.message.contains("already a variable"), "{error:?}");
}

#[test]
fn branch_copy_regenerates_every_generated_secret_cleanly() {
    let (store, who) = shop();
    let (_keypair, trusted) = with_cluster_domain();
    let planned = store
        .read(&who, &TemplatePlanQuery::of(catalog::spec("n8n")))
        .unwrap();
    store.write_trusted(&who, &planned.batch, &trusted).unwrap();

    let created = store
        .write_trusted(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(10)).unwrap(),
                project: Some(ProjectName::parse("shop").unwrap()),
                name: EnvironmentName::parse("staging").unwrap(),
                from: Some(EnvironmentName::parse("production").unwrap()),
                region: None,
            },
            &trusted,
        )
        .unwrap();

    // Every generated secret carries its Generator into the copied environment as Pending
    // (never NotSet and never copying production's ciphertext).
    assert!(
        created.not_set.is_empty(),
        "expected zero NotSet secrets on branch copy; got {:?}",
        created.not_set
    );

    let staging_ref = EnvironmentRef {
        project: Some(ProjectName::parse("shop").unwrap()),
        environment: Some(EnvironmentName::parse("staging").unwrap()),
    };
    let diff = store
        .read_trusted(
            &who,
            &DiffQuery {
                environment: staging_ref,
            },
            &trusted,
        )
        .unwrap();
    assert!(
        diff.broken.is_empty(),
        "broken refs in copy: {:?}",
        diff.broken
    );
}

fn image_input_spec(image: &str, inputs: Vec<TemplateInput>) -> TemplateSpec {
    TemplateSpec {
        requires: Vec::new(),
        id: Some("postgres-test".to_owned()),
        version: std::num::NonZeroU32::new(1),
        variant: None,
        app_version: None,
        name: "PostgreSQL".to_owned(),
        description: "Versioned Postgres".to_owned(),
        category: "database".to_owned(),
        icon: "postgres".to_owned(),
        inputs,
        services: vec![TemplateService {
            key: "postgres".to_owned(),
            source: TemplateSource::Image {
                image: image.to_owned(),
            },
            template: None,
            start_command: None,
            replace_entrypoint: None,
            after: Vec::new(),
            pre_deploy_command: None,
            healthcheck: None,
            replicas: None,
            pre_deploy_timeout: None,
            stop_grace_period: None,
            stop_signal: None,
            restart_policy: None,
            build: None,
            public: None,
            domains: Vec::new(),
            cpu_limit: None,
            mem_limit: None,
            env: BTreeMap::new(),
        }],
        volumes: Vec::new(),
        configs: Vec::new(),
        groups: Vec::new(),
    }
}

#[test]
fn select_input_interpolates_service_image_and_rejects_unapproved_option() {
    let (store, who) = shop();
    let spec = image_input_spec(
        "ghcr.io/railwayapp-templates/postgres-ssl:${{ inputs.VERSION }}",
        vec![TemplateInput {
            key: "VERSION".to_owned(),
            label: "PostgreSQL version".to_owned(),
            hint: None,
            kind: TemplateInputKind::Select,
            required: false,
            default: Some(json!("18")),
            min: None,
            max: None,
            options: vec!["18".to_owned(), "17".to_owned()],
            min_length: None,
            max_length: None,
            pattern: None,
            format: None,
        }],
    );

    let default_plan = store
        .read(&who, &TemplatePlanQuery::of(spec.clone()))
        .unwrap();
    let default_image = default_plan.batch.commands.iter().find_map(|cmd| {
        if let BatchCommand::CreateService(svc) = cmd {
            svc.image.clone()
        } else {
            None
        }
    });
    assert_eq!(
        default_image.as_deref(),
        Some("ghcr.io/railwayapp-templates/postgres-ssl:18")
    );

    let mut chosen = BTreeMap::new();
    chosen.insert("VERSION".to_owned(), json!("17"));
    let chosen_plan = store
        .read(
            &who,
            &TemplatePlanQuery {
                inputs: chosen,
                ..TemplatePlanQuery::of(spec.clone())
            },
        )
        .unwrap();
    let chosen_image = chosen_plan.batch.commands.iter().find_map(|cmd| {
        if let BatchCommand::CreateService(svc) = cmd {
            svc.image.clone()
        } else {
            None
        }
    });
    assert_eq!(
        chosen_image.as_deref(),
        Some("ghcr.io/railwayapp-templates/postgres-ssl:17")
    );

    let mut bogus = BTreeMap::new();
    bogus.insert("VERSION".to_owned(), json!("99"));
    let err = store
        .read(
            &who,
            &TemplatePlanQuery {
                inputs: bogus,
                ..TemplatePlanQuery::of(spec)
            },
        )
        .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::InvalidArgument);
}

#[test]
fn input_rules_refuse_a_value_that_breaks_them_and_a_spec_whose_rules_cannot_hold() {
    let (store, who) = shop();
    let rules = |input: TemplateInput| {
        let mut env = BTreeMap::new();
        env.insert(
            "VALUE".to_owned(),
            env_val(&format!("${{{{ inputs.{} }}}}", input.key)),
        );
        let mut spec = base_spec(vec![image_service("app", env)]);
        spec.inputs.push(input);
        spec
    };
    let input = |kind, rule: fn(&mut TemplateInput)| {
        let mut input = TemplateInput {
            key: "ADMIN".to_owned(),
            label: "Admin".to_owned(),
            hint: None,
            kind,
            required: true,
            default: None,
            min: None,
            max: None,
            options: Vec::new(),
            min_length: None,
            max_length: None,
            pattern: None,
            format: None,
        };
        rule(&mut input);
        input
    };
    let plan = |spec: TemplateSpec, value: &str| {
        store.read(
            &who,
            &TemplatePlanQuery {
                inputs: BTreeMap::from([("ADMIN".to_owned(), json!(value))]),
                ..TemplatePlanQuery::of(spec)
            },
        )
    };

    let password = rules(input(TemplateInputKind::String, |i| {
        i.min_length = Some(8);
        i.max_length = Some(12);
    }));
    let email = rules(input(TemplateInputKind::String, |i| {
        i.format = Some(TemplateInputFormat::Email);
    }));
    let slug = rules(input(TemplateInputKind::String, |i| {
        i.pattern = Some("[a-z]+".to_owned());
    }));
    for (spec, value, refused) in [
        (&password, "short", Some("at least 8 characters")),
        (
            &password,
            "much-too-long-value",
            Some("at most 12 characters"),
        ),
        (&password, "just-right", None),
        (&email, "admin", Some("email address")),
        (&email, "admin@localhost", Some("email address")),
        (&email, "a b@example.com", Some("email address")),
        (&email, "admin@example.com", None),
        (&slug, "abc1", Some("must match [a-z]+")),
        (&slug, "1abc", Some("must match [a-z]+")),
        (&slug, "abc", None),
    ] {
        let result = plan(spec.clone(), value);
        match refused {
            Some(why) => {
                let err = result.expect_err(value);
                assert_eq!(err.code, RpcErrorCode::InvalidArgument, "{value}");
                assert!(err.message.contains(why), "{value}: {}", err.message);
                assert!(!err.message.contains(value), "{}", err.message);
            }
            None => assert!(result.is_ok(), "{value}: {result:?}"),
        }
    }

    for (spec, why) in [
        (
            rules(input(TemplateInputKind::Number, |i| i.min_length = Some(1))),
            "apply only to string and secret inputs",
        ),
        (
            rules(input(TemplateInputKind::Secret, |i| {
                i.min_length = Some(9);
                i.max_length = Some(8);
            })),
            "minLength 9 is more than maxLength 8",
        ),
        (
            rules(input(TemplateInputKind::String, |i| {
                i.pattern = Some("(".to_owned());
            })),
            "pattern doesn't compile",
        ),
        (
            rules(input(TemplateInputKind::String, |i| {
                i.pattern = Some("a)|(?:b".to_owned());
            })),
            "pattern doesn't compile",
        ),
        (
            rules(input(TemplateInputKind::String, |i| {
                i.min_length = Some(3);
                i.default = Some(json!(42));
            })),
            "default breaks its rules",
        ),
        (
            rules(input(TemplateInputKind::String, |i| {
                i.format = Some(TemplateInputFormat::Email);
                i.default = Some(json!("nobody"));
            })),
            "default breaks its rules",
        ),
    ] {
        let err = validate_template_spec(&spec).expect_err(why);
        assert!(err.message.contains(why), "{why}: {}", err.message);
    }
}

#[test]
fn service_image_interpolation_refuses_unsafe_inputs_and_refs() {
    let cases = [
        (
            "non-select string input",
            image_input_spec(
                "postgres:${{ inputs.VERSION }}",
                vec![TemplateInput {
                    key: "VERSION".to_owned(),
                    label: "Version".to_owned(),
                    hint: None,
                    kind: TemplateInputKind::String,
                    required: true,
                    default: Some(json!("18")),
                    min: None,
                    max: None,
                    options: Vec::new(),
                    min_length: None,
                    max_length: None,
                    pattern: None,
                    format: None,
                }],
            ),
            "select",
        ),
        (
            "optional select without default",
            image_input_spec(
                "postgres:${{ inputs.VERSION }}",
                vec![TemplateInput {
                    key: "VERSION".to_owned(),
                    label: "Version".to_owned(),
                    hint: None,
                    kind: TemplateInputKind::Select,
                    required: false,
                    default: None,
                    min: None,
                    max: None,
                    options: vec!["18".to_owned(), "17".to_owned()],
                    min_length: None,
                    max_length: None,
                    pattern: None,
                    format: None,
                }],
            ),
            "default",
        ),
        (
            "undeclared input",
            image_input_spec("postgres:${{ inputs.MISSING }}", Vec::new()),
            "undeclared",
        ),
        (
            "foreign service ref",
            image_input_spec("postgres:${{ other.TAG }}", Vec::new()),
            "select inputs",
        ),
        (
            "self/builtin ref",
            image_input_spec("postgres:${{ PLOYZ_PUBLIC_DOMAIN }}", Vec::new()),
            "select inputs",
        ),
        (
            "option with whitespace",
            image_input_spec(
                "postgres:${{ inputs.VERSION }}",
                vec![TemplateInput {
                    key: "VERSION".to_owned(),
                    label: "Version".to_owned(),
                    hint: None,
                    kind: TemplateInputKind::Select,
                    required: true,
                    default: Some(json!("18")),
                    min: None,
                    max: None,
                    options: vec!["18".to_owned(), "17 alpine".to_owned()],
                    min_length: None,
                    max_length: None,
                    pattern: None,
                    format: None,
                }],
            ),
            "whitespace",
        ),
    ];

    for (label, spec, expected_needle) in cases {
        let err = validate_template_spec(&spec)
            .expect_err(&format!("case `{label}` should have been rejected"));
        assert_eq!(err.code, RpcErrorCode::InvalidArgument, "case `{label}`");
        assert!(
            err.message.contains(expected_needle),
            "case `{label}`: expected `{expected_needle}` in `{}`",
            err.message
        );
    }
}

/// Releases older than the catalog read it: a field one doesn't know is ignored at every
/// level, and a template requiring a feature it lacks is hidden from the index and refused.
#[test]
fn a_catalog_reader_ignores_fields_it_doesnt_know_and_refuses_features_it_lacks() {
    let read = |path: &str| -> Value {
        serde_json::from_slice(&std::fs::read(catalog::dir().join(path)).unwrap()).unwrap()
    };
    let mut index = read("index.json");
    let entries = index
        .get_mut("templates")
        .and_then(Value::as_array_mut)
        .unwrap();
    let mut redis = entries
        .iter()
        .find(|entry| entry.get("id") == Some(&json!("redis")))
        .cloned()
        .unwrap();
    redis
        .as_object_mut()
        .unwrap()
        .insert("featured".to_owned(), json!(true));
    let mut gated = redis.clone();
    gated.as_object_mut().unwrap().extend([
        ("id".to_owned(), json!("gated")),
        ("requires".to_owned(), json!(["auth-gate"])),
    ]);
    *entries = vec![redis, gated];
    let index = template_catalog::parse_index(&serde_json::to_vec(&index).unwrap()).unwrap();
    let ids: Vec<&str> = index
        .templates
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    assert_eq!(ids, ["redis"]);

    let entry = template_catalog::find(&index, "redis").unwrap();
    let mut spec = read(&entry.spec_path(None));
    let top = spec.as_object_mut().unwrap();
    top.insert("successPath".to_owned(), json!("/"));
    let service = top
        .get_mut("services")
        .and_then(Value::as_array_mut)
        .and_then(|services| services.first_mut())
        .and_then(Value::as_object_mut)
        .unwrap();
    service.insert("firstRunHint".to_owned(), json!("Connect your app"));
    for value in service
        .get_mut("env")
        .and_then(Value::as_object_mut)
        .unwrap()
        .values_mut()
    {
        value
            .as_object_mut()
            .unwrap()
            .insert("label".to_owned(), json!("A label"));
    }
    service
        .get_mut("template")
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert("member".to_owned(), json!("redis"));
    let parsed = template_catalog::parse_spec(entry, None, &serde_json::to_vec(&spec).unwrap())
        .expect("a spec with fields this release doesn't know still reads");
    let (store, who) = shop();
    let planned = store
        .read(&who, &TemplatePlanQuery::of(parsed))
        .expect("and plans");
    assert!(planned.missing_secrets.is_empty());

    spec.as_object_mut()
        .unwrap()
        .insert("requires".to_owned(), json!(["auth-gate"]));
    let refused =
        template_catalog::parse_spec(entry, None, &serde_json::to_vec(&spec).unwrap()).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    assert!(refused.message.contains("auth-gate"), "{}", refused.message);
}

/// A template with variants lists them in its index entry, the default first, and keeps the
/// default's spec where a reader from before variants looks. A reader hides a variant needing a
/// feature it lacks, and the whole template when the default does, and refuses a spec that isn't
/// the variant it asked for or whose stamp names another one.
#[test]
fn a_catalog_reader_picks_a_variant_and_refuses_one_it_cant_install() {
    let read = |path: &str| -> Value {
        serde_json::from_slice(&std::fs::read(catalog::dir().join(path)).unwrap()).unwrap()
    };
    let set = |value: &mut Value, pointer: &str, to: Value| {
        *value.pointer_mut(pointer).unwrap() = to;
    };
    let mut variants = read("index.json")
        .get("templates")
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("id") == Some(&json!("redis")))
        })
        .cloned()
        .unwrap();
    variants.as_object_mut().unwrap().insert(
        "variants".to_owned(),
        json!([
            { "id": "single", "name": "Single", "description": "One server" },
            { "id": "gated", "name": "Gated", "description": "Needs a feature", "requires": ["auth-gate"] },
            { "id": "replicated", "name": "Replicated", "description": "Two servers" },
        ]),
    );
    let mut hidden = variants.clone();
    set(&mut hidden, "/id", json!("hidden"));
    hidden
        .pointer_mut("/variants/0")
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert("requires".to_owned(), json!(["auth-gate"]));
    let index = json!({ "templates": [variants, hidden] });
    let index = template_catalog::parse_index(&serde_json::to_vec(&index).unwrap()).unwrap();
    let [entry] = index.templates.as_slice() else {
        panic!("only redis is listed: {index:?}");
    };
    let ids: Vec<&str> = entry.variants.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, ["single", "replicated"]);

    let single = entry.variant(None).unwrap();
    assert_eq!(single.map(|v| v.id.as_str()), Some("single"));
    let replicated = entry.variant(Some("replicated")).unwrap();
    let version = entry.version;
    assert_eq!(
        entry.spec_path(single),
        format!("templates/redis/{version}.json")
    );
    assert_eq!(
        entry.spec_path(replicated),
        format!("templates/redis/{version}/replicated.json")
    );
    let missing = entry.variant(Some("gated")).unwrap_err();
    assert_eq!(missing.code, RpcErrorCode::NotFound);

    let mut spec = read(&entry.spec_path(None));
    spec.as_object_mut()
        .unwrap()
        .insert("variant".to_owned(), json!("replicated"));
    spec.pointer_mut("/services/0/template")
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert("variant".to_owned(), json!("replicated"));
    let parsed =
        template_catalog::parse_spec(entry, replicated, &serde_json::to_vec(&spec).unwrap())
            .expect("the replicated spec reads as the replicated variant");
    assert_eq!(
        parsed
            .services
            .first()
            .and_then(|service| service.template.as_ref())
            .and_then(|stamp| stamp.variant.as_ref())
            .map(|variant| variant.as_str()),
        Some("replicated")
    );
    let wrong = template_catalog::parse_spec(entry, single, &serde_json::to_vec(&spec).unwrap())
        .unwrap_err();
    assert!(
        wrong.message.contains("single variant"),
        "{}",
        wrong.message
    );

    set(&mut spec, "/services/0/template/variant", json!("single"));
    let stamped =
        template_catalog::parse_spec(entry, replicated, &serde_json::to_vec(&spec).unwrap())
            .unwrap_err();
    assert!(stamped.message.contains("stamped"), "{}", stamped.message);
}
