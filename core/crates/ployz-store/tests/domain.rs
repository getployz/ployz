#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Public domains through the Store's interface: adding and removing generated and
//! custom ones, the custom-domain capability, Cluster Domain expansion at admission,
//! and each domain's status from Cloud's evidence. On SQLite and on Postgres (see
//! `backend`).

use ployz_core::{DeployOutcome, DeployPreview, RpcErrorCode, ServiceName};
use ployz_store::{
    Actor, AddDomain, Admit, Approval, Cancel, ClusterDomain, ClusterDomainStatus, Command,
    ConfigStore, CreateEnvironment, CreateProject, CreateService, Deploy, DeploymentId,
    DestructiveKind, DiffQuery, DiffView, DnsLookup, DomainAction, DomainChange, DomainEvidence,
    DomainQuery, DomainRow, DomainStatus, DomainsQuery, EnvironmentId, EnvironmentName,
    EnvironmentRef, Hostname, OrganizationId, PlanQuery, ProjectId, ProjectName, Publish,
    PublishedHostname, Query, Reapply, RemoveDomain, RenameProject, Retry, RunEvidence, RunnerId,
    ServiceLineageId, SetGeneratedDomain, Trusted, TunnelEvidence, View, Written,
};
use serde_json::{Value, json};

use ployz_store::testing::backend;

fn uuid(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02}")
}

/// Project `shop` with Service `web` in `production`, and Service `web` in `staging`.
fn shop() -> (ConfigStore, Actor) {
    shop_in(backend::open())
}

fn shop_in(store: ConfigStore) -> (ConfigStore, Actor) {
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
    store
        .write(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(3)).unwrap(),
                project: None,
                name: EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
    for (n, environment) in [(4, None), (5, Some("staging"))] {
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(uuid(n)).unwrap(),
                    environment: at(environment),
                    name: ServiceName::parse("web").unwrap(),
                    image: Some("nginx:1".into()),
                    template: None,
                },
            )
            .unwrap();
    }
    (store, who)
}

fn at(environment: Option<&str>) -> EnvironmentRef {
    EnvironmentRef {
        project: None,
        environment: environment.map(|name| EnvironmentName::parse(name).unwrap()),
    }
}

fn host(name: &str) -> Hostname {
    Hostname::parse(name).unwrap()
}

fn add(hostname: Option<&str>, port: Option<u16>) -> AddDomain {
    AddDomain {
        environment: EnvironmentRef::default(),
        service: ServiceName::parse("web").unwrap(),
        hostname: hostname.map(host),
        prefix: None,
        port: Some(port),
        login: None,
        only_add: false,
    }
}

fn login(value: Value) -> ployz_core::config::ServiceRouteLogin {
    serde_json::from_value(value).unwrap()
}

fn add_prefix(prefix: &str) -> AddDomain {
    AddDomain {
        prefix: Some(ployz_core::DomainPrefix::parse(prefix).unwrap()),
        ..add(None, None)
    }
}

/// Cloud's evidence: a ready Cluster Domain.
fn cloud() -> Trusted {
    Trusted {
        domains: DomainEvidence {
            cluster_domain: Some(ClusterDomain {
                name: host("acme.ployz.app"),
                status: ClusterDomainStatus::Ready,
            }),
            certificates: Some(Vec::new()),
            ingress_addresses: vec!["203.0.113.7".into()],
            lookups: Vec::new(),
            published: Vec::new(),
            ..DomainEvidence::default()
        },
        ..Trusted::default()
    }
}

fn rows(store: &ConfigStore, who: &Actor, trusted: &Trusted) -> Vec<DomainRow> {
    store
        .read_trusted(who, &DomainsQuery::default(), trusted)
        .unwrap()
        .domains
}

#[test]
fn adding_a_generated_domain_again_keeps_it_and_offers_a_free_prefix() {
    let (store, who) = shop();
    let added = store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    assert_eq!(added.written.domain.shown(), "web.acme.ployz.app");
    assert_eq!(added.written.staged.len(), 1);
    assert!(added.added);
    assert_eq!(added.free_prefix, None);
    // Adding it again keeps it and names a prefix free for another; a port
    // retargets it.
    let again = store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    assert!(!again.added);
    assert!(again.written.staged.is_empty());
    assert_eq!(
        again.written.environment.revision,
        added.written.environment.revision
    );
    assert_eq!(
        again.free_prefix.as_ref().map(|p| p.as_str()),
        Some("web-2")
    );
    let retargeted = store
        .write_trusted(&who, &add(None, Some(8080)), &cloud())
        .unwrap();
    assert_eq!(retargeted.written.domain.port, Some(8080));
    assert!(!retargeted.added);

    // Staging's web shares the Cluster Domain, so it takes the next prefix.
    let staging = store
        .write_trusted(
            &who,
            &AddDomain {
                environment: at(Some("staging")),
                ..add(None, None)
            },
            &Trusted::default(),
        )
        .unwrap();
    // Without a reserved Cluster Domain it has a prefix but no hostname yet.
    assert_eq!(
        serde_json::to_value(&staging.written.domain).unwrap(),
        json!({ "service": "web", "kind": "generated", "prefix": "web-2", "hostname": null, "port": null })
    );
    // The offer skips what the Organization holds, the Service's own included.
    let offered = store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    assert_eq!(
        offered.free_prefix.as_ref().map(|p| p.as_str()),
        Some("web-3")
    );
}

#[test]
fn a_service_takes_several_generated_domains_by_prefix() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    let second = store
        .write_trusted(&who, &add_prefix("shop"), &cloud())
        .unwrap();
    assert!(second.added);
    assert_eq!(second.written.domain.shown(), "shop.acme.ployz.app");
    let shown = rows(&store, &who, &cloud())
        .iter()
        .map(|row| row.domain.shown().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(shown, ["web.acme.ployz.app", "shop.acme.ployz.app"]);

    // Naming one it has keeps it; a port retargets only that one.
    let again = store
        .write_trusted(&who, &add_prefix("shop"), &cloud())
        .unwrap();
    assert!(!again.added);
    assert!(again.written.staged.is_empty());
    assert_eq!(again.free_prefix, None);
    let retargeted = store
        .write_trusted(
            &who,
            &AddDomain {
                port: Some(Some(3000)),
                ..add_prefix("shop")
            },
            &cloud(),
        )
        .unwrap();
    assert_eq!(retargeted.written.domain.port, Some(3000));
    let ports = rows(&store, &who, &cloud())
        .iter()
        .map(|row| row.domain.port)
        .collect::<Vec<_>>();
    assert_eq!(ports, [None, Some(3000)]);

    // A prefix another Service holds, or another Namespace publishes, is refused.
    let taken = store
        .write_trusted(
            &who,
            &AddDomain {
                environment: at(Some("staging")),
                ..add_prefix("shop")
            },
            &cloud(),
        )
        .unwrap_err();
    assert_eq!(taken.code, RpcErrorCode::Conflict);
    let published = store
        .write_trusted(
            &who,
            &add_prefix("old"),
            &publishing("old.acme.ployz.app", "gone-production", "web"),
        )
        .unwrap_err();
    assert_eq!(published.code, RpcErrorCode::Conflict);
    // A domain is custom or generated, never both.
    let both = store
        .write_trusted(
            &who,
            &AddDomain {
                hostname: Some(host("app.example.com")),
                ..add_prefix("app")
            },
            &cloud(),
        )
        .unwrap_err();
    assert_eq!(both.code, RpcErrorCode::InvalidArgument);
    assert_eq!(rows(&store, &who, &cloud()).len(), 2);
}

#[test]
fn changing_one_of_several_generated_domains_names_it() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    store
        .write_trusted(&who, &add_prefix("shop"), &cloud())
        .unwrap();
    let set = |domain: Option<&str>, prefix: &str| SetGeneratedDomain {
        domain: domain.map(str::to_owned),
        ..set_prefix(None, prefix)
    };

    let unnamed = store
        .write_trusted(&who, &set(None, "store"), &cloud())
        .unwrap_err();
    assert_eq!(unnamed.code, RpcErrorCode::Ambiguous);
    assert_eq!(
        unnamed.details["valid_children"],
        json!(["web.acme.ployz.app", "shop.acme.ployz.app"])
    );
    let missing = store
        .write_trusted(&who, &set(Some("api"), "store"), &cloud())
        .unwrap_err();
    assert_eq!(missing.code, RpcErrorCode::NotFound);
    assert_eq!(
        missing.details["valid_children"],
        json!(["web.acme.ployz.app", "shop.acme.ployz.app"])
    );
    // Taking the prefix of its other generated domain is refused.
    let onto = store
        .write_trusted(&who, &set(Some("shop"), "web"), &cloud())
        .unwrap_err();
    assert_eq!(onto.code, RpcErrorCode::Conflict);

    let renamed = store
        .write_trusted(&who, &set(Some("shop.acme.ployz.app"), "store"), &cloud())
        .unwrap();
    assert_eq!(renamed.domain.shown(), "store.acme.ployz.app");
    let shown = rows(&store, &who, &cloud())
        .iter()
        .map(|row| row.domain.shown().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(shown, ["web.acme.ployz.app", "store.acme.ployz.app"]);
}

