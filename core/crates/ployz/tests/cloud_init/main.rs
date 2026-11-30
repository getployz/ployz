//! `ployz server add` join and initialize paths against fake enroll HTTP.

mod catch_up;
mod daemon_sync;
mod founder_resumption;
mod harness;
mod pin;
mod policy;
mod recovery;
mod region;
mod setup_report;
mod signed_in;

use harness::{
    EnrollListen, EventLog, JOIN_CONFIRMATION, JoinDaemon, PAIRING, RESET_PUBLIC_KEY, TOKEN,
    approved_registration, default_policy, founder_machine, ingress_on, registration,
    serve_machine, serve_restarting_machine,
};
use ployz::connect::Call;
use ployz_core::{EnrollAs, EnrollRequest, InspectRequest, LocalMachinePhase, Registered, op};
use serde_json::json;

#[tokio::test]
async fn cloud_init_join_participates() {
    let registration = registration();
    let machine_id = registration.assigned_machine.id;
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration.clone()).lose_lifecycle_reply();
    let machine_addr = serve_machine(daemon.clone()).await;

    let mut child = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-stdin",
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(
        &mut child.stdin.take().unwrap(),
        format!("{TOKEN}\n").as_bytes(),
    )
    .await
    .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Joined Server joiner."), "{stdout}");
    assert_eq!(
        daemon.join_attempts(),
        2,
        "a lost Enroll reply is resent and replayed"
    );
    let joined = daemon.join_request();
    assert_eq!(joined.registration.assigned_machine.id, machine_id);
    let device: ployz_core::DeviceKey =
        ployz_core::authority::Signer::from_seed(&harness::DEVICE_SEED)
            .public()
            .into();
    assert_eq!(
        joined.pin.map(|pin| pin.devices),
        Some(vec![device]),
        "a join run from a person's CLI is pinned to its device, so Cloud can't forge it"
    );

    assert!(
        daemon.ensure_requests().is_empty(),
        "Join without observed Globals must not place slots"
    );

    assert_eq!(
        enroll.paths(),
        [
            "/api/enroll".to_owned(),
            "/api/enroll/callback".to_owned(),
            "/api/enroll/callback".to_owned(),
        ]
    );
    assert_eq!(
        enroll.publications(),
        [json!({
            "stage": "publish",
            "machineId": machine_id.as_str(),
            "pairingCredential": PAIRING,
            "capability": harness::fixture_capability().to_secret_string(),
        })]
    );
    assert_eq!(
        enroll.callbacks(),
        [json!({
            "machineId": machine_id.as_str(),
            "pairingCredential": PAIRING,
        })]
    );
}

/// Run over SSH from a computer with no device key, nothing could pin the join, so Cloud
/// could bring the Server up under a device of its own. The add stops before the Server
/// enrolls.
#[tokio::test]
async fn a_join_over_ssh_from_a_computer_with_no_device_key_refuses_before_enrolling() {
    let registration = registration();
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": { "secret": PAIRING },
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration);
    let machine_addr = serve_machine(daemon.clone()).await;
    let config = tempfile::tempdir().unwrap();

    let output = harness::cli()
        .env("PLOYZ_CONFIG", config.path().join("config.yaml"))
        .env("PLOYZ_ENROLL_TOKEN", TOKEN)
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .output()
        .await
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("this computer has no device key"),
        "{stderr}"
    );
    assert_eq!(daemon.join_attempts(), 0);
}

async fn add_through_cloud(daemon: JoinDaemon, enroll: &EnrollListen) -> std::process::Output {
    add_through_cloud_at(serve_machine(daemon).await, enroll).await
}

async fn add_through_cloud_at(
    machine_addr: std::net::SocketAddr,
    enroll: &EnrollListen,
) -> std::process::Output {
    let mut child = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-stdin",
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(
        &mut child.stdin.take().unwrap(),
        format!("{TOKEN}\n").as_bytes(),
    )
    .await
    .unwrap();
    child.wait_with_output().await.unwrap()
}

#[tokio::test]
async fn an_approved_join_relays_the_joiners_confirmation_through_cloud() {
    let registration = approved_registration();
    let join = json!({
        "kind": "join",
        "storage": "none",
        "pairing": { "secret": PAIRING },
        "registration": registration,
    });
    let enroll = EnrollListen::script([join.clone(), join]).await;
    let output = add_through_cloud(JoinDaemon::new(registration), &enroll).await;
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let confirmations = enroll
        .posts()
        .into_iter()
        .map(|post| post.get("joinConfirmation").cloned())
        .collect::<Vec<_>>();
    assert_eq!(
        confirmations,
        [None, Some(json!(JOIN_CONFIRMATION.to_string()))],
        "the identity, then the identity with the confirmation"
    );
    assert_eq!(
        enroll.paths().get(..2),
        Some(["/api/enroll".to_owned(), "/api/enroll".to_owned()].as_slice())
    );
}

