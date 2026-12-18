//! A variable value the browser sealed, through the Store's interface only, on
//! SQLite and on Postgres (see `backend`): a sealed value is taken only sealed for the
//! variable it lands in and never read, a secret's plain text is refused from anyone,
//! and a generated secret is sealed to the Cluster's key.
#![expect(
    clippy::indexing_slicing,
    reason = "Fixed JSON results use indexing; missing entries must fail the test."
)]

use ployz_core::{
    EnvValue, Keypair, RpcError, RpcErrorCode, SealedIdentity, ServiceName,
    config::ClientSealedValue,
};
use ployz_store::{
    Actor, Admit, Change, ConfigStore, CreateProject, CreateService, Deploy, DeploymentId,
    DiffQuery, Edit, Edited, EnvironmentId, EnvironmentQuery, EnvironmentRef, OrganizationId,
    ProjectId, ProjectName, RunnerId, SealingRecipient, SealingService, SealingTargetsQuery,
    SealingTargetsView, ServiceLineageId, SettingPath, Trusted,
};
use serde_json::{Value, json};

use ployz_store::testing::backend;

const SECRET: &str = "s3cr3t-pässwörd 🔑";

fn org() -> OrganizationId {
    OrganizationId::parse("org").unwrap()
}

fn who() -> Actor {
    Actor::system(org())
}

/// Project `shop` with Service `web` in the Store at `store`.
fn shop(store: &ConfigStore) {
    store
        .write(
            &who(),
            &CreateProject {
                id: ProjectId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse("00000000-0000-4000-8000-000000000002")
                    .unwrap(),
                region: None,
            },
        )
        .unwrap();
    store
        .write(
            &who(),
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000003").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("web").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
}

fn uuid(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02}")
}

fn edit(store: &ConfigStore, path: &str, value: Value) -> Result<Edited, RpcError> {
    edit_trusted(store, path, value, &Trusted::default())
}

/// `path` set to `value`, as Cloud marks the write `trusted`.
fn edit_trusted(
    store: &ConfigStore,
    path: &str,
    value: Value,
    trusted: &Trusted,
) -> Result<Edited, RpcError> {
    store.write_trusted(
        &who(),
        &Edit {
            environment: EnvironmentRef::default(),
            expect: None,
            changes: vec![Change::Set {
                path: SettingPath::parse(path).unwrap(),
                value,
            }],
        },
        trusted,
    )
}

fn set(store: &ConfigStore, path: &str, value: Value) {
    edit(store, path, value).unwrap();
}

fn staged(edited: &Edited) -> Vec<String> {
    edited.staged.iter().map(ToString::to_string).collect()
}

/// `web.env.PASSWORD` sealed in the browser for `web` of the default Environment.
fn password(n: u8) -> Value {
    json!({ "secret": backend::client_sealed(&uuid(2), &uuid(3), "PASSWORD", n) })
}

/// `edit` refused as invalid, naming the variable and why, never the ciphertext.
fn refused(store: &ConfigStore, path: &str, value: Value, why: &str) {
    let error = edit(store, path, value).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    let key = path.rsplit('.').next().unwrap();
    assert!(error.message.starts_with(key), "{error:?}");
    assert!(error.message.contains(why), "{error:?}");
    assert!(!format!("{error:?}").contains("AAAA"), "{error:?}");
}

/// Admit Deployment 101 of the default Environment and claim it, as a runner does.
fn claim(store: &ConfigStore) -> ployz_store::Claimed {
    try_deploy(store).unwrap()
}

/// [`claim`], with what the admit or the claim refuses.
fn try_deploy(store: &ConfigStore) -> Result<ployz_store::Claimed, RpcError> {
    try_deploy_services(store, Vec::new())
}