#[test]
fn a_custom_domain_is_added_retargeted_and_held_by_one_service() {
    let (store, who) = shop();
    let added = store
        .write_trusted(&who, &add(Some("app.example.com"), None), &cloud())
        .unwrap();
    assert_eq!(added.written.domain.shown(), "app.example.com");
    let same = store
        .write_trusted(&who, &add(Some("app.example.com"), None), &cloud())
        .unwrap();
    assert!(same.written.staged.is_empty());
    let retarget = store
        .write_trusted(&who, &add(Some("app.example.com"), Some(3000)), &cloud())
        .unwrap();
    assert_eq!(retarget.written.domain.port, Some(3000));
    let login_only = AddDomain {
        port: None,
        login: Some(Some(login(json!({})))),
        ..add(Some("app.example.com"), None)
    };
    let gated_only = store.write_trusted(&who, &login_only, &cloud()).unwrap();
    assert_eq!(gated_only.written.domain.port, Some(3000));

    let gated = login(json!({ "open": ["/webhook/*"], "userHeader": "X-WEBAUTH-USER" }));
    let with_login = |value: Option<Option<ployz_core::config::ServiceRouteLogin>>| AddDomain {
        login: value,
        ..add(Some("app.example.com"), Some(3000))
    };
    let required = store
        .write_trusted(&who, &with_login(Some(Some(gated.clone()))), &cloud())
        .unwrap();
    assert_eq!(required.written.domain.login, Some(gated.clone()));
    assert_eq!(required.written.staged.len(), 1);
    let kept = store
        .write_trusted(&who, &with_login(None), &cloud())
        .unwrap();
    assert_eq!(
        (kept.written.domain.login, kept.written.staged.len()),
        (Some(gated), 0)
    );
    let diff: DiffView = store
        .read_trusted(&who, &DiffQuery::default(), &cloud())
        .unwrap();
    let lines: Vec<String> = diff
        .changes
        .iter()
        .flat_map(|change| &change.settings)
        .filter_map(DomainChange::of)
        .flatten()
        .map(|domain| domain.to_string())
        .collect();
    assert_eq!(
        lines,
        [
            "added app.example.com on port 3000",
            "app.example.com requires Ployz login, except /webhook/*, and sends who signed in as X-WEBAUTH-USER"
        ]
    );
    for refused in [
        json!({ "open": ["/a"], "only": ["/b"] }),
        json!({ "open": ["webhook"] }),
        json!({ "userHeader": "X WEBAUTH" }),
    ] {
        let error = store
            .write_trusted(
                &who,
                &with_login(Some(Some(login(refused.clone())))),
                &cloud(),
            )
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{refused}");
    }
    let removed = store
        .write_trusted(&who, &with_login(Some(None)), &cloud())
        .unwrap();
    assert_eq!(removed.written.domain.login, None);
    let rows = rows(&store, &who, &cloud());
    assert_eq!(rows[0].domain.login, None);
    let wire = serde_json::to_value(AddDomain {
        login: Some(None),
        ..add(Some("app.example.com"), None)
    })
    .unwrap();
    assert_eq!(wire["login"], Value::Null);
    let omitted: AddDomain = serde_json::from_value(json!({
        "service": "web", "hostname": "app.example.com"
    }))
    .unwrap();
    assert_eq!(omitted.login, None);

    let reset = store
        .write_trusted(&who, &add(Some("app.example.com"), None), &cloud())
        .unwrap();
    assert_eq!(reset.written.domain.port, None);

    // Another Service, in any Environment, can't take it.
    let taken = store
        .write_trusted(
            &who,
            &AddDomain {
                environment: at(Some("staging")),
                ..add(Some("app.example.com"), None)
            },
            &cloud(),
        )
        .unwrap_err();
    assert_eq!(taken.code, RpcErrorCode::Conflict);
    assert_eq!(
        taken.message,
        "Another Service already has app.example.com: web in shop/production"
    );

    // Hostnames under the Cluster Domain are Ployz's to generate, never custom.
    for hostname in ["web.acme.ployz.app", "acme.ployz.app"] {
        let generated = store
            .write_trusted(&who, &add(Some(hostname), None), &cloud())
            .unwrap_err();
        assert_eq!(generated.code, RpcErrorCode::InvalidArgument, "{hostname}");
    }
}

#[test]
fn a_domain_is_removed_by_hostname_or_prefix() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    store
        .write_trusted(&who, &add(Some("app.example.com"), None), &cloud())
        .unwrap();
    let remove = |domain: &str, trusted: &Trusted| {
        store.write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: domain.into(),
            },
            trusted,
        )
    };
    let missing = remove("nope.example.com", &cloud()).unwrap_err();
    assert_eq!(missing.code, RpcErrorCode::NotFound);
    assert_eq!(
        missing.details["valid_children"],
        json!(["app.example.com", "web.acme.ployz.app"])
    );
    assert!(!missing.message.contains("nope"));
    store
        .write_trusted(&who, &add(Some("пример.рф"), None), &cloud())
        .unwrap();
    remove("Пример.рф", &cloud()).unwrap();
    store
        .write_trusted(&who, &add_prefix("xn--zz"), &cloud())
        .unwrap();
    remove("xn--zz", &cloud()).unwrap();
    remove("App.Example.com", &cloud()).unwrap();
    // Without the Cluster Domain, a generated domain goes by its prefix.
    let removed = remove("web", &Trusted::default()).unwrap();
    assert_eq!(removed.staged.len(), 1);
    assert!(rows(&store, &who, &cloud()).is_empty());
}

#[test]
fn a_hostname_is_kept_lowercase_and_in_punycode() {
    let kept = |name: &str| Hostname::parse(name).unwrap().as_str().to_owned();
    assert_eq!(kept("пример.рф"), "xn--e1afmkfd.xn--p1ai");
    assert_eq!(kept(" Apple.COM "), "apple.com");
    assert_eq!(kept("xn--pple-43d.com"), "xn--pple-43d.com");
    assert_eq!(kept("аpple.com"), "xn--pple-43d.com");
    assert_eq!(kept("XN--ZZ.example.com"), "xn--zz.example.com");
    let long = format!("{}.com", "a".repeat(64));
    for refused in [
        "has space.com",
        "under_score.com",
        "*.example.com",
        "localhost",
        "при мер.рф",
        long.as_str(),
    ] {
        let error = Hostname::parse(refused).unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{refused}");
        assert_eq!(error.message, "Expected a hostname like app.example.com");
    }
}

#[test]
fn a_unicode_custom_domain_is_listed_in_punycode() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(Some("Пример.рф"), None), &cloud())
        .unwrap();
    let shown: Vec<String> = rows(&store, &who, &cloud())
        .iter()
        .map(|row| row.domain.shown().to_owned())
        .collect();
    assert_eq!(shown, ["xn--e1afmkfd.xn--p1ai"]);
}

fn deployment(n: u8) -> DeploymentId {
    DeploymentId::parse(uuid(90 + n)).unwrap()
}

fn admit(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    trusted: &Trusted,
) -> Result<Written, ployz_core::RpcError> {
    store.write_trusted(
        who,
        &Command::Admit(Admit::Deploy(Deploy {
            id: deployment(n),
            environment: EnvironmentRef::default(),
            services: Vec::new(),
            version: None,
            upload: None,
            accept_volume_loss: Vec::new(),
            message: None,
            prune: false,
            no_prune: false,
            versions: Vec::new(),
            copies: Vec::new(),
            recreate: Vec::new(),
            rule: None,
            at: Default::default(),
            selected: Vec::new(),
        })),
        trusted,
    )
}

/// Run Deployment `n` to a success that confirms `web`.
fn apply(store: &ConfigStore, n: u8) -> ployz_core::DeployIntent {
    apply_service(store, n, &["web"])
}

/// Run Deployment `n` to success, confirming each of `services`.
fn apply_service(store: &ConfigStore, n: u8, services: &[&str]) -> ployz_core::DeployIntent {
    let runner = RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&deployment(n), &runner).unwrap();
    let operations: Vec<Value> = (0..services.len())
        .map(|at| json!({"type": "remove_container", "machine_id": "a".repeat(32), "container_id": format!("{at:064}")}))
        .collect();
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production",
        "operations": services.iter().zip(&operations).enumerate().map(|(index, (service, operation))| json!({
            "index": index, "machine_id": "a".repeat(32), "service_name": service,
            "operation": operation, "status": {"type": "pending"}
        })).collect::<Vec<_>>(),
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store
        .record(&deployment(n), &runner, RunEvidence::Prepared(preview))
        .unwrap();
    let outcome: DeployOutcome<ployz_core::ExecutionError> =
        serde_json::from_value(json!({ "type": "success", "completed": operations })).unwrap();
    store
        .record(
            &deployment(n),
            &runner,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome),
                removed: Vec::new(),
            },
        )
        .unwrap();
    claimed.intent
}

#[test]
fn a_generated_domain_deploys_under_the_cluster_domain_frozen_at_admission() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    // A plan checks everything but the Cluster Domain, which only Cloud holds.
    store.read(&who, &PlanQuery::default()).unwrap();
    let refused = admit(&store, &who, 1, &Trusted::default()).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Unsupported);

    admit(&store, &who, 1, &cloud()).unwrap();
    assert_eq!(
        rows(&store, &who, &cloud())[0].reason.as_deref(),
        Some("Deploying")
    );
    let intent = serde_json::to_value(apply(&store, 1)).unwrap();
    assert!(
        intent.to_string().contains("\"web.acme.ployz.app\""),
        "{intent}"
    );
    let row = &rows(&store, &who, &cloud())[0];
    assert_eq!(
        (row.status, row.action.clone()),
        (DomainStatus::Ready, None)
    );
}

fn deployed_generated_domain() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    admit(&store, &who, 1, &cloud()).unwrap();
    apply(&store, 1);
    (store, who)
}

fn effects(store: &ConfigStore, who: &Actor) -> Vec<(DestructiveKind, String, String)> {
    let diff: DiffView = store.read(who, &DiffQuery::default()).unwrap();
    diff.effects
        .into_iter()
        .map(|effect| (effect.kind, effect.name, effect.path))
        .collect()
}