/// The joiner's daemon restarts after it enrolls, which closes the connection that
/// enrolled it. The restrictions its confirmation was answered with still reach it, over a
/// new connection, and the join finishes.
#[tokio::test]
async fn an_approved_join_hands_over_its_restrictions_after_the_joiners_restart() {
    let registration = approved_registration();
    let mut confirmed = registration.clone();
    confirmed.restrictions = Some(ployz_core::JoinRestrictions {
        set: ployz_core::JoinRestrictionSet {
            removed_keys: Vec::new(),
            removed_members: Vec::new(),
            floors: std::collections::BTreeMap::new(),
        },
        tag: ployz_core::authority::join::RestrictionTag([3; 32]),
    });
    let reply = |registration: &ployz_core::Registered| {
        json!({
            "kind": "join",
            "storage": "none",
            "pairing": { "secret": PAIRING },
            "registration": registration,
        })
    };
    let enroll = EnrollListen::script([reply(&registration), reply(&confirmed)]).await;
    let daemon = JoinDaemon::new(registration).taking_restrictions_after_a_restart();
    let output =
        add_through_cloud_at(serve_restarting_machine(daemon.clone()).await, &enroll).await;

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(daemon.restrictions_taken(), 1);
}

#[tokio::test]
async fn an_approved_join_to_a_server_that_cannot_confirm_stops_and_names_the_update() {
    let registration = approved_registration();
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": { "secret": PAIRING },
        "registration": registration,
    }))
    .await;
    let output = add_through_cloud(
        JoinDaemon::new(registration).predating_confirmation(),
        &enroll,
    )
    .await;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Update ployz on it"), "{stderr}");
    assert_eq!(
        enroll.posts().len(),
        1,
        "nothing is relayed without a confirmation"
    );
}

/// A Cloud that strips the capsule from its join reply can't make a Server join: the Server
/// refuses, the command fails naming the refusal, and Cloud hears of no enrollment.
#[tokio::test]
async fn a_join_cloud_sent_without_its_capsule_fails_and_reports_nothing() {
    let registration = registration();
    assert!(registration.sealing_key.is_none());
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": { "secret": PAIRING },
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration).refusing_unsigned_joins();
    let output = add_through_cloud(daemon.clone(), &enroll).await;

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("the join approval carries no signature"),
        "{stderr}"
    );
    assert_eq!(daemon.join_attempts(), 1);
    assert_eq!(enroll.posts().len(), 1, "only the identity reaches Cloud");
    assert!(enroll.callbacks().is_empty(), "{:?}", enroll.callbacks());
}

/// `--public-ip` and `--wg-endpoint` reach Cloud's registration and stay pinned, as on a
/// direct join, so the daemon doesn't swap in a detected address (#3515).
#[tokio::test]
async fn cloud_join_advertises_and_pins_the_chosen_addresses() {
    let registration = registration();
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": { "secret": PAIRING },
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration);
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::device_cli()
        .env("PLOYZ_ENROLL_TOKEN", TOKEN)
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--public-ip",
            "2001:db8::2f",
            "--wg-endpoint",
            "[2001:db8::2f]:51820",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let identity = enroll.posts().first().unwrap().clone();
    assert_eq!(identity.get("publicIp"), Some(&json!("2001:db8::2f")));
    assert_eq!(
        identity.get("advertisedEndpoints"),
        Some(&json!(["[2001:db8::2f]:51820"]))
    );
    assert_eq!(
        daemon.join_request().pinned,
        ployz_core::PinnedAddresses {
            public_ip: true,
            advertised_endpoints: true,
        }
    );
}

#[tokio::test]
async fn cloud_founder_advertises_and_pins_the_chosen_public_ip() {
    let founder = founder_machine();
    let enroll = EnrollListen::start(json!({
        "kind": "initialize",
        "resumed": false,
        "storage": "none",
        "pairing": { "secret": PAIRING },
    }))
    .await;
    let daemon = JoinDaemon::new(Registered {
        assigned_machine: founder,
        visible_peers: Vec::new(),
        target_versions: Default::default(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    });
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::cli()
        .env("PLOYZ_ENROLL_TOKEN", TOKEN)
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--cloud-url",
            &enroll.url,
            "--name",
            "founder",
            "--public-ip",
            "2001:db8::31",
            "--accepts-ingress=false",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        enroll.posts().first().unwrap().get("publicIp"),
        Some(&json!("2001:db8::31"))
    );
    let initialized = daemon.initialize_request();
    assert_eq!(initialized.public_ip, Some("2001:db8::31".parse().unwrap()));
    assert_eq!(
        initialized.pinned,
        ployz_core::PinnedAddresses {
            public_ip: true,
            advertised_endpoints: false,
        }
    );
}

