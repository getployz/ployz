use super::*;

#[test]
fn a_login_no_server_trusts_yet_leaves_no_device_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let first = LoginKey::read(&config).unwrap();

    assert_eq!(key::load(&key::path(&config)).unwrap(), None);
    assert_eq!(LoginKey::read(&config).unwrap().public(), first.public());
}

#[test]
fn a_kept_key_becomes_the_device_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let login = LoginKey::read(&config).unwrap();
    login.keep().unwrap();

    let kept = key::load(&key::path(&config)).unwrap().unwrap();
    assert_eq!(key::public(&kept), login.public());
    assert!(!key::request_path(&config).exists());
}

#[test]
fn a_device_key_already_there_is_filed_and_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let requested = LoginKey::read(&config).unwrap();
    let leftover = key::generate();
    assert!(key::store(&key::path(&config), &leftover).unwrap());

    let login = LoginKey::read(&config).unwrap();
    assert_eq!(login.public(), key::public(&leftover));
    requested.keep().unwrap();

    assert_eq!(key::load(&key::path(&config)).unwrap(), Some(leftover));
    assert!(key::request_path(&config).exists());
}

fn refusing(refusal: AuthorityRefusal) -> RpcError {
    RpcError::forbidden(format!("This Server refused the key change: {refusal}"))
        .with_details(json!({ "capability": ployz_core::KEY_STEP_CAPABILITY }))
}

fn token(cloud: String) -> Credential {
    Credential::Token {
        cloud,
        token: crate::cloud::login::Secret::new("ployz_secret".to_owned()),
        from: crate::cloud::account::TokenFrom::Env,
    }
}

fn login_matches() -> clap::ArgMatches {
    crate::cli::command().get_matches_from(["ployz", "login"])
}

#[test]
fn only_a_server_that_distrusts_the_passkey_counts_as_refusing_it() {
    assert!(distrusts_passkey(&refusing(
        AuthorityRefusal::UnknownPasskey
    )));
    assert!(!distrusts_passkey(&refusing(AuthorityRefusal::Expired)));
}

#[tokio::test]
async fn a_refused_approval_is_dropped_in_cloud_and_names_the_passkey_and_each_fix() {
    let key = key::public(&key::generate());
    let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let told = heard.clone();
    let cloud = crate::cloud::account::testing::fake_cloud(move |route, body| {
        told.lock()
            .unwrap()
            .push((route.to_owned(), body.to_owned()));
        (
            200,
            json!({
                "passkey": { "check_code": "q3x7m-fk2pa-b4c5d-e6f7g", "install_line": "pk1_abc" },
                "approve_from": "abcde23456",
            }),
        )
    });
    let root = login_matches();

    let refusal = report_refusal(
        &token(cloud),
        key,
        "{}",
        vec!["np1-vm-1".to_owned()],
        &[],
        &root,
    )
    .await;

    let (route, body) = heard.lock().unwrap().first().cloned().unwrap();
    assert_eq!(
        route,
        format!("POST /api/cli/device-requests/{}/refusal", key.code())
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        json!({
            "key": key.to_string(),
            "approval": "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a",
            "servers": ["np1-vm-1"],
            "devices": [],
        })
    );
    assert_eq!(
        serde_json::to_value(&refusal).unwrap(),
        json!({
            "servers": ["np1-vm-1"],
            "passkey": "q3x7m-fk2pa-b4c5d-e6f7g",
            "next": [
                { "on": "trusted_device", "device": "abcde23456", "run": "ployz device approve q3x7m-fk2pa-b4c5d-e6f7g" },
                { "on": "each_server", "servers": ["np1-vm-1"], "run": "sudo ployz key add pk1_abc" },
                { "on": "this_computer", "run": "ployz login" },
            ],
        })
    );
    assert_eq!(
        refusal.warning(),
        "np1-vm-1 refused this computer: it doesn't trust passkey q3x7m-fk2pa-b4c5d-e6f7g."
    );
    assert_eq!(
        refusal.next_lines(),
        [
            "trust it from device abcde23456: ployz device approve q3x7m-fk2pa-b4c5d-e6f7g",
            "or on np1-vm-1: sudo ployz key add pk1_abc",
            "or run ployz login and approve with a passkey your servers trust",
        ]
    );
}

#[tokio::test]
async fn a_refusal_cloud_cant_name_still_offers_a_new_approval() {
    let key = key::public(&key::generate());
    let cloud = crate::cloud::account::testing::fake_cloud(|_, _| {
        (200, json!({ "passkey": null, "approve_from": null }))
    });
    let root = login_matches();

    let refusal = report_refusal(
        &token(cloud),
        key,
        "{}",
        vec!["a".to_owned(), "b".to_owned()],
        &[],
        &root,
    )
    .await;

    assert_eq!(
        refusal.warning(),
        "a, b refused this computer: they don't trust the passkey you used."
    );
    assert_eq!(
        refusal.next_lines(),
        ["run ployz login and approve with a passkey your servers trust"]
    );
}