#[test]
fn a_hostname_the_servers_still_serve_is_listed_as_deployed_until_its_removal_deploys() {
    let deployed = |store: &ConfigStore, who: &Actor| -> Vec<String> {
        store
            .read_trusted(who, &DomainsQuery::default(), &cloud())
            .unwrap()
            .deployed
    };
    let (store, who) = deployed_generated_domain();
    assert!(deployed(&store, &who).is_empty());
    store
        .write_trusted(&who, &set_prefix(None, "shop"), &cloud())
        .unwrap();
    assert_eq!(deployed(&store, &who), ["web.acme.ployz.app"]);

    let (store, who) = shop();
    store
        .write_trusted(&who, &add(Some("app.example.com"), None), &cloud())
        .unwrap();
    admit(&store, &who, 1, &cloud()).unwrap();
    apply(&store, 1);
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "app.example.com".into(),
            },
            &cloud(),
        )
        .unwrap();
    assert_eq!(deployed(&store, &who), ["app.example.com"]);
}

#[test]
fn removing_a_deployed_generated_domain_is_destructive() {
    let (store, who) = deployed_generated_domain();
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "web".into(),
            },
            &cloud(),
        )
        .unwrap();
    assert_eq!(
        effects(&store, &who),
        [(
            DestructiveKind::RemovesDomain,
            "web.acme.ployz.app".to_owned(),
            "web.managedHostnames".to_owned()
        )]
    );
    let publish = Publish {
        id: None,
        environment: EnvironmentRef::default(),
        version: None,
        message: None,
        accept_volume_loss: Vec::new(),
        rule: None,
    };
    let asking = Trusted {
        approval: Approval::Required,
        ..cloud()
    };
    let refused = store.write_trusted(&who, &publish, &asking).unwrap_err();
    assert_eq!(
        refused.message,
        "A human must approve this first: remove domain web.acme.ployz.app"
    );
}

#[test]
fn changing_a_deployed_generated_prefix_removes_the_old_hostname() {
    let (store, who) = deployed_generated_domain();
    store
        .write_trusted(&who, &set_prefix(None, "shop"), &cloud())
        .unwrap();
    assert_eq!(
        effects(&store, &who),
        [(
            DestructiveKind::RemovesDomain,
            "web.acme.ployz.app".to_owned(),
            "web.managedHostnames".to_owned()
        )]
    );
}

#[test]
fn a_removed_generated_domain_is_named_under_the_cluster_domain_it_runs_under() {
    let (store, who) = deployed_generated_domain();
    let mut other = cloud();
    other.domains.cluster_domain = Some(ClusterDomain {
        name: host("other.ployz.app"),
        status: ClusterDomainStatus::Ready,
    });
    admit(&store, &who, 2, &other).unwrap();
    store
        .write(
            &who,
            &Cancel {
                deployment: deployment(2),
            },
        )
        .unwrap();
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "web".into(),
            },
            &cloud(),
        )
        .unwrap();
    assert_eq!(
        effects(&store, &who),
        [(
            DestructiveKind::RemovesDomain,
            "web.acme.ployz.app".to_owned(),
            "web.managedHostnames".to_owned()
        )]
    );
}

#[test]
fn a_staged_generated_domain_reads_by_the_hostname_it_runs_under() {
    let (store, who) = deployed_generated_domain();
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "web".into(),
            },
            &cloud(),
        )
        .unwrap();
    store
        .write_trusted(&who, &add_prefix("shop"), &cloud())
        .unwrap();
    let mut other = cloud();
    other.domains.cluster_domain = Some(ClusterDomain {
        name: host("other.ployz.app"),
        status: ClusterDomainStatus::Ready,
    });
    let read = |trusted: &Trusted| -> Vec<String> {
        let diff: DiffView = store
            .read_trusted(&who, &DiffQuery::default(), trusted)
            .unwrap();
        diff.changes
            .iter()
            .flat_map(|change| &change.settings)
            .filter_map(DomainChange::of)
            .flatten()
            .map(|domain| domain.to_string())
            .collect()
    };
    // The deployed one keeps its hostname; the new one takes the current Cluster Domain.
    assert_eq!(
        read(&other),
        ["removed web.acme.ployz.app", "added shop.other.ployz.app"]
    );
    // Without Cloud's evidence the last Deployment's Cluster Domain stands in.
    assert_eq!(
        read(&Trusted::default()),
        ["removed web.acme.ployz.app", "added shop.acme.ployz.app"]
    );
}

#[test]
fn a_restored_generated_domain_reads_by_its_full_hostname() {
    let (store, who) = deployed_generated_domain();
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "web".into(),
            },
            &cloud(),
        )
        .unwrap();
    let publish = Publish {
        id: None,
        environment: EnvironmentRef::default(),
        version: None,
        message: None,
        accept_volume_loss: Vec::new(),
        rule: None,
    };
    store.write_trusted(&who, &publish, &cloud()).unwrap();
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    let diff: DiffView = store
        .read_trusted(&who, &DiffQuery::default(), &cloud())
        .unwrap();
    let domains: Vec<String> = diff
        .review_changes()
        .iter()
        .flat_map(|change| &change.settings)
        .filter_map(DomainChange::of)
        .flatten()
        .map(|domain| domain.to_string())
        .collect();
    assert_eq!(domains, ["added web.acme.ployz.app"]);
}

#[test]
fn a_generated_domain_added_in_flight_is_named_under_its_deployments_cluster_domain() {
    let (store, who) = shop();
    admit(&store, &who, 1, &cloud()).unwrap();
    apply(&store, 1);
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    let mut other = cloud();
    other.domains.cluster_domain = Some(ClusterDomain {
        name: host("other.ployz.app"),
        status: ClusterDomainStatus::Ready,
    });
    admit(&store, &who, 2, &other).unwrap();
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "web".into(),
            },
            &cloud(),
        )
        .unwrap();
    assert_eq!(
        effects(&store, &who),
        [(
            DestructiveKind::RemovesDomain,
            "web.other.ployz.app".to_owned(),
            "web.managedHostnames".to_owned()
        )]
    );
}

#[test]
fn a_check_sees_fixed_dns_before_the_certificate_retries() {
    let (store, who) = shop();
    let staged = rows(&store, &who, &cloud());
    assert!(staged.is_empty());
    store
        .write_trusted(&who, &add(Some("app.example.com"), None), &cloud())
        .unwrap();
    let before = &rows(&store, &who, &cloud())[0];
    assert_eq!(
        (before.status, before.action.clone()),
        (DomainStatus::SettingUp, Some(DomainAction::Deploy))
    );
    admit(&store, &who, 1, &cloud()).unwrap();
    apply(&store, 1);

    let mut observed = cloud();
    observed.domains.certificates = Some(vec![
        serde_json::from_value(json!({
            "hostname": "app.example.com", "status": "failure",
            "backoff": { "failure_kind": "does_not_resolve", "next_attempt_at": "2026-09-29T12:00:00Z", "failures": 2 },
        }))
        .unwrap(),
    ]);
    let waiting = &rows(&store, &who, &observed)[0];
    assert_eq!(waiting.status, DomainStatus::NeedsAttention);
    assert_eq!(
        serde_json::to_value(&waiting.action).unwrap(),
        json!({ "type": "dns", "records": [{ "type": "CNAME", "name": "app", "value": "acme.ployz.app" }] })
    );

    // `domain check` looks DNS up afresh, through the generic read.
    observed.domains.lookups = vec![DnsLookup {
        hostname: host("app.example.com"),
        cname: Some("acme.ployz.app.".into()),
        addresses: vec!["203.0.113.7".into()],
    }];
    let query = Query::Domain(DomainQuery {
        environment: EnvironmentRef::default(),
        domain: "app.example.com".into(),
    });
    let View::Domain(checked) = store.read_trusted(&who, &query, &observed).unwrap() else {
        panic!("a domain query answers a domain view");
    };
    assert_eq!(checked.domain.status, DomainStatus::SettingUp);
    assert_eq!(
        checked.domain.reason.as_deref(),
        Some("DNS points here now; the certificate is retried at 2026-09-29T12:00:00Z")
    );
    let wire: Value = serde_json::to_value(&checked).unwrap();
    assert_eq!(wire["domain"]["kind"], "custom");
    assert_eq!(wire["domain"]["status"], "setting_up");
}

#[test]
fn a_retry_ships_the_cluster_domain_its_source_froze() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    admit(&store, &who, 1, &cloud()).unwrap();
    store
        .write(
            &who,
            &Cancel {
                deployment: deployment(1),
            },
        )
        .unwrap();
    // The retry carries no evidence: it inherits what Deployment 1 froze.
    store
        .write_trusted(
            &who,
            &Command::Admit(Admit::Retry(Retry {
                id: deployment(2),
                deployment: deployment(1),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            })),
            &Trusted::default(),
        )
        .unwrap();
    let intent = serde_json::to_value(apply(&store, 2)).unwrap();
    assert!(
        intent.to_string().contains("\"web.acme.ployz.app\""),
        "{intent}"
    );
}

#[test]
fn adding_a_custom_domain_refuses_new_invalid_names_without_tightening_readers() {
    let (store, who) = shop();
    for (hostname, reason) in [
        ("1.2.3.4", "IP address"),
        ("127.1", "IP address"),
        ("1.2.3.4.5", "IP address"),
        ("ployz.app", "reserved"),
        ("a.ployz.app", "reserved"),
        ("xn--zz.com", "punycode"),
    ] {
        let legacy: Hostname = serde_json::from_value(json!(hostname)).unwrap();
        assert_eq!(legacy.as_str(), hostname);
        let refused = store.write(&who, &add(Some(hostname), None)).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
        assert!(refused.message.contains(reason), "{hostname}: {refused}");
    }
    assert!(rows(&store, &who, &Trusted::default()).is_empty());
}