#[tokio::test]
async fn cloud_zfs_rejects_a_remote_machine_before_join() {
    let mut registration = registration();
    registration.assigned_machine.accepts_ingress = false;
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "zfs",
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration);
    let machine_addr = serve_machine(daemon).await;

    let output = init_cloud(
        &format!("ssh://root@{machine_addr}"),
        &enroll.url,
        "joiner",
        false,
        true,
    )
    .await;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(
            "zfs storage preparation requires running ployz server add on the Server itself"
        ),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let details = connect_daemon(machine_addr)
        .await
        .call::<op::Inspect>(InspectRequest::default(), Call::read())
        .await
        .unwrap();
    assert_eq!(details.phase, LocalMachinePhase::Uninitialized);
}

/// Cloud registers a forgotten Server afresh, so the plain add is refused. Its token now
/// belongs to the forgotten identity, which `--reset` replaces, so the refusal sends the
/// user for a new token before resetting anything.
#[tokio::test]
async fn a_forgotten_server_is_refused_and_told_to_make_a_new_token() {
    let registration = registration();
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": { "secret": PAIRING },
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration).participating();
    let machine_addr = serve_machine(daemon.clone()).await;

    let mut child = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-stdin",
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(
        &mut child.stdin.take().unwrap(),
        format!("{TOKEN}\n").as_bytes(),
    )
    .await
    .unwrap();
    let output = child.wait_with_output().await.unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("already participates, but Cloud doesn't list it as joined"),
        "{stderr}"
    );
    assert!(
        stderr.contains("make a new token with `ployz server add --command --reset`"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("server forget"),
        "a daemon that runs the assigned Machine is never offered for forgetting: {stderr}"
    );
    assert_eq!(daemon.reset_count(), 0);
    assert_eq!(daemon.join_attempts(), 0);
}

/// Cloud has claimed the add's token for the Server's current identity before the CLI finds it
/// already initialised. `--reset` replaces that identity, so the refusal sends the user for a
/// new token before resetting anything.
#[tokio::test]
async fn an_initialised_server_is_refused_and_told_to_make_a_new_token() {
    let registration = registration();
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": { "secret": PAIRING },
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration).resetting();
    let machine_addr = serve_machine(daemon.clone()).await;

    let mut child = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-stdin",
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(
        &mut child.stdin.take().unwrap(),
        format!("{TOKEN}\n").as_bytes(),
    )
    .await
    .unwrap();
    let output = child.wait_with_output().await.unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("This Server is already initialised"),
        "{stderr}"
    );
    assert!(
        stderr.contains("make a new token with `ployz server add --command --reset`"),
        "{stderr}"
    );
    assert_eq!(daemon.join_attempts(), 0);
}

#[tokio::test]
async fn cloud_init_initialize_participates() {
    let founder = founder_machine();
    let machine_id = founder.id;
    let pairing = json!({ "secret": PAIRING });
    let events = EventLog::default();
    let enroll = EnrollListen::script_recording(
        [json!({
            "kind": "initialize",
            "resumed": false,
            "storage": "none",
            "pairing": pairing,
        })],
        events.clone(),
    )
    .await;
    let daemon = JoinDaemon::new(Registered {
        assigned_machine: founder,
        visible_peers: Vec::new(),
        target_versions: Default::default(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    })
    .with_events(events.clone());
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::cli()
        .env("PLOYZ_ENROLL_TOKEN", TOKEN)
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--cloud-url",
            &enroll.url,
            "--name",
            "founder",
            "--network",
            "10.210.0.0/16",
            "--wg-mtu",
            "1400",
            "--accepts-services=false",
            "--accepts-ingress=false",
            "--label-add",
            "pool=build",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Initialised Server founder;"), "{stdout}");

    let initialized = daemon.initialize_request();
    assert_eq!(initialized.name.as_str(), "founder");
    assert!(
        !initialized.initial_policy.accepts_services,
        "Initialize must carry the complete initial policy"
    );
    assert!(!initialized.initial_policy.accepts_ingress);
    assert_eq!(
        initialized
            .initial_policy
            .labels
            .get("pool")
            .unwrap()
            .as_str(),
        "build"
    );
    assert_eq!(
        enroll.posts().first().unwrap().get("initialPolicy"),
        Some(&serde_json::to_value(&initialized.initial_policy).unwrap())
    );
    assert_eq!(initialized.cluster_network.to_string(), "10.210.0.0/16");
    assert_eq!(initialized.wireguard_mtu, Some(1400));

    assert_eq!(
        enroll.paths(),
        [
            "/api/enroll".to_owned(),
            "/api/enroll/callback".to_owned(),
            "/api/enroll/callback".to_owned(),
        ]
    );
    assert_eq!(
        enroll.publications(),
        [json!({
            "stage": "publish",
            "machineId": machine_id.as_str(),
            "pairingCredential": PAIRING,
            "capability": harness::fixture_capability().to_secret_string(),
        })]
    );
    let secret = harness::fixture_capability().to_secret_string();
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&secret));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(&secret));
    assert_eq!(
        enroll.callbacks(),
        [json!({
            "machineId": machine_id.as_str(),
            "pairingCredential": PAIRING,
        })]
    );

    assert_eq!(
        events.entries(),
        ["initialize", "set_management_client", "publish", "callback"]
    );
}