fn try_deploy_services(
    store: &ConfigStore,
    services: Vec<ServiceName>,
) -> Result<ployz_store::Claimed, RpcError> {
    let id = DeploymentId::parse("00000000-0000-4000-8000-000000000101").unwrap();
    store.write_trusted(
        &who(),
        &Admit::Deploy(Deploy {
            id: id.clone(),
            environment: EnvironmentRef::default(),
            services,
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
        &ployz_store::Trusted::default(),
    )?;
    store.claim(&id, &RunnerId::parse("runner").unwrap())
}

fn value(store: &ConfigStore, path: &str) -> Value {
    store
        .read(
            &who(),
            &EnvironmentQuery {
                path: Some(SettingPath::parse(path).unwrap()),
                ..EnvironmentQuery::default()
            },
        )
        .unwrap()
        .settings
        .remove(0)
        .value
}

#[test]
fn a_sealed_value_is_taken_only_sealed_for_its_variable() {
    let store = backend::open();
    shop(&store);
    refused(
        &store,
        "web.env.PASSWORD",
        json!({ "secret": { "sealedFor": uuid(2) } }),
        "sealed in the browser",
    );
    let sealed = |environment: u8, service: u8, key: &str| json!({ "secret": backend::client_sealed(&uuid(environment), &uuid(service), key, 1) });
    refused(
        &store,
        "web.env.PASSWORD",
        sealed(9, 3, "PASSWORD"),
        "sealed for another Environment",
    );
    refused(
        &store,
        "web.env.PASSWORD",
        sealed(2, 3, "OTHER"),
        "sealed for another variable",
    );
    refused(
        &store,
        "web.env.PASSWORD",
        sealed(2, 4, "PASSWORD"),
        "sealed for another Service",
    );
    let shared = json!({ "secret": {
        "sealedFor": uuid(2),
        "value": { "sealed": backend::ciphertext(1), "scope": "shared", "key": "PASSWORD" },
    } });
    refused(
        &store,
        "web.env.PASSWORD",
        shared,
        "sealed for every Service",
    );
    let edited = edit(&store, "web.env.PASSWORD", password(1)).unwrap();
    assert_eq!(staged(&edited), ["web.env.PASSWORD"]);
    assert_eq!(value(&store, "web.env.PASSWORD"), json!({ "secret": true }));
    let diff = store.read(&who(), &DiffQuery::default()).unwrap();
    assert!(!format!("{diff:?}").contains("AAAA"), "{diff:?}");
}

#[test]
fn a_sealed_secret_is_kept_by_its_marker_and_never_becomes_plain() {
    let store = backend::open();
    shop(&store);
    set(&store, "web.env.PASSWORD", password(1));
    for same in [json!({ "secret": true }), password(1)] {
        let edited = edit(&store, "web.env.PASSWORD", same).unwrap();
        assert!(staged(&edited).is_empty(), "{edited:?}");
    }
    let error = edit(&store, "web.env.PASSWORD", json!("plain now")).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert!(error.message.contains("never becomes plain text"));
    // A new sealed value replaces it; its text never reaches the Store.
    let edited = edit(&store, "web.env.PASSWORD", password(2)).unwrap();
    assert_eq!(staged(&edited), ["web.env.PASSWORD"]);
    refused(
        &store,
        "web.env.PASSWORD",
        json!({ "secret": SECRET }),
        "sealed on your device",
    );
    assert_eq!(value(&store, "web.env.PASSWORD"), json!({ "secret": true }));
}

#[test]
fn a_secret_s_plain_text_is_refused_from_anyone_and_never_repeated() {
    let store = backend::open();
    shop(&store);
    for (path, value) in [
        ("web.env.PASSWORD", json!({ "secret": SECRET })),
        (
            "web.env.PASSWORD",
            json!({ "value": { "secret": SECRET }, "exported": true }),
        ),
        ("web.env.PORT", json!({ "secret": "8080" })),
    ] {
        let error = edit(&store, path, value).unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
        assert!(error.message.contains("sealed on your device"), "{error:?}");
        assert!(!format!("{error:?}").contains(SECRET), "{error:?}");
        assert!(!format!("{error:?}").contains("8080"), "{error:?}");
    }
    let absent = store
        .read(
            &who(),
            &EnvironmentQuery {
                path: Some(SettingPath::parse("web.env.PASSWORD").unwrap()),
                ..EnvironmentQuery::default()
            },
        )
        .unwrap_err();
    assert_eq!(absent.code, RpcErrorCode::NotFound, "{absent:?}");
}

/// What the Cluster would open a sealed value with, and how Cloud names it to the Store.
fn cluster() -> (Keypair, Trusted) {
    let keypair = Keypair::generate();
    let trusted = Trusted {
        sealing: Some(SealingRecipient {
            public_key: keypair.public(),
        }),
        ..Trusted::default()
    };
    (keypair, trusted)
}

#[test]
fn a_generated_secret_is_sealed_to_the_cluster_and_refused_without_a_server() {
    let store = backend::open();
    shop(&store);
    let generate = json!({ "secret": { "generate": true } });
    let error = edit(&store, "web.env.PASSWORD", generate.clone()).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
    assert_eq!(error.message, "Add a server to set sealed values.");
    assert_eq!(error.details["variable"], "PASSWORD");

    let (keypair, trusted) = cluster();
    let edited = edit_trusted(&store, "web.env.PASSWORD", generate.clone(), &trusted).unwrap();
    assert_eq!(staged(&edited), ["web.env.PASSWORD"]);
    assert_eq!(value(&store, "web.env.PASSWORD"), json!({ "secret": true }));
    // A retried generate keeps the secret its referrers already use, as its marker does.
    let again = edit_trusted(&store, "web.env.PASSWORD", generate, &trusted).unwrap();
    assert!(staged(&again).is_empty(), "{again:?}");
    let kept = edit(&store, "web.env.PASSWORD", json!({ "secret": true })).unwrap();
    assert!(staged(&kept).is_empty(), "{kept:?}");

    let claimed = claim(&store);
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    let EnvValue::Sealed(value) = &web.container.environment["PASSWORD"] else {
        panic!("{:?}", web.container.environment);
    };
    let identity = web.container.sealed_identity.clone().unwrap();
    assert_eq!(identity.environment.to_string(), uuid(2));
    assert_eq!(identity.service.to_string(), uuid(3));
    let sealed = ClientSealedValue {
        sealed_for: identity.environment,
        value: value.clone(),
    };
    let opened = keypair.open(&identity, &sealed).unwrap();
    assert_eq!(opened.len(), 32);
    assert!(opened.bytes().all(|byte| byte.is_ascii_alphabetic()));
    assert!(Keypair::generate().open(&identity, &sealed).is_none());
    let other = SealedIdentity {
        environment: identity.service,
        ..identity
    };
    assert!(keypair.open(&other, &sealed).is_none());
    assert!(!json!(claimed.deployment).to_string().contains(&opened));
}

#[test]
fn a_client_sealed_generated_secret_respects_fill_vs_replace_and_keeps_sealed() {
    let store = backend::open();
    shop(&store);
    set(&store, "web.env.PASSWORD", json!("plain-before"));
    assert_eq!(value(&store, "web.env.PASSWORD"), json!("plain-before"));

    // A delayed dashboard fill (generated without replace) keeps a newer plaintext literal.
    let mut delayed_fill = password(9);
    delayed_fill["secret"]["generated"] = json!(r#"${{ secret(32, "a-zA-Z") }}"#);
    let skipped = edit(&store, "web.env.PASSWORD", delayed_fill).unwrap();
    assert!(staged(&skipped).is_empty(), "{skipped:?}");
    assert_eq!(value(&store, "web.env.PASSWORD"), json!("plain-before"));

    // replace without generated, or non-boolean replace, is refused.
    let mut bad_replace = password(8);
    bad_replace["secret"]["replace"] = json!(true);
    assert_eq!(
        edit(&store, "web.env.PASSWORD", bad_replace)
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
    let mut bad_type = password(8);
    bad_type["secret"]["generated"] = json!(r#"${{ secret(32, "a-zA-Z") }}"#);
    bad_type["secret"]["replace"] = json!("yes");
    assert_eq!(
        edit(&store, "web.env.PASSWORD", bad_type).unwrap_err().code,
        RpcErrorCode::InvalidArgument
    );

    // An explicit client-sealed generate (replace: true) replaces plaintext with the sealed secret.
    let mut first = password(1);
    first["secret"]["generated"] = json!(r#"${{ secret(32, "a-zA-Z") }}"#);
    first["secret"]["replace"] = json!(true);
    let edited = edit(&store, "web.env.PASSWORD", first).unwrap();
    assert_eq!(staged(&edited), ["web.env.PASSWORD"]);
    assert_eq!(value(&store, "web.env.PASSWORD"), json!({ "secret": true }));

    // A retried client-sealed generate keeps the sealed value already stored.
    let mut second = password(2);
    second["secret"]["generated"] = json!(r#"${{ secret(32, "a-zA-Z") }}"#);
    second["secret"]["replace"] = json!(true);
    let retried = edit(&store, "web.env.PASSWORD", second).unwrap();
    assert!(staged(&retried).is_empty(), "{retried:?}");
    let claimed = claim(&store);
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        json!(web.container.environment["PASSWORD"]),
        backend::client_sealed(&uuid(2), &uuid(3), "PASSWORD", 1)["value"]
    );
}

const RELAY_KEYPAIR: &str = r#"${{ keypair("ed25519", "RELAY_PUBLIC_KEY") }}"#;

fn public_key(n: u8) -> String {
    let Ok(Some(ployz_core::config::Generator::Keypair(keypair))) =
        ployz_core::config::Generator::parse(RELAY_KEYPAIR)
    else {
        panic!("RELAY_KEYPAIR is a keypair");
    };
    keypair.made_from(&[n; 32]).1
}

fn private_key(key: &str, generated: &str, n: u8, public: Option<&str>, replace: bool) -> Value {
    let mut value = json!({ "secret": backend::client_sealed(&uuid(2), &uuid(3), key, n) });
    value["secret"]["generated"] = json!(generated);
    if replace {
        value["secret"]["replace"] = json!(true);
    }
    if let Some(public) = public {
        value["secret"]["public"] = json!(public);
    }
    value
}

#[test]
fn a_keypair_s_private_key_is_only_ever_sealed_and_its_public_key_lands_beside_it() {
    let store = backend::open();
    shop(&store);
    let path = "web.env.RELAY_SECRET_KEY";
    refused(&store, path, json!(RELAY_KEYPAIR), "always sealed");
    refused(
        &store,
        path,
        private_key("RELAY_SECRET_KEY", RELAY_KEYPAIR, 1, None, true),
        "comes with its public key",
    );
    for wrong in [
        "not-a-key",
        "${{ web.PORT }}",
        &format!("{}=", public_key(1)),
    ] {
        refused(
            &store,
            path,
            private_key("RELAY_SECRET_KEY", RELAY_KEYPAIR, 1, Some(wrong), true),
            "comes with its public key",
        );
    }
    refused(
        &store,
        "web.env.PASSWORD",
        private_key(
            "PASSWORD",
            r#"${{ secret(32) }}"#,
            1,
            Some(&public_key(1)),
            true,
        ),
        "public comes only with a keypair",
    );

    edit(
        &store,
        path,
        private_key(
            "RELAY_SECRET_KEY",
            RELAY_KEYPAIR,
            1,
            Some(&public_key(1)),
            true,
        ),
    )
    .unwrap();
    assert_eq!(value(&store, path), json!({ "secret": true }));
    assert_eq!(
        value(&store, "web.env.RELAY_PUBLIC_KEY"),
        json!(public_key(1))
    );

    let retried = edit(
        &store,
        path,
        private_key(
            "RELAY_SECRET_KEY",
            RELAY_KEYPAIR,
            2,
            Some(&public_key(2)),
            true,
        ),
    )
    .unwrap();
    assert!(staged(&retried).is_empty(), "{retried:?}");
    assert_eq!(
        value(&store, "web.env.RELAY_PUBLIC_KEY"),
        json!(public_key(1))
    );

    let error = store
        .write(
            &who(),
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![
                    Change::Unset {
                        path: SettingPath::parse("web.env.RELAY_PUBLIC_KEY").unwrap(),
                    },
                    Change::Set {
                        path: SettingPath::parse("web.env.NEXT_KEY").unwrap(),
                        value: private_key(
                            "NEXT_KEY",
                            r#"${{ keypair("ed25519", "relay_public_key") }}"#,
                            4,
                            Some(&public_key(4)),
                            true,
                        ),
                    },
                ],
            },
        )
        .unwrap_err();
    assert!(error.message.contains("changed twice"), "{error:?}");
    let error = edit(
        &store,
        "web.env.OTHER_KEY",
        private_key("OTHER_KEY", RELAY_KEYPAIR, 3, Some(&public_key(3)), true),
    )
    .unwrap_err();
    assert!(
        error
            .message
            .contains("already holds the public key of RELAY_SECRET_KEY"),
        "{error:?}"
    );
    assert_eq!(
        value(&store, "web.env.RELAY_PUBLIC_KEY"),
        json!(public_key(1))
    );
}

#[test]
fn a_keypair_the_store_is_asked_to_generate_waits_for_the_browser() {
    let store = backend::open();
    shop(&store);
    let (_, trusted) = cluster();
    let generated = r#"${{ keypair("ed25519", "SIGNING_PUBLIC", "hex") }}"#;
    edit_trusted(
        &store,
        "web.env.SIGNING_KEY",
        json!({ "secret": { "generate": generated } }),
        &trusted,
    )
    .unwrap();
    assert_eq!(
        value(&store, "web.env.SIGNING_KEY"),
        json!({ "secret": true })
    );
    let error = try_deploy(&store).unwrap_err();
    assert!(
        error.message.contains("Deploy from the dashboard"),
        "{error:?}"
    );
    for (n, name, image) in [(4, "signer", None), (5, "api", Some("nginx:1".into()))] {
        store
            .write(
                &who(),
                &CreateService {
                    id: ServiceLineageId::parse(uuid(n)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse(name).unwrap(),
                    image,
                    template: None,
                },
            )
            .unwrap();
    }
    edit_trusted(
        &store,
        "signer.env.SIGNER_KEY",
        json!({ "secret": { "generate": r#"${{ keypair("ed25519", "SIGNER_PUBLIC") }}"# } }),
        &trusted,
    )
    .unwrap();
    set(
        &store,
        "api.env.TRUSTED",
        json!("${{ signer.SIGNER_PUBLIC }}"),
    );
    let error = try_deploy_services(&store, vec![ServiceName::parse("api").unwrap()]).unwrap_err();
    assert!(
        error.message.contains("signer.SIGNER_KEY has no value yet"),
        "{error:?}"
    );

    let Ok(Some(ployz_core::config::Generator::Keypair(keypair))) =
        ployz_core::config::Generator::parse(generated)
    else {
        panic!("a keypair");
    };
    let public = keypair.made_from(&[5; 32]).1;
    let fill = private_key("SIGNING_KEY", generated, 1, Some(&public), false);
    edit(&store, "web.env.SIGNING_KEY", fill).unwrap();
    assert_eq!(
        value(&store, "web.env.SIGNING_KEY"),
        json!({ "secret": true })
    );
    assert_eq!(value(&store, "web.env.SIGNING_PUBLIC"), json!(public));

    let late = private_key(
        "SIGNING_KEY",
        generated,
        2,
        Some(&keypair.made_from(&[6; 32]).1),
        false,
    );
    edit(&store, "web.env.SIGNING_KEY", late).unwrap();
    assert_eq!(value(&store, "web.env.SIGNING_PUBLIC"), json!(public));
}

#[test]
fn a_generated_secret_staged_before_any_server_waits_for_the_deploy_to_make_it() {
    let store = backend::open();
    shop(&store);
    let awaiting = Trusted {
        awaits_server: true,
        ..Trusted::default()
    };
    let generated = r#"${{ secret(32, "a-zA-Z") }}"#;
    let edited = edit_trusted(
        &store,
        "web.env.PASSWORD",
        json!({ "secret": { "generate": generated } }),
        &awaiting,
    )
    .unwrap();
    assert_eq!(staged(&edited), ["web.env.PASSWORD"]);
    assert_eq!(value(&store, "web.env.PASSWORD"), json!({ "secret": true }));

    let error = try_deploy(&store).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert_eq!(
        error.details["pending"],
        json!([{ "service": "web", "id": uuid(3), "key": "PASSWORD", "generated": generated }])
    );

    let mut fill = password(1);
    fill["secret"]["generated"] = json!(generated);
    edit(&store, "web.env.PASSWORD", fill).unwrap();
    let claimed = claim(&store);
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        json!(web.container.environment["PASSWORD"]),
        backend::client_sealed(&uuid(2), &uuid(3), "PASSWORD", 1)["value"]
    );
}

#[test]
fn a_typed_secret_staged_before_any_server_refuses_every_deploy_until_set() {
    let store = backend::open();
    shop(&store);
    edit(
        &store,
        "web.env.ADMIN_PASSWORD",
        json!({ "secret": { "awaitInput": "install-1:ADMIN_PASSWORD" } }),
    )
    .unwrap();
    assert_eq!(
        value(&store, "web.env.ADMIN_PASSWORD"),
        json!({ "secret": false })
    );

    let error = try_deploy(&store).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert!(
        error.message.contains("web.ADMIN_PASSWORD needs a value"),
        "{error:?}"
    );
    assert_eq!(
        error.details["pending"],
        json!([{ "service": "web", "id": uuid(3), "key": "ADMIN_PASSWORD", "input": "install-1:ADMIN_PASSWORD" }])
    );

    let typed =
        json!({ "secret": backend::client_sealed(&uuid(2), &uuid(3), "ADMIN_PASSWORD", 1) });
    edit(&store, "web.env.ADMIN_PASSWORD", typed).unwrap();
    let claimed = claim(&store);
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        json!(web.container.environment["ADMIN_PASSWORD"]),
        backend::client_sealed(&uuid(2), &uuid(3), "ADMIN_PASSWORD", 1)["value"]
    );
}

#[test]
fn a_generated_secret_honors_a_custom_generator_and_refuses_an_invalid_one() {
    let store = backend::open();
    shop(&store);
    let (keypair, trusted) = cluster();
    let hex_spec = r#"${{ secret(64, "0-9a-f") }}"#;
    let edited = edit_trusted(
        &store,
        "web.env.HEX_KEY",
        json!({ "secret": { "generate": hex_spec } }),
        &trusted,
    )
    .unwrap();
    assert_eq!(staged(&edited), ["web.env.HEX_KEY"]);
    assert_eq!(value(&store, "web.env.HEX_KEY"), json!({ "secret": true }));
    edit_trusted(
        &store,
        "web.env.RELAY_ID",
        json!({ "secret": { "generate": "${{ uuid() }}" } }),
        &trusted,
    )
    .unwrap();

    let claimed = claim(&store);
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    let EnvValue::Sealed(sealed_val) = &web.container.environment["HEX_KEY"] else {
        panic!("{:?}", web.container.environment);
    };
    let identity = web.container.sealed_identity.clone().unwrap();
    let sealed = ClientSealedValue {
        sealed_for: identity.environment,
        value: sealed_val.clone(),
    };
    let opened = keypair.open(&identity, &sealed).unwrap();
    assert_eq!(opened.len(), 64);
    assert!(
        opened
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{opened}"
    );

    let EnvValue::Sealed(relay_id) = &web.container.environment["RELAY_ID"] else {
        panic!("{:?}", web.container.environment);
    };
    let opened = keypair
        .open(
            &identity,
            &ClientSealedValue {
                sealed_for: identity.environment,
                value: relay_id.clone(),
            },
        )
        .unwrap();
    assert_eq!(
        uuid::Uuid::parse_str(&opened).map(|read| read.get_version_num()),
        Ok(4)
    );

    for invalid in [
        json!({ "secret": { "generate": "not-a-generator" } }),
        json!({ "secret": { "generate": "${{ uuid(4) }}" } }),
        json!({ "secret": { "generate": "${{ secret(1) }}" } }),
        json!({ "secret": { "generate": false } }),
    ] {
        let error = edit_trusted(&store, "web.env.BAD_KEY", invalid, &trusted).unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    }
}

#[test]
fn a_sealed_value_skips_the_text_and_typed_address_checks_that_need_its_plaintext() {
    let store = backend::open();
    shop(&store);
    // A value named like an address is checked for one; a sealed one can't be.
    let sealed = json!({ "secret": backend::client_sealed(&uuid(2), &uuid(3), "DATABASE_URL", 1) });
    let edited = edit(&store, "web.env.DATABASE_URL", sealed).unwrap();
    assert_eq!(staged(&edited), ["web.env.DATABASE_URL"]);
    assert!(edited.typed_addresses.is_empty(), "{edited:?}");
    // The length bound still holds, on the plaintext's size the ciphertext implies.
    let long = "A".repeat(4 * 44 * 1024);
    let too_long = json!({ "secret": {
        "sealedFor": uuid(2),
        "value": { "sealed": long, "scope": { "service": uuid(3) }, "key": "PASSWORD" },
    } });
    refused(&store, "web.env.PASSWORD", too_long, "too long");
}

#[test]
fn lowering_carries_a_sealed_value_and_a_template_around_it_to_the_deploy_unopened() {
    let store = backend::open();
    shop(&store);
    set(&store, "web.env.PASSWORD", password(1));
    set(&store, "web.env.URL", json!("pg://${{ PASSWORD }}@db"));
    // The Store's key can't open the browser's ciphertext: a claim that opened it
    // would fail here, so a claim that succeeds never consulted it.
    let claimed = claim(&store);
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    let sealed = backend::client_sealed(&uuid(2), &uuid(3), "PASSWORD", 1)["value"].clone();
    let environment = &web.container.environment;
    assert!(matches!(environment["PASSWORD"], EnvValue::Sealed(_)));
    assert_eq!(json!(environment["PASSWORD"]), sealed);
    assert!(matches!(environment["URL"], EnvValue::Template(_)));
    assert_eq!(
        json!(environment["URL"]),
        json!({ "template": ["pg://", sealed, "@db"] })
    );
    assert_eq!(
        web.container.sealed_identity,
        Some(SealedIdentity {
            organization: "org".into(),
            environment: uuid(2).parse().unwrap(),
            service: uuid(3).parse().unwrap(),
        })
    );
    let snapshot = claimed.input["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|snapshot| snapshot["serviceId"] == uuid(3))
        .unwrap();
    assert_eq!(snapshot["resolvedEnv"]["PASSWORD"], sealed);
    assert_eq!(
        snapshot["resolvedEnv"]["URL"],
        json!({ "template": ["pg://", sealed, "@db"] })
    );
}

#[test]
fn a_template_that_opens_past_a_containers_variable_limit_is_refused_at_admit() {
    use base64::Engine as _;
    let store = backend::open();
    shop(&store);
    let sealed = base64::engine::general_purpose::STANDARD.encode(vec![7; 70_000 + 48]);
    set(
        &store,
        "web.env.PASSWORD",
        json!({ "secret": {
            "sealedFor": uuid(2),
            "value": { "sealed": sealed, "scope": { "service": uuid(3) }, "key": "PASSWORD" },
        } }),
    );
    set(
        &store,
        "web.env.DOUBLE",
        json!("${{ PASSWORD }}${{ PASSWORD }}"),
    );
    let error = try_deploy(&store).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert!(
        error.message.starts_with("web.env.DOUBLE is too long"),
        "{error:?}"
    );
    assert!(!format!("{error:?}").contains("BwcH"), "{error:?}");
}

/// The longest value Linux passes a Container as `PASSWORD=value` with its NUL.
const PASSWORD_MAX: usize = 128 * 1024 - "PASSWORD".len() - 2;

/// `PASSWORD` sealed in the browser so that it opens to `opened` bytes: HPKE adds
/// 48 to the plaintext.
fn sealed_password(opened: usize) -> Value {
    use base64::Engine as _;
    let sealed = base64::engine::general_purpose::STANDARD.encode(vec![7; opened + 48]);
    json!({ "secret": {
        "sealedFor": uuid(2),
        "value": { "sealed": sealed, "scope": { "service": uuid(3) }, "key": "PASSWORD" },
    } })
}

#[test]
fn a_sealed_value_is_taken_up_to_the_limit_at_the_length_it_opens_to() {
    let store = backend::open();
    shop(&store);
    refused(
        &store,
        "web.env.PASSWORD",
        sealed_password(PASSWORD_MAX + 1),
        "too long",
    );
    set(&store, "web.env.PASSWORD", sealed_password(PASSWORD_MAX));
}

#[test]
fn a_template_is_admitted_up_to_the_limit_at_the_length_its_sealed_parts_open_to() {
    // `COPY=` is 4 bytes shorter than `PASSWORD=`, so 4 bytes of text fill it exactly.
    for (text, fits) in [("abcd", true), ("abcde", false)] {
        let store = backend::open();
        shop(&store);
        set(&store, "web.env.PASSWORD", sealed_password(PASSWORD_MAX));
        set(
            &store,
            "web.env.COPY",
            json!(format!("{text}${{{{ PASSWORD }}}}")),
        );
        let deployed = try_deploy(&store);
        if fits {
            deployed.unwrap();
            continue;
        }
        let error = deployed.unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
        assert!(
            error.message.starts_with("web.env.COPY is too long"),
            "{error:?}"
        );
        assert!(!format!("{error:?}").contains("BwcH"), "{error:?}");
    }
}

#[test]
fn a_renamed_sealed_variable_reaches_the_deploy_as_a_template_under_the_key_it_was_sealed_for() {
    let store = backend::open();
    shop(&store);
    set(&store, "web.env.PASSWORD", password(1));
    store
        .write(
            &who(),
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Rename {
                    path: SettingPath::parse("web.env.PASSWORD").unwrap(),
                    to: "DB_PASSWORD".into(),
                    update_references: false,
                }],
            },
        )
        .unwrap();
    let claimed = claim(&store);
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    let sealed = backend::client_sealed(&uuid(2), &uuid(3), "PASSWORD", 1)["value"].clone();
    assert!(!web.container.environment.contains_key("PASSWORD"));
    assert_eq!(
        json!(web.container.environment["DB_PASSWORD"]),
        json!({ "template": [sealed] })
    );
}

#[test]
fn a_sealed_port_is_refused() {
    let store = backend::open();
    shop(&store);
    refused(
        &store,
        "web.env.PORT",
        json!({ "secret": backend::client_sealed(&uuid(2), &uuid(3), "PORT", 1) }),
        "route traffic",
    );
}

#[test]
fn a_sealed_variable_is_never_renamed_to_port() {
    let store = backend::open();
    shop(&store);
    set(&store, "web.env.PASSWORD", password(1));
    let error = store
        .write(
            &who(),
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Rename {
                    path: SettingPath::parse("web.env.PASSWORD").unwrap(),
                    to: "PORT".into(),
                    update_references: false,
                }],
            },
        )
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert!(error.message.starts_with("PORT"), "{error:?}");
    assert!(error.message.contains("route traffic"), "{error:?}");
    assert!(!format!("{error:?}").contains("AQEB"), "{error:?}");
    assert_eq!(value(&store, "web.env.PASSWORD"), json!({ "secret": true }));
}

#[test]
fn a_port_that_reads_a_sealed_value_is_refused_at_admit() {
    let store = backend::open();
    shop(&store);
    // PORT reads PASSWORD while it is plain text, and still once it is sealed.
    set(&store, "web.env.PASSWORD", json!("8080"));
    set(&store, "web.env.PORT", json!("${{ PASSWORD }}"));
    set(&store, "web.env.PASSWORD", password(1));
    let error = try_deploy(&store).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert!(
        error.message.contains("web.env.PORT can't be sealed"),
        "{error:?}"
    );
    assert!(!format!("{error:?}").contains("AQEB"), "{error:?}");
}

/// `path` set to `value` by the CLI, as Cloud marks a write over HTTPS from it.
fn cli(store: &ConfigStore, changes: Vec<Change>) -> Result<Edited, RpcError> {
    store.write_trusted(
        &who(),
        &Edit {
            environment: EnvironmentRef::default(),
            expect: None,
            changes,
        },
        &Trusted {
            from_cli: true,
            ..Trusted::default()
        },
    )
}

fn set_change(path: &str, value: Value) -> Change {
    Change::Set {
        path: SettingPath::parse(path).unwrap(),
        value,
    }
}

#[test]
fn an_old_cli_s_plain_text_secret_is_told_to_update_and_everything_else_passes() {
    let store = backend::open();
    shop(&store);
    set(&store, "web.env.PASSWORD", password(1));
    let refused = |changes: Vec<Change>, key: &str| {
        let error = cli(&store, changes).unwrap_err();
        assert_eq!(error.code, RpcErrorCode::Unsupported, "{error:?}");
        assert_eq!(
            error.message,
            format!("{key}: update ployz to set a Sealed value.")
        );
        assert_eq!(
            error.details,
            json!({
                "variable": key,
                "next": "curl -fsSL https://ployz.sh | sh",
                "follow_up": { "kind": "update_client", "beta": false },
            })
        );
        assert!(!format!("{error:?}").contains(SECRET), "{error:?}");
    };
    refused(
        vec![set_change("web.env.TOKEN", json!({ "secret": SECRET }))],
        "TOKEN",
    );
    refused(
        vec![set_change(
            "web.env.TOKEN",
            json!({ "value": { "secret": SECRET }, "exported": true }),
        )],
        "TOKEN",
    );
    refused(
        vec![Change::Patch {
            path: SettingPath::parse("web").unwrap(),
            value: json!({ "env": { "TOKEN": { "secret": SECRET } } }),
        }],
        "TOKEN",
    );
    // So is a registry login's, which a CLI from before sealed logins sent as text.
    refused(
        vec![set_change(
            "web.registryCredential",
            json!({ "username": "bot", "secret": SECRET }),
        )],
        "registryCredential",
    );
    // A secret set again is new text too.
    refused(
        vec![set_change(
            "web.env.PASSWORD",
            json!({ "secret": "another" }),
        )],
        "PASSWORD",
    );
    let absent = store
        .read(
            &who(),
            &EnvironmentQuery {
                path: Some(SettingPath::parse("web.env.TOKEN").unwrap()),
                ..EnvironmentQuery::default()
            },
        )
        .unwrap_err();
    assert_eq!(absent.code, RpcErrorCode::NotFound, "{absent:?}");
    // Everything but a secret's text passes: a kept secret, a sealed registry login, a
    // value sealed in the browser, and text that isn't a secret.
    for (path, value) in [
        ("web.env.PASSWORD", json!({ "secret": true })),
        (
            "web.registryCredential",
            ployz_store::testing::sealed_login("registry"),
        ),
        ("web.env.PASSWORD", password(2)),
        ("web.env.PLAIN", json!("plain text")),
    ] {
        cli(&store, vec![set_change(path, value)]).unwrap();
    }
}

#[test]
fn sealing_targets_name_the_organization_the_environment_and_each_service_by_id() {
    let store = backend::open();
    shop(&store);
    let view = store
        .read(
            &who(),
            &SealingTargetsQuery::Edit {
                environment: EnvironmentRef::default(),
            },
        )
        .unwrap();
    let SealingTargetsView::Edit {
        organization,
        environment,
        services,
    } = view
    else {
        panic!("{view:?}");
    };
    assert_eq!(organization, "org");
    assert_eq!(environment.id.as_str(), uuid(2));
    assert_eq!(environment.project.as_str(), "shop");
    assert_eq!(
        services,
        [SealingService {
            name: ServiceName::parse("web").unwrap(),
            service: Some(uuid(3).parse().unwrap()),
            image: Some("nginx:1".into()),
            variables: Vec::new(),
        }]
    );
    let missing = store
        .read(
            &who(),
            &SealingTargetsQuery::Edit {
                environment: EnvironmentRef {
                    project: Some(ProjectName::parse("nothing").unwrap()),
                    environment: None,
                },
            },
        )
        .unwrap_err();
    assert_eq!(missing.code, RpcErrorCode::NotFound, "{missing:?}");
}

#[test]
fn a_secret_binds_to_its_service_s_id_and_is_refused_as_the_store_refuses_it_without_one() {
    let store = backend::open();
    shop(&store);
    let view = store
        .read(
            &who(),
            &SealingTargetsQuery::Edit {
                environment: EnvironmentRef::default(),
            },
        )
        .unwrap();
    let SealingTargetsView::Edit {
        environment,
        mut services,
        ..
    } = view
    else {
        panic!("{view:?}");
    };
    let web = ServiceName::parse("web").unwrap();
    let bound = SealingService::bind(&services, &environment, &web, "TOKEN").unwrap();
    assert_eq!(bound.to_string(), uuid(3));

    let api = ServiceName::parse("api").unwrap();
    let missing = SealingService::bind(&services, &environment, &api, "TOKEN").unwrap_err();
    let written = edit(&store, "api.env.TOKEN", json!({ "secret": SECRET })).unwrap_err();
    assert_eq!(missing, written);

    services[0].service = None;
    let unbound = SealingService::bind(&services, &environment, &web, "TOKEN").unwrap_err();
    assert_eq!(unbound.code, RpcErrorCode::InvalidArgument, "{unbound:?}");
    assert_eq!(
        unbound.message,
        "web.env.TOKEN: this Service has no ID a sealed value binds to"
    );
}

#[test]
fn a_secret_s_text_in_a_shape_the_store_refuses_is_found_and_refused_as_the_store_refuses_it() {
    let store = backend::open();
    shop(&store);
    let changes = [
        set_change(
            "web.env.TOKEN",
            json!({ "secret": SECRET, "exported": true }),
        ),
        set_change(
            "web.env.TOKEN",
            json!({ "value": { "secret": SECRET, "exported": true } }),
        ),
        set_change(
            "web.env.TOKEN",
            json!({ "value": { "value": { "secret": SECRET } } }),
        ),
        set_change("web.env.TOKEN", json!({ "secret": "" })),
        Change::Patch {
            path: SettingPath::parse("web").unwrap(),
            value: json!({ "env": { "TOKEN": { "secret": SECRET, "exported": true } } }),
        },
        Change::Patch {
            path: SettingPath::parse("web").unwrap(),
            value: json!({ "env": [{ "TOKEN": { "secret": SECRET } }] }),
        },
        Change::Patch {
            path: SettingPath::parse("web").unwrap(),
            value: json!([{ "env": { "TOKEN": { "secret": SECRET } } }]),
        },
        Change::Patch {
            path: SettingPath::parse("web.env.TOKEN").unwrap(),
            value: json!({ "env": { "TOKEN": { "secret": SECRET } } }),
        },
        Change::Patch {
            path: SettingPath::parse("web.env.TOKEN").unwrap(),
            value: json!({ "secret": SECRET }),
        },
    ];
    for change in changes {
        let asked = Edit {
            environment: EnvironmentRef::default(),
            expect: None,
            changes: vec![change],
        };
        assert!(asked.carries_plaintext_secret(), "{asked:?}");
        let written = store.write(&who(), &asked).unwrap_err();
        let refused = asked
            .clone()
            .map_plaintext_secrets(|error| error, |_| panic!("never sealed"))
            .unwrap_err();
        assert_eq!(refused, written);
        assert!(!format!("{refused:?}").contains(SECRET), "{refused:?}");
    }
}

#[test]
fn a_secret_s_text_under_a_reserved_key_is_found_and_refused_as_the_store_refuses_it() {
    let store = backend::open();
    shop(&store);
    for change in [
        set_change("web.env.PLOYZ_SERVICE_ID", json!({ "secret": SECRET })),
        patch_change(
            "web",
            json!({ "env": { "PLOYZ_SERVICE_ID": { "secret": SECRET } } }),
        ),
    ] {
        let asked = Edit {
            environment: EnvironmentRef::default(),
            expect: None,
            changes: vec![change],
        };
        assert!(asked.carries_plaintext_secret(), "{asked:?}");
        let written = store.write(&who(), &asked).unwrap_err();
        let refused = asked
            .clone()
            .map_plaintext_secrets(|error| error, |_| panic!("never sealed"))
            .unwrap_err();
        assert_eq!(refused, written);
        assert_eq!(
            refused.message,
            "PLOYZ_SERVICE_ID is set by Ployz; pick another name"
        );
        assert!(!format!("{refused:?}").contains(SECRET), "{refused:?}");
    }
}

fn patch_change(path: &str, value: Value) -> Change {
    Change::Patch {
        path: SettingPath::parse(path).unwrap(),
        value,
    }
}

/// Whether the Store refuses `error` as plain text from an old CLI: it read a secret's
/// text from the edit.
fn read_secret_text(error: &RpcError) -> bool {
    error.code == RpcErrorCode::Unsupported && error.message.contains("update ployz")
}

/// Every value shape a secret's text can take, in every place an edit can hold it:
/// whatever the Store reads as a new secret's text from an edit, the CLI refuses or
/// seals before it sends the edit, and what it sends the Store never reads as one.
/// Text under a `secret` field in a variable's value is found the same way, even where
/// the Store refuses the edit before it reads the text, as it does a reserved key.
#[test]
fn whatever_the_store_reads_as_a_secret_s_text_the_cli_seals_or_refuses_and_sends_none() {
    let store = backend::open();
    shop(&store);

    let leaves = [
        json!({ "secret": SECRET }),
        json!({ "secret": SECRET, "exported": true }),
        json!({ "secret": SECRET, "exported": false }),
        json!({ "value": { "secret": SECRET } }),
        json!({ "value": { "secret": SECRET }, "exported": true }),
        json!({ "value": { "secret": SECRET }, "exported": "yes" }),
        json!({ "value": { "value": { "secret": SECRET } } }),
        json!({ "value": { "secret": SECRET, "exported": true } }),
        json!({ "value": { "secret": SECRET }, "bogus": 1 }),
        json!({ "secret": SECRET, "value": "x" }),
        json!({ "secret": { "secret": SECRET } }),
        json!({ "secret": [SECRET] }),
        json!({ "secret": { "generate": SECRET } }),
        json!({ "secret": "" }),
        json!({ "secret": true }),
        json!({ "secret": { "generate": true } }),
        json!([{ "secret": SECRET }]),
        json!("plain text"),
    ];
    type Container = fn(Value) -> Vec<Change>;
    // Whether each container puts the leaf in a variable's value, where the Store seals a
    // secret's text. Elsewhere it never seals one, and the edit goes as it always has.
    let containers: [(bool, Container); 22] = [
        (true, |leaf| vec![set_change("web.env.TOKEN", leaf)]),
        (true, |leaf| {
            vec![set_change("web.env.PLOYZ_SERVICE_ID", leaf)]
        }),
        (false, |leaf| vec![set_change("web.image", leaf)]),
        (false, |leaf| {
            vec![set_change("web.registryCredential", leaf)]
        }),
        (true, |leaf| vec![set_change("api.env.TOKEN", leaf)]),
        (true, |leaf| {
            vec![patch_change("web", json!({ "env": { "TOKEN": leaf } }))]
        }),
        (true, |leaf| {
            vec![patch_change("web", json!({ "env": { "token": leaf } }))]
        }),
        (true, |leaf| {
            vec![patch_change("web", json!({ "env": { "1BAD": leaf } }))]
        }),
        (true, |leaf| {
            vec![patch_change("web", json!({ "env": [{ "TOKEN": leaf }] }))]
        }),
        // The leaf is the env itself, so its `secret` field names a plain variable.
        (false, |leaf| {
            vec![patch_change("web", json!({ "env": leaf }))]
        }),
        (true, |leaf| {
            vec![patch_change("web", json!([{ "env": { "TOKEN": leaf } }]))]
        }),
        (false, |leaf| {
            vec![patch_change("web", json!({ "replicas": leaf }))]
        }),
        (true, |leaf| {
            vec![patch_change(
                "web",
                json!({ "env": { "TOKEN": leaf }, "bogus": 1 }),
            )]
        }),
        (true, |leaf| {
            vec![patch_change(
                "web",
                json!({ "env": { "OTHER": "plain", "TOKEN": leaf }, "replicas": 2 }),
            )]
        }),
        (true, |leaf| {
            vec![patch_change(
                "web",
                json!({ "env": { "TOKEN": { "TOKEN": leaf } } }),
            )]
        }),
        (true, |leaf| vec![patch_change("web.env.TOKEN", leaf)]),
        (false, |leaf| {
            vec![patch_change(
                "web.image",
                json!({ "env": { "TOKEN": leaf } }),
            )]
        }),
        (true, |leaf| {
            vec![patch_change(
                "web.env.TOKEN",
                json!({ "env": { "TOKEN": leaf } }),
            )]
        }),
        (true, |leaf| {
            vec![patch_change("api", json!({ "env": { "TOKEN": leaf } }))]
        }),
        (true, |leaf| {
            vec![
                set_change("web.env.PLAIN", json!("plain")),
                patch_change("web", json!({ "env": { "TOKEN": leaf } })),
            ]
        }),
        (true, |leaf| {
            vec![
                patch_change("web", json!({ "env": { "A": leaf } })),
                set_change("web.env.B", leaf),
            ]
        }),
        (true, |leaf| {
            vec![
                set_change("web.env.A", json!({ "secret": SECRET })),
                patch_change("web", json!({ "env": { "B": leaf } })),
            ]
        }),
    ];
    let mut read = 0;
    let mut held = 0;
    for (variable, container) in containers {
        for leaf in &leaves {
            let asked = Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: container(leaf.clone()),
            };
            // Every SECRET in these leaves sits under a `secret` field: the edit holds a
            // secret's text in a variable's value, whatever the Store would answer.
            let holds = variable
                && serde_json::to_string(&asked.changes)
                    .unwrap()
                    .contains(SECRET);
            held += usize::from(holds);
            // What the Store reads from the edit as it stands, were the CLI to send it.
            let raw = store.write_trusted(
                &who(),
                &asked,
                &Trusted {
                    from_cli: true,
                    ..Trusted::default()
                },
            );
            let reads_text = raw.as_ref().is_err_and(read_secret_text);
            read += usize::from(reads_text);
            // A login the CLI can't read it refuses before it sends anything.
            let logins = asked.carries_plaintext_login();
            if !asked.carries_plaintext_secret() && matches!(logins, Ok(false)) {
                assert!(!reads_text && !holds, "missed: {asked:?}");
                continue;
            }
            let mut sent = asked.clone();
            let sealed = sent.map_plaintext_secrets(
                |error| error,
                |secret| {
                    secret.admit()?;
                    let sealed = backend::client_sealed(&uuid(2), &uuid(3), secret.key(), 1);
                    Ok(Some(serde_json::from_value(sealed).unwrap()))
                },
            );
            let sealed = sealed.and_then(|()| {
                sent.map_plaintext_logins(
                    |error| error,
                    |_, _, _| Ok(ployz_store::testing::login("cli")),
                )
            });
            match sealed {
                Err(refused) => {
                    assert!(!format!("{refused:?}").contains(SECRET), "{refused:?}");
                }
                Ok(()) => {
                    let written = cli(&store, sent.changes.clone());
                    assert!(
                        !written.as_ref().is_err_and(read_secret_text),
                        "sent in the clear: {asked:?} as {sent:?}: {written:?}"
                    );
                    if reads_text || holds {
                        assert!(!format!("{sent:?}").contains(SECRET), "{sent:?}");
                    }
                }
            }
        }
    }
    // The Store read a secret's text from many of these shapes, so the CLI was tried on
    // each of them.
    assert!(read >= 20, "{read}");
    // Most shapes put a secret's text in a variable's value, whether or not the Store
    // reaches its old-CLI refusal before refusing the edit for something else.
    assert!(held >= 240, "{held}");
}

#[test]
fn the_refusal_of_a_secret_s_plain_text_is_pinned_for_the_cli_and_for_anyone_else() {
    let store = backend::open();
    shop(&store);
    let cli = Trusted {
        from_cli: true,
        ..Trusted::default()
    };
    for (value, key) in [
        (json!({ "secret": SECRET }), "TOKEN"),
        (
            json!({ "value": { "secret": SECRET }, "exported": true }),
            "TOKEN",
        ),
    ] {
        let path = format!("web.env.{key}");
        let error = edit_trusted(&store, &path, value.clone(), &cli).unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str(), error.details),
            (
                RpcErrorCode::Unsupported,
                "TOKEN: update ployz to set a Sealed value.",
                json!({
                    "variable": "TOKEN",
                    "next": "curl -fsSL https://ployz.sh | sh",
                    "follow_up": { "kind": "update_client", "beta": false },
                }),
            )
        );
        let error = edit(&store, &path, value).unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str(), error.details),
            (
                RpcErrorCode::InvalidArgument,
                "TOKEN: secrets are sealed on your device",
                json!({ "variable": "TOKEN" }),
            )
        );
    }
}