#[test]
fn readding_a_legacy_custom_domain_changes_its_port_only_where_it_exists() {
    for hostname in ["1.2.3.4", "a.ployz.app", "xn--zz.com"] {
        let dir = tempfile::tempdir().unwrap();
        let url = backend::fresh_url(&dir);
        let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
        store
            .write(&who, &add(Some("legacy.example.com"), Some(80)))
            .unwrap();
        backend::execute(
            &url,
            &format!(
                "UPDATE config_environment SET working = replace(working, 'legacy.example.com', '{hostname}')"
            ),
        );
        let changed = store.write(&who, &add(Some(hostname), Some(8080))).unwrap();
        assert!(!changed.added);
        assert_eq!(changed.written.domain.port, Some(8080));
        let current = rows(&store, &who, &Trusted::default());
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].domain.shown(), hostname);
        assert_eq!(current[0].domain.port, Some(8080));
        let refused = store
            .write(
                &who,
                &AddDomain {
                    environment: at(Some("staging")),
                    ..add(Some(hostname), Some(8080))
                },
            )
            .unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    }
}

#[test]
fn custom_domain_validation_follows_scope_and_service_resolution() {
    let (store, who) = shop();
    let unprivileged = Trusted {
        permissions: Some(Default::default()),
        ..Trusted::default()
    };
    assert_eq!(
        store
            .write_trusted(&who, &add(Some("1.2.3.4"), None), &unprivileged)
            .unwrap_err()
            .code
            .as_str(),
        "forbidden"
    );
    let missing_environment = AddDomain {
        environment: at(Some("missing")),
        ..add(Some("1.2.3.4"), None)
    };
    assert_eq!(
        store.write(&who, &missing_environment).unwrap_err().code,
        RpcErrorCode::NotFound
    );
    let outsider = Actor::system(OrganizationId::parse("other").unwrap());
    assert_eq!(
        store
            .write(&outsider, &add(Some("1.2.3.4"), None))
            .unwrap_err()
            .code,
        RpcErrorCode::NotFound
    );
    let missing_service = AddDomain {
        service: ServiceName::parse("missing").unwrap(),
        ..add(Some("1.2.3.4"), None)
    };
    assert_eq!(
        store.write(&who, &missing_service).unwrap_err().code,
        RpcErrorCode::NotFound
    );
}

#[test]
fn a_custom_domain_under_the_cluster_domain_is_refused() {
    let (store, who) = shop();
    for cluster in ["acme.ployz.app", "cluster.example.com"] {
        let mut trusted = cloud();
        trusted.domains.cluster_domain.as_mut().unwrap().name = host(cluster);
        for hostname in [
            cluster.to_owned(),
            format!("web-shop.{cluster}"),
            format!("a.b.{cluster}"),
        ] {
            let refused = store
                .write_trusted(&who, &add(Some(&hostname), None), &trusted)
                .unwrap_err();
            assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{hostname}");
            assert!(
                refused.message.contains(&format!(
                    "is under {cluster}, which Ployz generates domains in"
                )),
                "{refused}"
            );
            assert_eq!(refused.details["cluster_domain"], json!(cluster));
        }
    }
    store
        .write_trusted(&who, &add(Some("notcluster.example.com"), None), &cloud())
        .unwrap();
}

#[test]
fn behind_a_tunnel_a_custom_domain_may_sit_in_the_users_own_zone() {
    let (store, who) = shop();
    let mut trusted = cloud();
    trusted.domains.cluster_domain.as_mut().unwrap().name = host("acme-apps.com");
    let refused = store
        .write_trusted(&who, &add(Some("shop.acme-apps.com"), None), &trusted)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    trusted.domains.tunnel = Some(TunnelEvidence {
        target: host("0a1b2c.cfargotunnel.com"),
        reached: Vec::new(),
    });
    for hostname in ["shop.acme-apps.com", "a.b.acme-apps.com"] {
        store
            .write_trusted(&who, &add(Some(hostname), None), &trusted)
            .unwrap();
    }
}

#[test]
fn behind_a_tunnel_a_custom_name_and_a_generated_prefix_never_share_a_hostname() {
    let (store, who) = shop();
    let mut trusted = cloud();
    trusted.domains.cluster_domain.as_mut().unwrap().name = host("acme-apps.com");
    trusted.domains.tunnel = Some(TunnelEvidence {
        target: host("0a1b2c.cfargotunnel.com"),
        reached: Vec::new(),
    });
    let staging = |hostname: &str| AddDomain {
        environment: at(Some("staging")),
        ..add(Some(hostname), None)
    };
    // production's web generates shop.acme-apps.com: no Service may take it as a custom name.
    store
        .write_trusted(&who, &add_prefix("shop"), &trusted)
        .unwrap();
    let refused = store
        .write_trusted(&who, &staging("shop.acme-apps.com"), &trusted)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "shop.acme-apps.com is already the generated domain of web in shop/production"
    );
    let own = store
        .write_trusted(&who, &add(Some("shop.acme-apps.com"), None), &trusted)
        .unwrap_err();
    assert_eq!(own.code, RpcErrorCode::Conflict);
    // The other way round: a custom name in the zone keeps its label from every generated domain.
    store
        .write_trusted(&who, &staging("blog.acme-apps.com"), &trusted)
        .unwrap();
    let refused = store
        .write_trusted(&who, &add_prefix("blog"), &trusted)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "blog.acme-apps.com is already the custom domain of web in shop/staging"
    );
    let renamed = store
        .write_trusted(&who, &set_prefix(None, "blog"), &trusted)
        .unwrap_err();
    assert_eq!(renamed.code, RpcErrorCode::Conflict);
    // A deeper name shares no label with a generated domain.
    store
        .write_trusted(&who, &staging("a.shop.acme-apps.com"), &trusted)
        .unwrap();
}

/// `cloud()` with `hostname` published by `service` in Namespace `namespace`.
fn publishing(hostname: &str, namespace: &str, service: &str) -> Trusted {
    let mut trusted = cloud();
    trusted.domains.published.push(PublishedHostname {
        hostname: host(hostname),
        namespace: ployz_core::Namespace::parse(namespace).unwrap(),
        service: ServiceName::parse(service).unwrap(),
    });
    trusted
}

fn set_prefix(environment: Option<&str>, prefix: &str) -> SetGeneratedDomain {
    SetGeneratedDomain {
        environment: at(environment),
        service: ServiceName::parse("web").unwrap(),
        prefix: ployz_core::DomainPrefix::parse(prefix).unwrap(),
        domain: None,
        port: None,
        login: None,
    }
}

#[test]
fn a_generated_prefix_changes_to_a_free_dns_label() {
    let (store, who) = shop();
    let trusted = cloud();
    store
        .write_trusted(&who, &add(None, None), &trusted)
        .unwrap();
    let staging = AddDomain {
        environment: at(Some("staging")),
        ..add(None, None)
    };
    store.write_trusted(&who, &staging, &trusted).unwrap();

    let set = store
        .write_trusted(&who, &set_prefix(None, "shop"), &trusted)
        .unwrap();
    assert_eq!(set.domain.shown(), "shop.acme.ployz.app");
    assert_eq!(set.staged.len(), 1);
    let refused = |prefix: &str, trusted: &Trusted| {
        store
            .write_trusted(&who, &set_prefix(Some("staging"), prefix), trusted)
            .unwrap_err()
    };
    // A prefix is one lowercase DNS label, checked as it is read.
    for invalid in ["-shop", "Shop", "a.b"] {
        assert!(
            ployz_core::DomainPrefix::parse(invalid).is_err(),
            "{invalid}"
        );
    }
    // Unique in the Organization, and against what another Namespace publishes.
    assert_eq!(refused("shop", &trusted).code, RpcErrorCode::Conflict);
    let orphan = refused(
        "old",
        &publishing("old.acme.ployz.app", "gone-production", "web"),
    );
    assert_eq!(orphan.code, RpcErrorCode::Conflict);
    assert_eq!(
        orphan.details["next"],
        "ployz server clean --namespace gone-production --confirm gone-production"
    );
    assert!(
        store
            .write_trusted(&who, &set_prefix(None, "shop"), &trusted)
            .unwrap()
            .staged
            .is_empty()
    );
    // One edit sets the port too; leaving it out keeps it, and clearing it keeps
    // the prefix.
    let port = |port| SetGeneratedDomain {
        port: Some(port),
        ..set_prefix(None, "shop")
    };
    let set = store
        .write_trusted(&who, &port(Some(8080)), &trusted)
        .unwrap();
    assert_eq!(set.domain.port, Some(8080));
    let kept = store
        .write_trusted(&who, &set_prefix(None, "shop"), &trusted)
        .unwrap();
    assert_eq!((kept.domain.port, kept.staged.len()), (Some(8080), 0));
    let cleared = store.write_trusted(&who, &port(None), &trusted).unwrap();
    assert_eq!(cleared.staged.len(), 1);
    assert_eq!(cleared.domain.port, None);
    assert_eq!(cleared.domain.shown(), "shop.acme.ployz.app");
    let gated = login(json!({ "only": ["/ghost/*"] }));
    let set_login = |value| SetGeneratedDomain {
        login: Some(value),
        ..set_prefix(None, "shop")
    };
    let required = store
        .write_trusted(&who, &set_login(Some(gated.clone())), &trusted)
        .unwrap();
    assert_eq!(
        (required.domain.login.clone(), required.staged.len()),
        (Some(gated.clone()), 1)
    );
    let kept = store
        .write_trusted(&who, &set_prefix(None, "shop"), &trusted)
        .unwrap();
    assert_eq!(
        (kept.domain.login, kept.staged.len()),
        (Some(gated.clone()), 0)
    );
    let readded = store
        .write_trusted(&who, &add(None, Some(8080)), &trusted)
        .unwrap();
    assert_eq!(readded.written.domain.login, Some(gated));
    let removed = store
        .write_trusted(&who, &set_login(None), &trusted)
        .unwrap();
    assert_eq!((removed.domain.login, removed.staged.len()), (None, 1));
}