#[tokio::test]
async fn an_unnamed_server_on_an_empty_hostname_asks_cloud_with_a_generated_name() {
    let enroll = EnrollListen::script([]).await;
    let daemon = JoinDaemon::new(registration());
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Naming this Server server-"), "{stderr}");
    let posts = enroll.posts();
    let name = posts
        .first()
        .and_then(|post| post.get("name"))
        .and_then(|name| name.as_str());
    assert!(
        name.is_some_and(|name| name.starts_with("server-")),
        "{posts:?}"
    );
}

#[tokio::test]
async fn cloud_init_retries_not_yet_then_joins() {
    let registration = registration();
    let machine_id = registration.assigned_machine.id;
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::script([
        json!({"kind": "not_yet", "retryAfter": 0}),
        json!({
            "kind": "join",
            "storage": "none",
            "pairing": pairing,
            "registration": registration,
        }),
    ])
    .await;
    let daemon = JoinDaemon::new(registration.clone());
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Joined Server joiner."), "{stdout}");

    let posts = enroll.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts.first(), posts.get(1));
    assert_eq!(
        posts.first().and_then(|post| post.get("protocolVersion")),
        Some(&json!(1))
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Another Machine is founding this Organization; waiting"),
        "{stderr}"
    );
    assert_eq!(
        stderr
            .matches("Asking Cloud to enroll this Server…")
            .count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        enroll.paths(),
        [
            "/api/enroll".to_owned(),
            "/api/enroll".to_owned(),
            "/api/enroll/callback".to_owned(),
            "/api/enroll/callback".to_owned(),
        ]
    );
    assert_eq!(enroll.publications().len(), 1);
    assert_eq!(
        enroll.callbacks(),
        [json!({
            "machineId": machine_id.as_str(),
            "pairingCredential": PAIRING,
        })]
    );
}

#[tokio::test]
async fn cloud_init_retries_not_yet_then_initializes() {
    let founder = founder_machine();
    let machine_id = founder.id;
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::script([
        json!({"kind": "not_yet", "retryAfter": 0}),
        json!({
            "kind": "initialize",
            "resumed": false,
            "storage": "none",
            "pairing": pairing,
        }),
    ])
    .await;
    let daemon = JoinDaemon::new(Registered {
        assigned_machine: founder,
        visible_peers: Vec::new(),
        target_versions: Default::default(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    });
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "founder",
            "--accepts-ingress=false",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Initialised Server founder;"), "{stdout}");

    let posts = enroll.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts.first(), posts.get(1));
    assert_eq!(
        enroll.callbacks(),
        [json!({
            "machineId": machine_id.as_str(),
            "pairingCredential": PAIRING,
        })]
    );
    daemon.initialize_request();
}

async fn init_cloud(
    connect: &str,
    enroll_url: &str,
    name: &str,
    reset: bool,
    yes: bool,
) -> std::process::Output {
    let mut command = harness::device_cli();
    command.args([
        "--connect",
        connect,
        "server",
        "add",
        "--token-file",
        harness::token_file(),
        "--cloud-url",
        enroll_url,
        "--name",
        name,
        "--accepts-ingress=false",
    ]);
    if reset {
        command.arg("--reset");
    }
    if yes {
        command.arg("--yes");
    }
    command.output().await.unwrap()
}

