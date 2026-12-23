//! `ployz server add` and `ployz cloud reset` as a signed-in device.

use std::path::Path;

use ployz_core::Registered;
use serde_json::{Value, json};

use super::harness::{
    self, EnrollListen, JoinDaemon, PAIRING, TOKEN, founder_machine, serve_access, serve_machine,
};

const ENROLLMENT: &str = "0b7c1a52-2d3e-4a4f-9d6b-3f1a2b3c4d5e";

/// A signed-in device: `cloud.json` beside the config names `cloud` and Organization `acme`.
fn sign_in(directory: &Path, cloud: &str) -> String {
    std::fs::write(
        directory.join("cloud.json"),
        json!({
            "state": "signed_in",
            "cloud": cloud,
            "token": "session-token",
            "account": { "id": "u1", "email": "nick@example.com", "name": "Nick" },
            "organization": { "id": "o1", "slug": "acme" },
        })
        .to_string(),
    )
    .unwrap();
    directory.join("config.yaml").to_str().unwrap().to_owned()
}

fn minted() -> Value {
    json!({ "id": ENROLLMENT, "token": TOKEN, "expiresAt": "2026-09-30T00:00:00.000Z" })
}

fn stdout_json(output: &std::process::Output) -> Value {
    // `server add` streams events first; its result is the last line.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let result = serde_json::from_str(&stdout)
        .or_else(|_| serde_json::from_str(stdout.lines().last().unwrap_or_default()));
    result.unwrap_or_else(|error| {
        panic!(
            "{error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[tokio::test]
async fn signed_in_server_add_founds_the_cluster_over_ssh_with_a_minted_token() {
    let enroll = EnrollListen::start(json!({
        "kind": "initialize",
        "resumed": false,
        "storage": "none",
        "pairing": { "secret": PAIRING },
    }))
    .await;
    enroll.reply_cli("/api/cli/servers/enroll", [minted()]);
    let founder = founder_machine();
    let daemon = JoinDaemon::new(Registered {
        assigned_machine: founder.clone(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    });
    let address = serve_machine(daemon.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let config = sign_in(directory.path(), &enroll.url);

    let output = harness::cli()
        .args([
            "--ployz-config",
            &config,
            "--json",
            "server",
            "add",
            &format!("ssh://root@{address}"),
            "--no-install",
            "--name",
            "founder",
            "--public-ip",
            "10.0.0.5",
            "--accepts-ingress=false",
            "--yes",
        ])
        .output()
        .await
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result = stdout_json(&output);
    assert_eq!(result.pointer("/founded"), Some(&json!(true)));
    // Checked before Cloud mints a token and read again to enroll, but warned about once.
    assert_eq!(
        daemon.initialize_request().public_ip,
        Some("10.0.0.5".parse().unwrap())
    );
    let warned = |stream: &[u8]| {
        String::from_utf8_lossy(stream)
            .matches("10.0.0.5 is a private address")
            .count()
    };
    assert_eq!(
        (warned(&output.stdout), warned(&output.stderr)),
        (1, 0),
        "one warning, in the JSON result"
    );
    assert_eq!(
        result.pointer("/server/machine/id"),
        Some(&json!(founder.id))
    );
    assert_eq!(
        result.pointer("/server/machine/public_key"),
        Some(&json!(founder.public_key.to_string()))
    );
    assert_eq!(result.pointer("/deploys_saved_environments"), None);
    assert_eq!(result.pointer("/next"), Some(&json!("ployz deploy")));
    assert_eq!(daemon.initialize_request().name.as_str(), "founder");
    // Which releases the Servers run comes first, so a CLI older than the Cluster mints nothing.
    assert_eq!(
        enroll.cli_calls(),
        [
            (
                "/api/cli/agent/ask".to_owned(),
                "session-token".to_owned(),
                json!({ "ask": { "only": null, "query": "servers" } })
            ),
            (
                "/api/cli/servers/enroll".to_owned(),
                "session-token".to_owned(),
                json!({ "organizationId": "o1" })
            )
        ]
    );
    assert_eq!(
        enroll.paths().get(2).map(String::as_str),
        Some("/api/enroll")
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Asking Cloud"), "{stderr}");
}

#[tokio::test]
async fn server_add_without_a_sign_in_or_a_terminal_names_every_token_source() {
    let directory = tempfile::tempdir().unwrap();
    let output = harness::cli()
        .args([
            "--ployz-config",
            directory.path().join("config.yaml").to_str().unwrap(),
            "--json",
            "server",
            "add",
            "root@203.0.113.1",
        ])
        .output()
        .await
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let error = stdout_json(&output);
    assert_eq!(
        error.pointer("/error/code"),
        Some(&json!("unauthenticated"))
    );
    let message = error
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap();
    for source in ["--token-stdin", "--token-file", "PLOYZ_ENROLL_TOKEN"] {
        assert!(message.contains(source), "{message}");
    }
    assert_eq!(
        error.pointer("/error/details/next"),
        Some(&json!("ployz login"))
    );
}

#[tokio::test]
async fn pasted_command_returns_at_once_under_json_and_wait_reports_the_joined_server() {
    let cloud = EnrollListen::script([]).await;
    cloud.reply_cli("/api/cli/servers/enroll", [minted()]);
    cloud.reply_cli(
        "/api/cli/servers/enrollment",
        [
            json!({ "status": "pending" }),
            json!({ "status": "joined", "machineId": "a".repeat(32) }),
        ],
    );
    let directory = tempfile::tempdir().unwrap();
    let config = sign_in(directory.path(), &cloud.url);

    let pending = harness::cli()
        .args([
            "--ployz-config",
            &config,
            "--json",
            "server",
            "add",
            "--command",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        pending.status.success(),
        "{}",
        String::from_utf8_lossy(&pending.stderr)
    );
    let pending = stdout_json(&pending);
    assert_eq!(pending.pointer("/status"), Some(&json!("pending")));
    assert_eq!(pending.pointer("/enrollment"), Some(&json!(ENROLLMENT)));
    assert_eq!(
        pending.pointer("/next"),
        Some(&json!(format!("ployz server add --wait {ENROLLMENT}")))
    );
    // The line carries this computer's Device as the key the new Server trusts to approve its join.
    let command = pending
        .pointer("/command")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    let (line, key) = command.split_once(" --key ").unwrap();
    assert_eq!(
        line,
        format!(
            "curl -fsSL https://ployz.sh/ | sh -s -- {} && sudo --preserve-env=PLOYZ_ENROLL_TOKEN ployz server add --cloud-url '{}'",
            env!("CARGO_PKG_VERSION"),
            cloud.url
        )
    );
    assert!(matches!(
        ployz_core::first_key::LineKey::parse(key),
        Ok(ployz_core::first_key::LineKey::Device { .. })
    ));
    assert_eq!(pending.pointer("/token"), Some(&json!(TOKEN)));

    let joined = harness::cli()
        .args([
            "--ployz-config",
            &config,
            "--json",
            "server",
            "add",
            "--wait",
            ENROLLMENT,
        ])
        .output()
        .await
        .unwrap();
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    assert_eq!(
        stdout_json(&joined),
        json!({ "server": { "id": "a".repeat(32) }, "status": "joined" })
    );
    assert_eq!(
        cloud.cli_calls().last().map(|call| call.2.clone()),
        Some(json!({ "organizationId": "o1", "id": ENROLLMENT }))
    );
}

#[tokio::test]
async fn a_bad_server_flag_is_refused_before_cloud_mints_a_token() {
    for flags in [
        ["--command", "--name", "BAD NAME"].as_slice(),
        ["--command", "--label-add", "region"].as_slice(),
        ["--command", "--wg-endpoint", "not-an-address"].as_slice(),
        ["--command", "--public-ip", "not-an-address"].as_slice(),
        ["--name", "BAD NAME"].as_slice(),
    ] {
        let cloud = EnrollListen::script([]).await;
        cloud.reply_cli("/api/cli/servers/enroll", [minted()]);
        let directory = tempfile::tempdir().unwrap();
        let config = sign_in(directory.path(), &cloud.url);

        let output = harness::cli()
            .args(["--ployz-config", &config, "--json", "server", "add"])
            .args(flags)
            .output()
            .await
            .unwrap();

        assert!(!output.status.success(), "{flags:?}");
        assert_eq!(
            stdout_json(&output).pointer("/error/code"),
            Some(&json!("invalid_argument")),
            "{flags:?}"
        );
        assert!(
            cloud
                .cli_calls()
                .iter()
                .all(|(path, _, _)| path != "/api/cli/servers/enroll"),
            "{flags:?} minted a token"
        );
    }
}

/// A rerun of Start over after the new founder joined but its code went unseen: the
/// Organization has a Server, so the line is refused before a token is minted or the
/// founding reset, and the refusal points at rotate rather than at forgetting that Server.
#[tokio::test]
async fn abandoning_the_key_while_servers_remain_mints_nothing_and_points_at_rotate() {
    let cloud = EnrollListen::script([]).await;
    cloud.reply_cli("/api/cli/servers/enroll", [minted()]);
    cloud.reply_cli("/api/cli/cloud/reset", [json!({ "reset": true })]);
    cloud.reply_cli(
        "/api/cli/agent/ask",
        [json!({
            "servers": [{
                "machine": "b".repeat(32),
                "name": "founder", "state": "online", "release": null, "upgrade": null,
                "draining": false, "disk": null, "namespaces": [],
                "settings": { "accepts_builds": true, "accepts_services": true, "accepts_ingress": true, "build_concurrency": 1, "build_concurrency_automatic": true, "pool": null, "public_ip": null, "storage": null },
            }],
            "seen": { "read_at": 0, "from": "server", "unanswered": [] },
        })],
    );
    let directory = tempfile::tempdir().unwrap();
    let config = sign_in(directory.path(), &cloud.url);

    let output = harness::cli()
        .args([
            "--ployz-config",
            &config,
            "--json",
            "server",
            "add",
            "--command",
            "--abandon-sealing-key",
            "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
        ])
        .output()
        .await
        .unwrap();

    assert!(!output.status.success());
    let error = stdout_json(&output);
    assert_eq!(error.pointer("/error/code"), Some(&json!("conflict")));
    let message = error
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap();
    assert!(message.contains("ployz recovery rotate"), "{message}");
    assert!(message.contains("Start over"), "{message}");
    assert!(!message.contains("forget"), "{message}");
    let paths: Vec<String> = cloud.cli_calls().into_iter().map(|call| call.0).collect();
    assert!(
        paths.contains(&"/api/cli/agent/ask".to_owned()),
        "{paths:?}"
    );
    for path in ["/api/cli/servers/enroll", "/api/cli/cloud/reset"] {
        assert!(!paths.contains(&path.to_owned()), "{path} in {paths:?}");
    }
    for stream in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(stream);
        assert!(
            !text.contains(TOKEN) && !text.contains("session-token"),
            "{text}"
        );
    }
}

#[tokio::test]
async fn cloud_reset_gives_up_the_founding_of_the_signed_in_organization() {
    let cloud = EnrollListen::script([]).await;
    cloud.reply_cli("/api/cli/cloud/reset", [json!({ "reset": true })]);
    let directory = tempfile::tempdir().unwrap();
    let config = sign_in(directory.path(), &cloud.url);

    let output = harness::cli()
        .args([
            "--ployz-config",
            &config,
            "--json",
            "cloud",
            "reset",
            "--yes",
        ])
        .output()
        .await
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout_json(&output).pointer("/reset"), Some(&json!(true)));
    assert_eq!(
        cloud.cli_calls(),
        [(
            "/api/cli/cloud/reset".to_owned(),
            "session-token".to_owned(),
            json!({ "organizationId": "o1", "confirmedFounderStoppedOrErased": true })
        )]
    );
}

#[tokio::test]
async fn cloud_reset_with_a_ci_key_acts_in_the_keys_organization() {
    let cloud = EnrollListen::script([]).await;
    cloud.reply_cli(
        "/api/cli/organizations",
        [json!({ "organizations": [
            { "id": "o1", "slug": "acme", "name": "Acme", "current": false },
            { "id": "o2", "slug": "beta", "name": "Beta", "current": true },
        ] })],
    );
    cloud.reply_cli("/api/cli/cloud/reset", [json!({ "reset": true })]);
    let directory = tempfile::tempdir().unwrap();
    // Signed in to acme, but PLOYZ_KEY wins, as it does for every Cloud command.
    let config = sign_in(directory.path(), &cloud.url);

    let output = harness::cli()
        .env("PLOYZ_KEY", super::ci_key::key("beta"))
        .env("PLOYZ_CLOUD_URL", &cloud.url)
        .args([
            "--ployz-config",
            &config,
            "--json",
            "cloud",
            "reset",
            "--yes",
        ])
        .output()
        .await
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        cloud.cli_calls().last(),
        Some(&(
            "/api/cli/cloud/reset".to_owned(),
            super::ci_key::token_of("beta").to_ascii_lowercase(),
            json!({ "organizationId": "o2", "confirmedFounderStoppedOrErased": true })
        ))
    );
}

/// Cloud picks the routes, so it can name an endpoint of its own that no Device key dials.
#[tokio::test]
async fn a_device_signs_nothing_for_an_unproven_server_whatever_route_cloud_names() {
    use std::os::unix::fs::PermissionsExt as _;

    let made_up = serve_access(JoinDaemon::new(harness::registration()).participating()).await;
    let cloud = EnrollListen::script([]).await;
    cloud.reply_cli(
        "/api/cli/server-access",
        [json!({ "connections": [made_up], "unreachable": [] })],
    );
    let directory = tempfile::tempdir().unwrap();
    let config = sign_in(directory.path(), &cloud.url);
    let key = directory.path().join("device.key");
    std::fs::write(&key, harness::DEVICE_SEED).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();

    for asked in [
        &["device", "approve", "--join", "3dcgu-crdnx"][..],
        &["open", "grafana.example.com"],
    ] {
        let output = harness::cli()
            .args(["--ployz-config", &config, "--json"])
            .args(asked)
            .output()
            .await
            .unwrap();

        assert!(!output.status.success());
        assert_eq!(
            stdout_json(&output).pointer("/error/code"),
            Some(&json!("unauthenticated")),
            "`ployz {}` got past the made-up Server",
            asked.join(" ")
        );
    }
}

/// Cloud names whose keys these are, so the person sees each one, this computer's own marked,
/// and says yes before this computer signs. A script gets the same list and the flag to pass.
#[tokio::test]
async fn removing_the_keys_of_people_who_left_shows_them_and_signs_only_after_a_yes() {
    use ployz_core::authority::{KeyRef, Signer};
    use std::os::unix::fs::PermissionsExt as _;

    let own: ployz_core::DeviceKey = Signer::from_seed(&harness::DEVICE_SEED).public().into();
    let theirs: ployz_core::DeviceKey = Signer::from_seed(&[9; 32]).public().into();
    let cluster = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let left = json!({
        "cluster": cluster,
        "removals": [{
            "userId": "u2", "name": "Sam", "email": "sam@example.com",
            "signed": false, "needsSignature": true, "waiting": [], "refused": [],
            "keys": [KeyRef::Signing { key: own }, KeyRef::Signing { key: theirs }],
        }],
    });
    let cloud = EnrollListen::script([]).await;
    cloud.reply_cli(
        "/api/cli/key-removals",
        [
            left.clone(),
            left,
            json!({ "cluster": cluster, "removals": [] }),
        ],
    );
    let directory = tempfile::tempdir().unwrap();
    let config = sign_in(directory.path(), &cloud.url);
    let key = directory.path().join("device.key");
    std::fs::write(&key, harness::DEVICE_SEED).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let remove = async |asked: &[&str]| {
        harness::cli()
            .args(["--ployz-config", &config, "--json"])
            .args(["device", "rm"])
            .args(asked)
            .output()
            .await
            .unwrap()
    };
    let signed = || {
        (cloud.cli_calls().iter())
            .filter(|(_, _, body)| body.get("sign").is_some())
            .count()
    };

    let asked = remove(&["--left"]).await;
    assert_eq!(asked.status.code(), Some(4));
    let refused = stdout_json(&asked);
    assert_eq!(
        refused.pointer("/error/code"),
        Some(&json!("confirmation_required"))
    );
    assert_eq!(
        refused.pointer("/error/details/keys"),
        Some(&json!([
            format!(
                "sam@example.com: device {} (this computer)",
                own.check_code()
            ),
            format!("sam@example.com: device {}", theirs.code()),
        ]))
    );
    assert!(refused.to_string().contains("--yes"), "{refused}");
    assert_eq!(signed(), 0, "nothing is signed before a yes");

    let one_key = remove(&["mmg42klgyq", "--yes"]).await;
    assert_eq!(one_key.status.code(), Some(2), "--yes answers only --left");

    let removed = remove(&["--left", "--yes"]).await;
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stdout)
    );
    assert_eq!(signed(), 1);
}