#[test]
fn a_generated_hostname_longer_than_a_hostname_is_refused_when_its_prefix_is_chosen() {
    let (store, who) = shop();
    let mut trusted = cloud();
    // 245 characters: `web` fits under it, a 10-character prefix makes 256.
    let cluster = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(53)
    );
    trusted.domains.cluster_domain.as_mut().unwrap().name = host(&cluster);
    let added = store
        .write_trusted(&who, &add(None, None), &trusted)
        .unwrap();
    assert_eq!(added.written.domain.shown(), format!("web.{cluster}"));

    let long = "abcdefghij";
    for refused in [
        store
            .write_trusted(&who, &set_prefix(None, long), &trusted)
            .unwrap_err(),
        store
            .write_trusted(&who, &add_prefix(long), &trusted)
            .unwrap_err(),
    ] {
        assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{refused:?}");
        assert!(refused.message.contains("253"), "{refused:?}");
        assert_eq!(refused.details["hostname"], format!("{long}.{cluster}"));
    }
    assert_eq!(
        rows(&store, &who, &trusted)
            .iter()
            .map(|row| row.domain.shown().to_owned())
            .collect::<Vec<_>>(),
        [format!("web.{cluster}")]
    );
}

/// A Copy adds its name to each generated prefix it copies, so a hostname that fits
/// its source can be too long in the Copy: refused when the Copy is made, not at Deploy.
#[test]
fn a_copy_whose_name_makes_a_generated_hostname_too_long_is_refused() {
    let (store, who) = shop();
    let mut trusted = cloud();
    // 245 characters: `web.` fits under it, `web-fixit.` makes 255.
    let cluster = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(53)
    );
    trusted.domains.cluster_domain.as_mut().unwrap().name = host(&cluster);
    store
        .write_trusted(&who, &add(None, None), &trusted)
        .unwrap();
    let copy = |name: &str| ployz_store::CreateEnvironment {
        id: EnvironmentId::parse(
            uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, name.as_bytes()).to_string(),
        )
        .unwrap(),
        project: None,
        name: EnvironmentName::parse(name).unwrap(),
        region: None,
        from: Some(EnvironmentName::parse("production").unwrap()),
    };

    let refused = store
        .write_trusted(&who, &copy("fixit"), &trusted)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{refused:?}");
    assert!(refused.message.contains("253"), "{refused:?}");
    assert!(
        refused.message.contains("shorter Environment name"),
        "{refused:?}"
    );
    assert_eq!(refused.details["hostname"], format!("web-fixit.{cluster}"));

    store.write_trusted(&who, &copy("fix"), &trusted).unwrap();
    store.write(&who, &copy("fixit")).unwrap();
}

/// A Copy's name can make a copied subdomain longer than a DNS label: refused with
/// the subdomain and what to shorten, not as an invalid prefix.
#[test]
fn a_copy_whose_name_makes_a_generated_subdomain_too_long_is_refused() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add_prefix("abcdefghijkl"), &cloud())
        .unwrap();
    let copy = |name: &str| ployz_store::CreateEnvironment {
        id: EnvironmentId::parse(
            uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, name.as_bytes()).to_string(),
        )
        .unwrap(),
        project: None,
        name: EnvironmentName::parse(name).unwrap(),
        region: None,
        from: Some(EnvironmentName::parse("production").unwrap()),
    };

    // `abcdefghijkl-` and 51 characters make 64.
    let long = "n".repeat(51);
    let refused = store.write(&who, &copy(&long)).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{refused:?}");
    assert_eq!(
        refused.message,
        format!(
            "abcdefghijkl-{long} is 64 characters, over a subdomain's 63: choose a shorter Environment name"
        )
    );
    assert_eq!(refused.details["prefix"], format!("abcdefghijkl-{long}"));

    store.write(&who, &copy(&"n".repeat(50))).unwrap();
}

/// A Copy adds its name to each generated prefix it copies, so the hostname it makes
/// can be a custom domain another Service holds: refused when the Copy is made, as
/// adding that prefix would be.
#[test]
fn a_copy_whose_name_makes_a_generated_hostname_a_custom_domain_is_refused() {
    let (store, who) = shop();
    let mut trusted = cloud();
    trusted.domains.cluster_domain.as_mut().unwrap().name = host("acme-apps.com");
    trusted.domains.tunnel = Some(TunnelEvidence {
        target: host("0a1b2c.cfargotunnel.com"),
        reached: Vec::new(),
    });
    store
        .write_trusted(&who, &add(None, None), &trusted)
        .unwrap();
    let staging = AddDomain {
        environment: at(Some("staging")),
        ..add(Some("web-feature.acme-apps.com"), None)
    };
    store.write_trusted(&who, &staging, &trusted).unwrap();
    let copy = |name: &str| ployz_store::CreateEnvironment {
        id: EnvironmentId::parse(
            uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, name.as_bytes()).to_string(),
        )
        .unwrap(),
        project: None,
        name: EnvironmentName::parse(name).unwrap(),
        region: None,
        from: Some(EnvironmentName::parse("production").unwrap()),
    };

    let refused = store
        .write_trusted(&who, &copy("feature"), &trusted)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
    assert_eq!(
        refused.message,
        "web-feature.acme-apps.com is already the custom domain of web in shop/staging"
    );
    assert_eq!(refused.details["hostname"], "web-feature.acme-apps.com");

    store.write_trusted(&who, &copy("fix"), &trusted).unwrap();
}

/// The Namespace view says what produced each hostname Applied State serves, so a
/// switch of the Cluster's Door tells a custom domain from a generated one by the
/// Deployment that put it there, not by Working State, which may have dropped it since.
#[test]
fn a_namespace_lists_the_routes_it_serves_by_what_produced_them() {
    let (store, who) = shop();
    let trusted = cloud();
    store
        .write_trusted(&who, &add(None, None), &trusted)
        .unwrap();
    store
        .write_trusted(&who, &add(Some("shop.example.org"), None), &trusted)
        .unwrap();
    let query = ployz_store::NamespaceQuery::default();
    assert_eq!(store.read(&who, &query).unwrap().routes, Some(Vec::new()));
    admit(&store, &who, 1, &trusted).unwrap();
    apply(&store, 1);
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "shop.example.org".into(),
            },
            &trusted,
        )
        .unwrap();
    let web = ServiceName::parse("web").unwrap();
    assert_eq!(
        store.read(&who, &query).unwrap().routes,
        Some(vec![
            ployz_store::AppliedRoute {
                hostname: host("shop.example.org"),
                service: web.clone(),
                kind: ployz_store::RouteKind::Custom,
            },
            ployz_store::AppliedRoute {
                hostname: host("web.acme.ployz.app"),
                service: web,
                kind: ployz_store::RouteKind::Generated,
            },
        ])
    );
}

#[test]
fn a_new_generated_prefix_avoids_published_hostnames() {
    let (store, who) = shop();
    let added = store
        .write_trusted(
            &who,
            &add(None, None),
            &publishing("web.acme.ployz.app", "gone-production", "web"),
        )
        .unwrap();
    assert_eq!(added.written.domain.shown(), "web-2.acme.ployz.app");
}

#[test]
fn a_deploy_refuses_a_hostname_another_namespace_publishes_naming_its_owner() {
    let (store, who) = shop();
    let trusted = cloud();
    store
        .write_trusted(&who, &add(None, None), &trusted)
        .unwrap();
    // Staging deployed once, so its Namespace is reserved.
    let staging = Command::Admit(Admit::Deploy(Deploy {
        id: deployment(1),
        environment: at(Some("staging")),
        services: Vec::new(),
        version: None,
        upload: None,
        accept_volume_loss: Vec::new(),
        message: None,
        prune: false,
        no_prune: false,
        versions: Vec::new(),
        copies: Vec::new(),
        recreate: Vec::new(),
        rule: None,
        at: Default::default(),
        selected: Vec::new(),
    }));
    store.write_trusted(&who, &staging, &trusted).unwrap();
    let refused = admit(
        &store,
        &who,
        2,
        &publishing("web.acme.ployz.app", "shop-staging", "web"),
    )
    .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "web.acme.ployz.app is already published by web in shop/staging"
    );
    // Its own Namespace publishing it is no clash.
    admit(
        &store,
        &who,
        2,
        &publishing("web.acme.ployz.app", "shop-production", "web"),
    )
    .unwrap();
}

#[test]
fn a_renamed_project_reads_by_its_new_name() {
    let (store, who) = shop();
    let renamed = store
        .write(
            &who,
            &RenameProject {
                project: ProjectName::parse("shop").unwrap(),
                name: ProjectName::parse("store").unwrap(),
            },
        )
        .unwrap();
    assert_eq!(renamed.name.as_str(), "store");
    let namespace = store
        .read(&who, &ployz_store::NamespaceQuery::default())
        .unwrap();
    assert_eq!(namespace.environment.project.as_str(), "store");
    // Nothing deployed yet: it takes a Namespace by the new name.
    assert_eq!(namespace.namespace.as_str(), "store-production");
    let back = RenameProject {
        project: ProjectName::parse("store").unwrap(),
        name: ProjectName::parse("store").unwrap(),
    };
    assert_eq!(store.write(&who, &back).unwrap().name.as_str(), "store");
    let missing = RenameProject {
        project: ProjectName::parse("shop").unwrap(),
        name: ProjectName::parse("store").unwrap(),
    };
    assert_eq!(
        store.write(&who, &missing).unwrap_err().code,
        RpcErrorCode::NotFound
    );
}

/// `cloud()` behind a Cloudflare Tunnel, with `acme-apps.com` as the zone.
fn tunnel() -> Trusted {
    let mut trusted = cloud();
    trusted.domains.cluster_domain.as_mut().unwrap().name = host("acme-apps.com");
    trusted.domains.tunnel = Some(TunnelEvidence {
        target: host("0a1b2c.cfargotunnel.com"),
        reached: Vec::new(),
    });
    trusted
}