#[tokio::test]
async fn initialized_machine_yes_refuses_reset_without_explicit_reset() {
    let founder = founder_machine();
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(
        json!({ "kind": "initialize", "resumed": false, "storage": "none", "pairing": pairing }),
    )
    .await;
    let daemon = JoinDaemon::new(Registered {
        assigned_machine: founder.clone(),
        visible_peers: Vec::new(),
        target_versions: Default::default(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    });
    let machine_addr = serve_machine(daemon.clone()).await;
    let mut client = connect_daemon(machine_addr).await;
    client
        .call::<op::Enroll>(
            EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: founder.name,
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: founder.advertised_endpoints,
                    grant: Some(ployz_core::FoundingGrant::Claim {
                        claim: ployz_core::FoundingClaim::of_pairing(PAIRING),
                    }),
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            },
            Call::keyed(),
        )
        .await
        .unwrap();

    let output = init_cloud(
        &format!("ssh://root@{machine_addr}"),
        &enroll.url,
        "founder",
        false,
        true,
    )
    .await;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("new founding claim requires an uninitialized Server"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(daemon.reset_count(), 0);
    assert_eq!(enroll.posts().len(), 1);
}

#[tokio::test]
async fn rerun_on_the_founded_machine_does_not_claim_to_found_it() {
    let founder = founder_machine();
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(
        json!({ "kind": "initialize", "resumed": true, "storage": "none", "pairing": pairing }),
    )
    .await;
    let daemon = JoinDaemon::new(Registered {
        assigned_machine: founder.clone(),
        visible_peers: Vec::new(),
        target_versions: Default::default(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    });
    let machine_addr = serve_machine(daemon.clone()).await;
    let mut client = connect_daemon(machine_addr).await;
    client
        .call::<op::Enroll>(
            EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: ployz_core::InitialMachinePolicy {
                        accepts_ingress: false,
                        ..default_policy()
                    },
                    name: founder.name.clone(),
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: founder.advertised_endpoints.clone(),
                    grant: Some(ployz_core::FoundingGrant::Claim {
                        claim: ployz_core::FoundingClaim::of_pairing(PAIRING),
                    }),
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            },
            Call::keyed(),
        )
        .await
        .unwrap();

    let output = init_cloud(
        &format!("ssh://root@{machine_addr}"),
        &enroll.url,
        "founder",
        false,
        true,
    )
    .await;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("Enrolled Server founder."), "{stdout}");
    assert!(
        !stdout.contains("Initialised") && !stdout.contains("deploys"),
        "{stdout}"
    );
    assert_eq!(daemon.reset_count(), 0);
}

#[tokio::test]
async fn invalid_cluster_network_does_not_reset_an_initialized_machine() {
    let founder = founder_machine();
    let enroll = EnrollListen::start(json!({
        "kind": "initialize",
        "resumed": false,
        "storage": "none",
        "pairing": json!({ "secret": PAIRING }),
    }))
    .await;
    let daemon = JoinDaemon::new(Registered {
        assigned_machine: founder.clone(),
        visible_peers: Vec::new(),
        target_versions: Default::default(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    });
    let machine_addr = serve_machine(daemon.clone()).await;
    connect_daemon(machine_addr)
        .await
        .call::<op::Enroll>(
            EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: founder.name,
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: founder.advertised_endpoints,
                    grant: Some(ployz_core::FoundingGrant::Claim {
                        claim: ployz_core::FoundingClaim::of_pairing(PAIRING),
                    }),
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            },
            Call::keyed(),
        )
        .await
        .unwrap();

    let output = harness::cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "founder",
            "--network",
            "not-a-cidr",
            "--reset",
            "--yes",
            "--accepts-ingress=false",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(daemon.reset_count(), 0);
    assert!(enroll.posts().is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid value '<VALUE>' for '--network <network>'"),
        "{stderr}"
    );
}

#[tokio::test]
async fn reset_enroll_posts_the_rotated_public_key() {
    let local = registration();
    let mut assigned = local.clone();
    assigned.assigned_machine.accepts_ingress = false;
    assigned.assigned_machine.id = ployz_core::MachineId::parse("c".repeat(32)).unwrap();
    let pairing = json!({ "secret": PAIRING });
    let mut rotated = assigned.clone();
    rotated.assigned_machine.public_key = RESET_PUBLIC_KEY;
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": rotated,
    }))
    .await;
    let daemon = JoinDaemon::new(local.clone());
    let machine_addr = serve_machine(daemon.clone()).await;
    let mut client = connect_daemon(machine_addr).await;
    client
        .call::<op::Enroll>(
            EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: local.assigned_machine.name,
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: local.assigned_machine.advertised_endpoints,
                    grant: Some(ployz_core::FoundingGrant::Claim {
                        claim: ployz_core::FoundingClaim::of_pairing(PAIRING),
                    }),
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            },
            Call::keyed(),
        )
        .await
        .unwrap();
    let before = daemon.public_key();

    let output = init_cloud(
        &format!("ssh://root@{machine_addr}"),
        &enroll.url,
        "rejoined",
        true,
        true,
    )
    .await;
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(daemon.reset_count(), 1);
    assert_ne!(daemon.public_key(), before);
    let posted = enroll.posts();
    assert_eq!(posted.len(), 1);
    assert_eq!(
        posted.first().and_then(|post| post.get("publicKey")),
        Some(&json!(daemon.public_key().to_string()))
    );
    assert_eq!(
        daemon
            .join_request()
            .registration
            .assigned_machine
            .public_key,
        daemon.public_key()
    );
}