/// A Door switch changes the Cluster Domain without a Deployment of a Service that
/// has no generated name to move, so the one its last Deployment froze is stale: a
/// write checks its names under the Cluster Domain Cloud knows now.
#[test]
fn a_generated_prefix_is_checked_under_the_cluster_domain_cloud_knows_now() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(Some("web.acme-apps.com"), None), &tunnel())
        .unwrap();
    admit(&store, &who, 1, &tunnel()).unwrap();
    apply(&store, 1);

    let added = store
        .write_trusted(&who, &add_prefix("web"), &cloud())
        .unwrap();
    assert_eq!(added.written.domain.shown(), "web.acme.ployz.app");
}

/// A restore brings a generated prefix back into Working State like an add does: refused
/// when another Service took its hostname as a custom domain since, in an Environment
/// that never deployed too.
#[test]
fn a_restored_generated_prefix_never_takes_a_hostname_a_custom_domain_holds() {
    let (store, who) = shop();
    let trusted = tunnel();
    store
        .write_trusted(&who, &add_prefix("web"), &trusted)
        .unwrap();
    let saved = store
        .write_trusted(
            &who,
            &Publish {
                id: None,
                environment: at(None),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            },
            &trusted,
        )
        .unwrap()
        .saved
        .unwrap();
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: at(None),
                domain: "web".into(),
            },
            &trusted,
        )
        .unwrap();
    store
        .write_trusted(
            &who,
            &AddDomain {
                environment: at(Some("staging")),
                ..add(Some("web.acme-apps.com"), None)
            },
            &trusted,
        )
        .unwrap();

    let preview = ployz_store::HistoryPreviewQuery {
        environment: at(None),
        revision: saved,
        action: ployz_store::HistoryAction::Restore,
        change: None,
    };
    let refused = store.read_trusted(&who, &preview, &trusted).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
    assert_eq!(
        refused.message,
        "web.acme-apps.com is already the custom domain of web in shop/staging"
    );
    let diff: DiffView = store
        .read_trusted(&who, &DiffQuery::default(), &trusted)
        .unwrap();
    let stage = ployz_store::StageHistory {
        environment: at(None),
        revision: saved,
        action: ployz_store::HistoryAction::Restore,
        change: None,
        version: diff.version,
        accept_overwrite: true,
    };
    let refused = store.write_trusted(&who, &stage, &trusted).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");

    let discard = ployz_store::Discard {
        paths: Vec::new(),
        environment: at(None),
        target: Some(ployz_store::DiscardTarget::Saved),
        path: None,
        version: None,
    };
    let refused = store.write_trusted(&who, &discard, &trusted).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
    assert_eq!(refused.details["hostname"], "web.acme-apps.com");
}

fn reapply(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    services: &[&str],
    trusted: &Trusted,
) -> Result<Written, ployz_core::RpcError> {
    store.write_trusted(
        who,
        &Command::Admit(Admit::Reapply(Reapply {
            versions: Vec::new(),
            id: deployment(n),
            environment: EnvironmentRef::default(),
            services: services
                .iter()
                .map(|name| ServiceName::parse(*name).unwrap())
                .collect(),
            message: None,
        })),
        trusted,
    )
}

fn edit(store: &ConfigStore, who: &Actor, path: &str, value: &str) {
    let command: Command = serde_json::from_value(
        json!({ "command": "edit", "changes": [{ "op": "set", "path": path, "value": value }] }),
    )
    .unwrap();
    store.write(who, &command).unwrap();
}

/// What `intent` ships of `service`: the hostnames it serves and its variables' names.
fn shipped(intent: &ployz_core::DeployIntent, service: &str) -> (Vec<String>, Vec<String>) {
    let intent = serde_json::to_value(intent).unwrap();
    let spec = intent["target"]
        .as_array()
        .unwrap()
        .iter()
        .find(|spec| spec["name"] == service)
        .unwrap_or_else(|| panic!("{service} isn't in {intent}"))
        .clone();
    let mut hostnames: Vec<String> = spec["ports"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|port| port["hostname"].as_str().map(str::to_owned))
        .collect();
    hostnames.sort();
    let mut env: Vec<String> = spec["container"]["environment"]
        .as_object()
        .map_or_else(Vec::new, |env| env.keys().cloned().collect());
    env.sort();
    (hostnames, env)
}

/// `web` deployed under the Cluster Domain's Hosted source with a generated and a
/// custom domain and a variable, then the custom one removed and saved, and
/// another variable added.
fn web_with_staged_edits() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add_prefix("web"), &cloud())
        .unwrap();
    store
        .write_trusted(&who, &add(Some("shop.example.org"), Some(80)), &cloud())
        .unwrap();
    edit(&store, &who, "web.env.KEPT", "1");
    admit(&store, &who, 1, &cloud()).unwrap();
    apply(&store, 1);
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "shop.example.org".into(),
            },
            &cloud(),
        )
        .unwrap();
    store
        .write(
            &who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            },
        )
        .unwrap();
    edit(&store, &who, "web.env.MODE", "new");
    (store, who)
}

#[test]
fn a_reapply_ships_what_runs_under_the_cluster_domain_now() {
    let (store, who) = web_with_staged_edits();
    let staged: DiffView = store.read(&who, &DiffQuery::default()).unwrap();

    let reapplied = reapply(&store, &who, 2, &["web"], &tunnel()).unwrap();
    let Written::Deployment(summary) = reapplied else {
        panic!("{reapplied:?}");
    };
    assert_eq!(summary.saved.0, 1, "it ships the revision web runs");
    let (hostnames, env) = shipped(&apply(&store, 2), "web");
    assert_eq!(hostnames, ["shop.example.org", "web.acme-apps.com"]);
    assert!(
        env.contains(&"KEPT".to_owned()) && !env.contains(&"MODE".to_owned()),
        "{env:?}"
    );
    let after: DiffView = store.read(&who, &DiffQuery::default()).unwrap();
    assert_eq!(
        (after.saved, after.changes),
        (staged.saved, staged.changes),
        "what was staged is still staged"
    );
}

/// `web`, with a generated domain, referencing `worker`, both deployed.
fn web_referencing_worker() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(6)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some("redis:7".into()),
                template: None,
            },
        )
        .unwrap();
    store
        .write_trusted(&who, &add_prefix("web"), &cloud())
        .unwrap();
    edit(
        &store,
        &who,
        "web.env.WORKER",
        "${{ worker.PLOYZ_PRIVATE_DOMAIN }}",
    );
    admit(&store, &who, 1, &cloud()).unwrap();
    apply_service(&store, 1, &["web", "worker"]);
    (store, who)
}

#[test]
fn a_reapply_refuses_a_revision_that_ships_a_referenced_service_otherwise_than_it_runs() {
    let (store, who) = web_referencing_worker();
    edit(&store, &who, "web.env.MODE", "new");
    edit(&store, &who, "worker.env.LEVEL", "2");
    store
        .write_trusted(
            &who,
            &Command::Admit(Admit::Deploy(Deploy {
                id: deployment(2),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("worker").unwrap()],
                version: None,
                upload: None,
                accept_volume_loss: Vec::new(),
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            })),
            &cloud(),
        )
        .unwrap();
    apply_service(&store, 2, &["worker"]);

    let refused = reapply(&store, &who, 3, &["web"], &tunnel()).unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (
            RpcErrorCode::Conflict,
            "web can't redeploy as it runs now. Deploy production or discard its changes, then try again."
        )
    );
}

#[test]
fn a_reapply_ships_a_referenced_service_only_as_it_runs() {
    let (store, who) = web_referencing_worker();
    edit(&store, &who, "worker.env.LEVEL", "2");
    store
        .write(
            &who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            },
        )
        .unwrap();

    let Written::Deployment(summary) = reapply(&store, &who, 2, &["web"], &tunnel()).unwrap()
    else {
        panic!("not a Deployment");
    };
    assert_eq!(
        summary.saved.0, 1,
        "the latest revision ships worker otherwise"
    );
    let intent = apply(&store, 2);
    assert_eq!(shipped(&intent, "web").0, ["web.acme-apps.com"]);
    assert!(!shipped(&intent, "worker").1.contains(&"LEVEL".to_owned()));
}

#[test]
fn a_reapply_waits_for_a_deployment_in_flight() {
    let (store, who) = web_with_staged_edits();
    admit(&store, &who, 2, &cloud()).unwrap();
    let refused = reapply(&store, &who, 3, &["web"], &tunnel()).unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (
            RpcErrorCode::Conflict,
            "#2 is still deploying. Wait for it to finish, then try again."
        )
    );
}

#[test]
fn only_the_stores_own_automation_reapplies_and_only_what_runs() {
    let (store, who) = web_with_staged_edits();
    let person = Actor {
        principal: Some(ployz_store::Principal::parse("user:ada").unwrap()),
        ..who.clone()
    };
    let refused = reapply(&store, &person, 2, &["web"], &tunnel()).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    let refused = reapply(&store, &who, 2, &["api"], &tunnel()).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::NotFound, "{refused:?}");
}

fn signed(trusted: Trusted) -> Trusted {
    Trusted {
        runs_signed: true,
        ..trusted
    }
}

fn version(
    service: &str,
    digest: ployz_core::authority::PayloadDigest,
) -> ployz_store::PostedVersion {
    use ployz_core::authority::{ServiceVersion, Signed, Signer, SignerKey, Timestamp};
    let signer = Signer::from_seed(&[8; 32]);
    let statement = Signed::sign(
        &ServiceVersion {
            forget_older: false,
            cluster: ployz_core::SealingPublicKey::from_bytes([9; 32]),
            namespace: ployz_core::Namespace::parse("shop-production").unwrap(),
            service: ServiceName::parse(service).unwrap(),
            digest,
            signed_at: Timestamp::now(),
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
            parent: None,
            from: None,
        },
        &signer,
    )
    .unwrap();
    ployz_store::PostedVersion {
        statement,
        pin: None,
        births: Default::default(),
        source: None,
    }
}