#[tokio::test]
async fn reset_enroll_does_not_occupy_the_name_with_the_pre_reset_key() {
    let local = registration();
    let mut assigned = local.clone();
    assigned.assigned_machine.accepts_ingress = false;
    assigned.assigned_machine.id = ployz_core::MachineId::parse("c".repeat(32)).unwrap();
    assigned.assigned_machine.name = ployz_core::MachineName::parse("rejoined").unwrap();
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::occupying_join(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": assigned,
    }))
    .await;
    let daemon = JoinDaemon::new(local.clone());
    let machine_addr = serve_machine(daemon.clone()).await;
    let mut client = connect_daemon(machine_addr).await;
    client
        .call::<op::Enroll>(
            EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: local.assigned_machine.name,
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: local.assigned_machine.advertised_endpoints,
                    grant: Some(ployz_core::FoundingGrant::Claim {
                        claim: ployz_core::FoundingClaim::of_pairing(PAIRING),
                    }),
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            },
            Call::keyed(),
        )
        .await
        .unwrap();

    let output = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        init_cloud(
            &format!("ssh://root@{machine_addr}"),
            &enroll.url,
            "rejoined",
            true,
            true,
        ),
    )
    .await
    .expect("enroll must finish; not_yet means the first POST occupied the name");
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let posted: Vec<String> = enroll
        .posts()
        .iter()
        .map(|post| {
            post.get("publicKey")
                .and_then(serde_json::Value::as_str)
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(posted, [daemon.public_key().to_string()]);
    assert_eq!(
        daemon
            .join_request()
            .registration
            .assigned_machine
            .public_key,
        daemon.public_key()
    );
}

#[tokio::test]
async fn join_places_observed_ingress_on_this_machine() {
    let founder = founder_machine();
    let mut registration = registration();
    registration.visible_peers = vec![founder.clone()];
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration.clone()).with_containers(vec![ingress_on(&founder)]);
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Joined Server joiner"), "{stdout}");
    assert!(daemon.ensure_requests().is_empty());
    assert_eq!(
        daemon.door_requests(),
        [ployz_core::SetIngressDoorsRequest {
            doors: ployz_core::IngressDoors::public(),
            proxy_service: ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
            sealed_token: None,
        }]
    );
}

#[tokio::test]
async fn partial_peer_observation_warns_that_catch_up_did_not_run() {
    let founder = founder_machine();
    let mut unreachable = founder.clone();
    unreachable.id = ployz_core::MachineId::parse("d".repeat(32)).unwrap();
    unreachable.name = ployz_core::MachineName::parse("unreachable").unwrap();
    let mut registration = registration();
    registration.visible_peers = vec![founder.clone(), unreachable.clone()];
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration)
        .with_containers(vec![ingress_on(&founder)])
        .fail_list_on(unreachable.id);
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "the join stands: {stderr}");
    assert!(stderr.contains("partial Service observations"), "{stderr}");
    assert!(
        stderr.contains("Server joiner joined, but Global catch-up didn't run"),
        "{stderr}"
    );
    assert!(
        stderr.contains("observations: unreachable: "),
        "the unseen Server reads by name: {stderr}"
    );
    assert!(!stderr.contains(unreachable.id.as_str()), "{stderr}");
    assert!(daemon.ensure_requests().is_empty());
    daemon.join_request();
}

#[tokio::test]
async fn join_ingress_rejection_is_durable_and_still_places_other_globals() {
    let founder = founder_machine();
    let mut registration = registration();
    registration.assigned_machine.accepts_ingress = false;
    registration.visible_peers = vec![founder.clone()];
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration).with_containers(vec![
        ingress_on(&founder),
        global_on(&founder, "app", "api"),
    ]);
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--accepts-ingress=false",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let ensured = daemon.ensure_requests();
    assert_eq!(ensure_names(&ensured), [("app", "api")]);
    assert!(daemon.containers().iter().all(|container| {
        container.machine_id == founder.id || container.resolved_spec.name.as_str() != "ingress"
    }));
    let details = connect_daemon(machine_addr)
        .await
        .call::<op::Inspect>(InspectRequest::default(), Call::read())
        .await
        .unwrap();
    assert!(!details.machine.unwrap().accepts_ingress);
}

#[tokio::test]
async fn join_fails_visibly_when_expected_ingress_cannot_be_placed() {
    let founder = founder_machine();
    let mut registration = registration();
    registration.visible_peers = vec![founder.clone()];
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration.clone())
        .with_containers(vec![ingress_on(&founder)])
        .fail_ensure();
    let machine_addr = serve_machine(daemon).await;

    let output = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(3),
        "Join must exit partial when Ingress Proxy cannot be placed"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("Joined Server"), "stdout: {stdout}");
    assert!(
        stderr.contains("Global catch-up is incomplete"),
        "stderr: {stderr}"
    );
    catch_up::assert_ingress_retry(&stderr);
}

#[tokio::test]
async fn join_starts_created_ingress_before_success() {
    let founder = founder_machine();
    let mut registration = registration();
    let joiner = registration.assigned_machine.clone();
    registration.visible_peers = vec![founder.clone()];
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let mut created = ingress_on(&joiner);
    created
        .try_update(|parts| {
            parts.container_id = ployz_core::ContainerId::parse("b".repeat(64)).unwrap();
            parts.runtime = ployz_core::ContainerRuntimeObservation::Created;
        })
        .unwrap();
    let daemon = JoinDaemon::new(registration).with_containers(vec![ingress_on(&founder), created]);
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(daemon.ensure_requests().is_empty());
    assert_eq!(daemon.door_requests().len(), 1, "the daemon starts it");
    assert!(daemon.containers().iter().any(|container| {
        container.container_id.as_str() == "b".repeat(64)
            && matches!(
                container.runtime,
                ployz_core::ContainerRuntimeObservation::Running { .. }
            )
    }));
}

#[tokio::test]
async fn two_concurrent_joins_each_set_ingress_locally() {
    let founder = founder_machine();
    let (first, second) = tokio::join!(
        join_against_founder(&founder),
        join_against_founder(&founder),
    );
    assert_eq!(first.len(), 1, "first Joiner must set its Ingress Proxy");
    assert_eq!(second.len(), 1, "second Joiner must set its Ingress Proxy");
}

async fn join_against_founder(
    founder: &ployz_core::Machine,
) -> Vec<ployz_core::SetIngressDoorsRequest> {
    let mut registration = registration();
    registration.assigned_machine.id = ployz_core::MachineId::random();
    registration.visible_peers = vec![founder.clone()];
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration.clone()).with_containers(vec![ingress_on(founder)]);
    let machine_addr = serve_machine(daemon.clone()).await;
    let output = harness::device_cli()
        .args([
            "--connect",
            &format!("ssh://root@{machine_addr}"),
            "server",
            "add",
            "--token-file",
            harness::token_file(),
            "--cloud-url",
            &enroll.url,
            "--name",
            "joiner",
            "--yes",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(daemon.ensure_requests().is_empty());
    daemon.door_requests()
}

fn ensure_names(requests: &[ployz_core::NewContainer]) -> Vec<(&str, &str)> {
    requests
        .iter()
        .map(|request| {
            (
                request.slot.namespace.as_str(),
                request.resolved_spec.name.as_str(),
            )
        })
        .collect()
}

async fn connect_daemon(address: std::net::SocketAddr) -> ployz::connect::Client {
    ployz::connect::connect_selected_with(
        ployz::context::SelectedConnections {
            source: ployz::context::ConnectionSource::Direct,
            connections: vec![ployz::context::Connection::tcp(address)],
        },
        std::sync::Arc::new(ployz::connect::SystemConnector::default()),
    )
    .await
    .unwrap()
}

fn global_on(
    machine: &ployz_core::Machine,
    namespace: &str,
    name: &str,
) -> ployz_core::ContainerObservation {
    let spec: ployz_core::RequestedServiceSpec = serde_json::from_value(json!({
        "name": name,
        "mode": { "mode": "global" },
        "container": { "image": "nginx", "pull_policy": "missing" }
    }))
    .unwrap();
    container_on(
        machine,
        spec.to_resolved(
            ployz_core::ServiceId::parse("a".repeat(32)).unwrap(),
            ployz_core::ResolvedUpdateConfig::default(),
        )
        .expect("volume graph is scoped"),
        ployz_core::Namespace::parse(namespace).unwrap(),
        'b',
    )
}

fn container_on(
    machine: &ployz_core::Machine,
    spec: ployz_core::ResolvedServiceSpec,
    namespace: ployz_core::Namespace,
    hex: char,
) -> ployz_core::ContainerObservation {
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ployz_core::ContainerId::parse(hex.to_string().repeat(64)).unwrap(),
        display_name: format!("{}-{hex}", spec.name),
        created_at_unix_nanos: 1,
        machine_id: machine.id,
        namespace,
        kind: ployz_core::ContainerKind::ServiceContainer,
        runtime: ployz_core::ContainerRuntimeObservation::Running {
            health: ployz_core::HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec: spec,
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
    })
    .unwrap()
}