#[test]
fn a_reapply_nothing_signed_is_refused_before_it_queues() {
    let (store, who) = web_with_staged_edits();
    let refused = reapply(&store, &who, 2, &["web"], &signed(tunnel())).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert_eq!(refused.details["unsigned"][0]["service"], "web");
    assert_eq!(
        refused.message,
        "Nothing signed what web would run now, so no server would start it. Nothing was deployed."
    );
    let Written::Deployment(queued) = reapply(&store, &who, 3, &["web"], &tunnel()).unwrap() else {
        panic!("a reapply nothing refuses queues");
    };
    assert_eq!(queued.number, Some(2), "the refused reapply took no number");
}

#[test]
fn a_reapply_admits_under_versions_signed_for_its_plan() {
    let (store, who) = web_with_staged_edits();
    let trusted = signed(tunnel());
    let web = ServiceName::parse("web").unwrap();
    let plan = store
        .read_trusted(
            &who,
            &PlanQuery {
                reapply: vec![web.clone()],
                target: true,
                ..PlanQuery::default()
            },
            &trusted,
        )
        .unwrap();
    assert_eq!(
        plan.unsigned
            .iter()
            .map(|unsigned| unsigned.service.as_str())
            .collect::<Vec<_>>(),
        ["web"]
    );
    let spec = plan
        .target
        .unwrap()
        .into_iter()
        .find(|spec| spec.name == web)
        .unwrap();
    assert!(
        spec.ports.iter().any(|port| matches!(port,
            ployz_core::PortPublication::Ingress { hostname, .. } if hostname.as_str() == "web.acme-apps.com")),
        "the plan lowers web under the Cluster Domain it switches to: {:?}",
        spec.ports
    );
    let digest = ployz_core::authority::PayloadDigest::of(&spec, &plan.namespace).unwrap();
    assert_eq!(plan.sends.get(&web), Some(&digest));
    let reapply = |id: u8, signed: ployz_core::authority::PayloadDigest| {
        store.write_trusted(
            &who,
            &Command::Admit(Admit::Reapply(Reapply {
                versions: vec![version("web", signed)],
                id: deployment(id),
                environment: EnvironmentRef::default(),
                services: vec![web.clone()],
                message: None,
            })),
            &trusted,
        )
    };
    let mut other = spec;
    other.container.image = "nginx:2".into();
    let stale = ployz_core::authority::PayloadDigest::of(&other, &plan.namespace).unwrap();
    let refused = reapply(2, stale).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    let admitted = reapply(3, digest).unwrap();
    assert!(matches!(admitted, Written::Deployment(_)), "{admitted:?}");
}

#[test]
fn a_redeploy_of_a_deploy_nothing_signed_is_refused_before_it_queues() {
    let (store, who) = web_referencing_worker();
    let refused = store
        .write_trusted(
            &who,
            &Command::Admit(Admit::Retry(Retry {
                id: deployment(2),
                deployment: deployment(1),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            })),
            &signed(cloud()),
        )
        .unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    let unsigned: Vec<&str> = refused.details["unsigned"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unsigned| unsigned["service"].as_str().unwrap())
        .collect();
    assert_eq!(unsigned, ["web", "worker"]);
}

fn deploy_only(store: &ConfigStore, who: &Actor, n: u8, service: &str) {
    store
        .write_trusted(
            who,
            &Command::Admit(Admit::Deploy(Deploy {
                id: deployment(n),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse(service).unwrap()],
                version: None,
                upload: None,
                accept_volume_loss: Vec::new(),
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            })),
            &cloud(),
        )
        .unwrap();
    apply_service(store, n, &[service]);
}

fn save(store: &ConfigStore, who: &Actor) {
    store
        .write(
            who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            },
        )
        .unwrap();
}

#[test]
fn a_reapply_finds_what_runs_in_a_revision_no_deployment_shipped() {
    let (store, who) = web_referencing_worker();
    edit(&store, &who, "web.env.MODE", "new");
    edit(&store, &who, "worker.env.LEVEL", "2");
    deploy_only(&store, &who, 2, "worker");
    let unset: Command = serde_json::from_value(
        json!({ "command": "edit", "changes": [{ "op": "unset", "path": "web.env.MODE" }] }),
    )
    .unwrap();
    store.write(&who, &unset).unwrap();
    save(&store, &who);
    edit(&store, &who, "web.env.MODE", "new");
    save(&store, &who);

    let Written::Deployment(summary) = reapply(&store, &who, 3, &["web"], &tunnel()).unwrap()
    else {
        panic!("not a Deployment");
    };
    assert_eq!(
        summary.saved.0, 3,
        "revision 3 holds web and worker as they run"
    );
    let intent = apply(&store, 3);
    assert!(!shipped(&intent, "web").1.contains(&"MODE".to_owned()));
    assert!(shipped(&intent, "worker").1.contains(&"LEVEL".to_owned()));
}

/// `web` and `worker`, each with a generated domain, edited, and only `web` deployed
/// since: no Saved revision holds both as they run.
fn web_and_worker_on_different_revisions() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(6)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some("redis:7".into()),
                template: None,
            },
        )
        .unwrap();
    store
        .write_trusted(&who, &add_prefix("web"), &cloud())
        .unwrap();
    store
        .write_trusted(
            &who,
            &AddDomain {
                service: ServiceName::parse("worker").unwrap(),
                ..add_prefix("worker")
            },
            &cloud(),
        )
        .unwrap();
    admit(&store, &who, 1, &cloud()).unwrap();
    apply_service(&store, 1, &["web", "worker"]);
    edit(&store, &who, "web.env.MODE", "new");
    edit(&store, &who, "worker.env.LEVEL", "2");
    deploy_only(&store, &who, 2, "web");
    (store, who)
}

#[test]
fn services_that_run_different_revisions_reapply_one_at_a_time() {
    let (store, who) = web_and_worker_on_different_revisions();
    let refused = reapply(&store, &who, 3, &["web", "worker"], &tunnel()).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");

    let Written::Deployment(web) = reapply(&store, &who, 3, &["web"], &tunnel()).unwrap() else {
        panic!("not a Deployment");
    };
    assert_eq!(web.saved.0, 2);
    assert!(
        shipped(&apply(&store, 3), "web")
            .1
            .contains(&"MODE".to_owned())
    );
    let Written::Deployment(worker) = reapply(&store, &who, 4, &["worker"], &tunnel()).unwrap()
    else {
        panic!("not a Deployment");
    };
    assert_eq!(worker.saved.0, 1);
    let intent = apply_service(&store, 4, &["worker"]);
    assert_eq!(shipped(&intent, "worker").0, ["worker.acme-apps.com"]);
    assert!(!shipped(&intent, "worker").1.contains(&"LEVEL".to_owned()));
}

#[test]
fn a_reapply_checks_only_the_hostnames_it_ships() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(6)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some("redis:7".into()),
                template: None,
            },
        )
        .unwrap();
    store
        .write_trusted(&who, &add_prefix("web"), &cloud())
        .unwrap();
    store
        .write_trusted(
            &who,
            &AddDomain {
                service: ServiceName::parse("worker").unwrap(),
                ..add(Some("released.example.org"), Some(80))
            },
            &cloud(),
        )
        .unwrap();
    admit(&store, &who, 1, &cloud()).unwrap();
    apply_service(&store, 1, &["web", "worker"]);
    edit(&store, &who, "web.env.MODE", "staged");
    store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "released.example.org".into(),
            },
            &cloud(),
        )
        .unwrap();
    deploy_only(&store, &who, 2, "worker");
    let mut elsewhere = tunnel();
    elsewhere.domains.published.push(PublishedHostname {
        hostname: host("released.example.org"),
        namespace: ployz_core::Namespace::parse("another-production").unwrap(),
        service: ServiceName::parse("other").unwrap(),
    });

    let Written::Deployment(summary) = reapply(&store, &who, 3, &["web"], &elsewhere).unwrap()
    else {
        panic!("not a Deployment");
    };
    assert_eq!((summary.saved.0, summary.ships.len()), (1, 1));
}

#[test]
fn a_reapply_checks_the_hostnames_of_a_referenced_service_it_hands_the_runner() {
    let (store, who) = web_referencing_worker();
    store
        .write_trusted(
            &who,
            &AddDomain {
                service: ServiceName::parse("worker").unwrap(),
                ..add(Some("worker.example.org"), Some(80))
            },
            &cloud(),
        )
        .unwrap();
    admit(&store, &who, 2, &cloud()).unwrap();
    apply_service(&store, 2, &["web", "worker"]);
    let mut elsewhere = tunnel();
    elsewhere.domains.published.push(PublishedHostname {
        hostname: host("worker.example.org"),
        namespace: ployz_core::Namespace::parse("another-production").unwrap(),
        service: ServiceName::parse("other").unwrap(),
    });

    let refused = reapply(&store, &who, 3, &["web"], &elsewhere).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
}

#[test]
fn a_deploy_with_generated_domains_and_no_cluster_domain_says_how_to_remove_them() {
    let (store, who) = shop();
    store
        .write_trusted(&who, &add(None, None), &Trusted::default())
        .unwrap();
    let refused = store
        .write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                id: DeploymentId::parse("00000000-0000-4000-8000-000000000199").unwrap(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version: None,
                upload: None,
                accept_volume_loss: Vec::new(),
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            }),
            &Trusted::default(),
        )
        .unwrap_err();
    assert_eq!(
        refused.details["next"],
        "ployz domain rm web --project shop --env production"
    );
}

#[test]
fn public_domain_resolves_with_custom_over_generated_precedence_and_across_services_and_configs() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(6)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some("redis:7".into()),
                template: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateConfig {
                id: ployz_store::ConfigId::parse(uuid(7)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_core::ConfigName::parse("app-cfg").unwrap(),
                mounts: vec![ployz_store::ConfigMountAt {
                    service: ServiceName::parse("worker").unwrap(),
                    dir: "/etc/app".into(),
                }],
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::PutConfigFile {
                environment: EnvironmentRef::default(),
                config: ployz_core::ConfigName::parse("app-cfg").unwrap(),
                file: ployz_core::ConfigFileName::parse("public.txt").unwrap(),
                content: "url=https://${{ web.PLOYZ_PUBLIC_DOMAIN }}/hook".into(),
                mode: None,
                uid: None,
                gid: None,
            },
        )
        .unwrap();

    // Private service: Edit is not refused, Diff reports BrokenReference, Deploy omits the var.
    edit(
        &store,
        &who,
        "web.env.WEBHOOK_URL",
        "https://${{ PLOYZ_PUBLIC_DOMAIN }}/",
    );
    edit(
        &store,
        &who,
        "worker.env.WEB_URL",
        "https://${{ web.PLOYZ_PUBLIC_DOMAIN }}",
    );
    let diff: DiffView = store.read(&who, &DiffQuery::default()).unwrap();
    assert_eq!(diff.broken.len(), 3, "{:?}", diff.broken);
    assert!(diff.broken.iter().all(|reference| {
        reference.reads == "PLOYZ_PUBLIC_DOMAIN"
            && reference.missing
                == ployz_store::Missing::Variable {
                    from: ServiceName::parse("web").unwrap(),
                }
    }));

    admit(&store, &who, 1, &cloud()).unwrap();
    let runner = RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&deployment(1), &runner).unwrap();
    let web_env = &claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap()
        .container
        .environment;
    assert!(!web_env.contains_key("WEBHOOK_URL"));
    assert!(claimed.deployment.warnings.iter().any(|warning| matches!(
        warning,
        ployz_store::DeploymentWarning::NotSet {
            variable,
            broken: true,
            ..
        } if variable == "WEBHOOK_URL"
    )));
    store
        .record(
            &deployment(1),
            &runner,
            RunEvidence::NotExecuted("test".into()),
        )
        .unwrap();

    // Generated domain clears broken refs and expands to the generated hostname everywhere.
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    let diff: DiffView = store.read(&who, &DiffQuery::default()).unwrap();
    assert!(diff.broken.is_empty(), "{:?}", diff.broken);

    admit(&store, &who, 2, &cloud()).unwrap();
    let claimed = store.claim(&deployment(2), &runner).unwrap();
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    let worker = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "worker")
        .unwrap();
    assert_eq!(
        web.container.environment["WEBHOOK_URL"],
        ployz_core::EnvValue::Text("https://web.acme.ployz.app/".into())
    );
    assert_eq!(
        worker.container.environment["WEB_URL"],
        ployz_core::EnvValue::Text("https://web.acme.ployz.app".into())
    );
    assert_eq!(
        worker.configs()[0].content,
        b"url=https://web.acme.ployz.app/hook"
    );
    store
        .record(
            &deployment(2),
            &runner,
            RunEvidence::NotExecuted("test".into()),
        )
        .unwrap();

    // Custom domain takes precedence over the generated domain.
    store
        .write_trusted(&who, &add(Some("zz.example.com"), None), &cloud())
        .unwrap();
    admit(&store, &who, 3, &cloud()).unwrap();
    let claimed = store.claim(&deployment(3), &runner).unwrap();
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    let worker = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "worker")
        .unwrap();
    assert_eq!(
        web.container.environment["WEBHOOK_URL"],
        ployz_core::EnvValue::Text("https://zz.example.com/".into())
    );
    assert_eq!(
        worker.container.environment["WEB_URL"],
        ployz_core::EnvValue::Text("https://zz.example.com".into())
    );
    assert_eq!(
        worker.configs()[0].content,
        b"url=https://zz.example.com/hook"
    );
}

#[test]
fn removing_the_last_domain_reports_broken_public_domain_references() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(6)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some("redis:7".into()),
                template: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateConfig {
                id: ployz_store::ConfigId::parse(uuid(7)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_core::ConfigName::parse("app-cfg").unwrap(),
                mounts: vec![ployz_store::ConfigMountAt {
                    service: ServiceName::parse("worker").unwrap(),
                    dir: "/etc/app".into(),
                }],
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::PutConfigFile {
                environment: EnvironmentRef::default(),
                config: ployz_core::ConfigName::parse("app-cfg").unwrap(),
                file: ployz_core::ConfigFileName::parse("public.txt").unwrap(),
                content: "host=${{ web.PLOYZ_PUBLIC_DOMAIN }}".into(),
                mode: None,
                uid: None,
                gid: None,
            },
        )
        .unwrap();
    store
        .write_trusted(&who, &add(None, None), &cloud())
        .unwrap();
    store
        .write_trusted(&who, &add(Some("app.example.com"), None), &cloud())
        .unwrap();
    edit(
        &store,
        &who,
        "web.env.SELF_URL",
        "https://${{ PLOYZ_PUBLIC_DOMAIN }}",
    );
    edit(
        &store,
        &who,
        "worker.env.WEB_URL",
        "https://${{ web.PLOYZ_PUBLIC_DOMAIN }}",
    );

    // Removing one domain while another remains leaves no broken reference.
    let first = store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "app.example.com".into(),
            },
            &cloud(),
        )
        .unwrap();
    assert!(first.broken.is_empty(), "{:?}", first.broken);

    // Removing the last domain reports self, cross-service, and Config file references.
    let last = store
        .write_trusted(
            &who,
            &RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: "web".into(),
            },
            &cloud(),
        )
        .unwrap();
    assert_eq!(last.broken.len(), 3, "{:?}", last.broken);
    let diff: DiffView = store.read(&who, &DiffQuery::default()).unwrap();
    assert_eq!(diff.broken, last.broken);
}

#[test]
fn a_new_domain_beside_one_behind_the_login_starts_behind_it_unless_told_otherwise() {
    let (store, who) = shop();
    let gate = login(json!({ "open": ["/webhook/*"] }));
    store
        .write_trusted(
            &who,
            &AddDomain {
                login: Some(Some(gate.clone())),
                ..add(None, None)
            },
            &cloud(),
        )
        .unwrap();
    let copied = store
        .write_trusted(&who, &add(Some("app.example.com"), None), &cloud())
        .unwrap();
    assert_eq!(copied.written.domain.login, Some(gate.clone()));
    assert_eq!(copied.gated_by.as_deref(), Some("web.acme.ployz.app"));
    let public = store
        .write_trusted(
            &who,
            &AddDomain {
                login: Some(None),
                ..add(Some("hooks.example.com"), None)
            },
            &cloud(),
        )
        .unwrap();
    assert_eq!(public.written.domain.login, None);
    assert_eq!(public.gated_by.as_deref(), Some("web.acme.ployz.app"));
    let generated = store
        .write_trusted(&who, &add_prefix("shop"), &cloud())
        .unwrap();
    assert_eq!(generated.written.domain.login, Some(gate));
    store
        .write_trusted(
            &who,
            &AddDomain {
                login: Some(None),
                ..add_prefix("open")
            },
            &cloud(),
        )
        .unwrap();
    let again = store
        .write_trusted(&who, &add(Some("hooks.example.com"), Some(3000)), &cloud())
        .unwrap();
    assert_eq!((again.written.domain.login, again.gated_by), (None, None));

    let diff: DiffView = store
        .read_trusted(&who, &DiffQuery::default(), &cloud())
        .unwrap();
    let public: Vec<&String> = (diff.changes.iter())
        .flat_map(|change| &change.public_domains)
        .collect();
    assert_eq!(public, ["open.acme.ployz.app", "hooks.example.com"]);
}

#[test]
fn an_add_only_write_refuses_to_change_a_domain_the_service_has() {
    let (store, who) = shop();
    let gate = login(json!({}));
    store
        .write_trusted(
            &who,
            &AddDomain {
                login: Some(Some(gate.clone())),
                ..add(None, None)
            },
            &cloud(),
        )
        .unwrap();
    store
        .write_trusted(
            &who,
            &AddDomain {
                login: Some(None),
                ..add(Some("app.example.com"), None)
            },
            &cloud(),
        )
        .unwrap();
    admit(&store, &who, 1, &cloud()).unwrap();
    apply(&store, 1);

    let only_add = |add: AddDomain| AddDomain {
        only_add: true,
        ..add
    };
    for (edit, domain, free) in [
        (
            only_add(AddDomain {
                login: Some(None),
                ..add(None, None)
            }),
            "web.acme.ployz.app",
            json!("web-2"),
        ),
        (
            only_add(add(Some("app.example.com"), Some(8080))),
            "app.example.com",
            Value::Null,
        ),
        (
            only_add(AddDomain {
                login: Some(None),
                ..add_prefix("web")
            }),
            "web.acme.ployz.app",
            json!("web-2"),
        ),
    ] {
        let refused = store.write_trusted(&who, &edit, &cloud()).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Conflict, "{}", refused.message);
        assert_eq!(
            (
                &refused.details["already_added"],
                &refused.details["free_prefix"]
            ),
            (&json!(domain), &free)
        );
    }
    let again = store
        .write_trusted(&who, &only_add(add(None, None)), &cloud())
        .unwrap();
    assert!(!again.added && again.written.staged.is_empty());
    let mut logins: Vec<_> = (rows(&store, &who, &cloud()).into_iter())
        .map(|row| (row.domain.shown().to_owned(), row.domain.login))
        .collect();
    logins.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        logins,
        [
            ("app.example.com".to_owned(), None),
            ("web.acme.ployz.app".to_owned(), Some(gate))
        ]
    );

    store
        .write_trusted(
            &who,
            &AddDomain {
                login: Some(None),
                ..add(None, None)
            },
            &cloud(),
        )
        .unwrap();
    let diff: DiffView = store
        .read_trusted(&who, &DiffQuery::default(), &cloud())
        .unwrap();
    let public: Vec<&String> = (diff.changes.iter())
        .flat_map(|change| &change.public_domains)
        .collect();
    assert_eq!(public, ["web.acme.ployz.app"]);
}