#[tokio::test]
async fn enrollment_token_comes_from_exactly_one_source() {
    for extra in [
        ["--token-stdin"].as_slice(),
        ["--token-file", harness::token_file()].as_slice(),
        ["--command"].as_slice(),
    ] {
        let output = harness::cli()
            .env("PLOYZ_ENROLL_TOKEN", TOKEN)
            .args(["--json", "server", "add"])
            .args(extra)
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{extra:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("PLOYZ_ENROLL_TOKEN"), "{extra:?}: {stdout}");
        assert!(!stdout.contains(TOKEN), "{extra:?}: {stdout}");
    }
}

#[tokio::test]
async fn a_token_of_another_kind_is_refused_before_any_request() {
    const FLEET: &str = "pflt_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const ORGANIZATION: &str = "ployz_synthetic-organization-token";
    let directory = tempfile::tempdir().unwrap();
    let fleet_file = directory.path().join("token");
    std::fs::write(&fleet_file, format!("{FLEET}\n")).unwrap();
    let fleet_file = fleet_file.to_str().unwrap();
    for (env, token, file, expected) in [
        (
            Some(FLEET),
            FLEET,
            None,
            ["PLOYZ_ENROLL_TOKEN", "no longer takes"],
        ),
        (
            Some(ORGANIZATION),
            ORGANIZATION,
            None,
            ["PLOYZ_ENROLL_TOKEN", "PLOYZ_TOKEN"],
        ),
        (
            None,
            FLEET,
            Some(fleet_file),
            ["--token-file", "no longer takes"],
        ),
    ] {
        let cloud = EnrollListen::script([]).await;
        let mut command = harness::cli();
        command.env_remove("PLOYZ_ENROLL_TOKEN");
        if let Some(env) = env {
            command.env("PLOYZ_ENROLL_TOKEN", env);
        }
        command.args([
            "--json",
            "server",
            "add",
            "ssh://root@127.0.0.1:1",
            "--no-install",
            "--cloud-url",
            &cloud.url,
            "--storage",
            "none",
        ]);
        if let Some(file) = file {
            command.args(["--token-file", file]);
        }

        let output = command.output().await.unwrap();

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(2), "{expected:?}: {stdout}");
        for name in expected {
            assert!(stdout.contains(name), "{expected:?}: {stdout}");
        }
        assert!(!stdout.contains(token), "{expected:?}: {stdout}");
        assert_eq!(cloud.paths(), Vec::<String>::new(), "{expected:?}");
    }
}

#[tokio::test]
async fn context_config_standalone_refills_the_selected_empty_context_signed_out() {
    for current in ["other", "verify"] {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.yaml");
        ployz::context::Config::new(
            &path,
            Some(current.into()),
            ["verify", "other"]
                .into_iter()
                .map(|name| {
                    (
                        name.into(),
                        ployz::context::Context {
                            connections: vec![],
                        },
                    )
                })
                .collect(),
        )
        .save()
        .unwrap();
        let daemon = JoinDaemon::new(registration());
        let address = serve_machine(daemon).await;
        let output = harness::cli()
            .args([
                "server",
                "add",
                "--standalone",
                &format!("tcp://{address}"),
                "--cluster-name",
                "acme",
                "--name",
                "verify-server",
                "--no-install",
                "--storage",
                "none",
                "--accepts-ingress=false",
                "--yes",
                "--json",
            ])
            .args(if current == "other" {
                &["--context", "verify"][..]
            } else {
                &[]
            })
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .env("PLOYZ_CONFIG", &path)
            .env_remove("PLOYZ_TOKEN")
            .env_remove("PLOYZ_ENROLL_TOKEN")
            .env_remove("PLOYZ_CONTEXT")
            .env_remove("PLOYZ_CONNECT")
            .output()
            .await
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            result.pointer("/cluster/name"),
            Some(&serde_json::json!("acme"))
        );
        let config = ployz::context::Config::load(&path).unwrap();
        assert_eq!(config.current_context(), Some("verify"));
        let selected = config.contexts.get("verify").unwrap();
        assert_eq!(selected.connections.len(), 1);
        assert!(config.contexts.get("other").unwrap().connections.is_empty());
        assert_eq!(
            selected.connections.first().unwrap().to_string(),
            format!("tcp://{address}")
        );
        assert_eq!(config.contexts.len(), 2);
    }
}
