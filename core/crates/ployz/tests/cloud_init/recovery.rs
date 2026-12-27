//! Founding under Cloud's recovery flow: the first backup, its code, and the seed.

use super::*;
use harness::{CallbackReply, fake_wrapped};
use ployz_core::{RecoveryCode, RecoverySeed, SealingKeyBackup, SealingPublicKey};

const CODE_FIELD: &str = "Recovery code";
const ROTATE_HINT: &str = "ployz recovery rotate";

fn initialize(recovery: Option<serde_json::Value>) -> serde_json::Value {
    let mut body = json!({
        "kind": "initialize",
        "resumed": false,
        "storage": "none",
        "pairing": { "secret": PAIRING },
    });
    if let Some(recovery) = recovery {
        body.as_object_mut()
            .unwrap()
            .insert("recovery".to_owned(), recovery);
    }
    body
}

fn founder_daemon() -> JoinDaemon {
    JoinDaemon::new(Registered {
        assigned_machine: founder_machine(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    })
}

fn backup_digest() -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(fake_wrapped().backup.as_bytes()))
}

fn matching_echo() -> CallbackReply {
    CallbackReply::Body(json!({
        "machineId": founder_machine().id.as_str(),
        "recoveryBackupDigest": backup_digest(),
    }))
}

fn plain_callback() -> serde_json::Value {
    json!({ "machineId": founder_machine().id.as_str(), "pairingCredential": PAIRING })
}

fn callback_with_backup() -> serde_json::Value {
    let wrapped = fake_wrapped();
    json!({
        "machineId": founder_machine().id.as_str(),
        "pairingCredential": PAIRING,
        "recoveryBackup": {
            "publicKey": wrapped.public_key.to_string(),
            "backup": wrapped.backup,
        },
    })
}

async fn found(
    machine_addr: &std::net::SocketAddr,
    enroll_url: &str,
    json: bool,
    show_code: bool,
    extra: &[&str],
) -> std::process::Output {
    let mut cli = harness::cli();
    found_with(
        TOKEN,
        machine_addr,
        enroll_url,
        json,
        show_code,
        extra,
        &mut cli,
    )
    .await
}

async fn found_with(
    token: &str,
    machine_addr: &std::net::SocketAddr,
    enroll_url: &str,
    json: bool,
    show_code: bool,
    extra: &[&str],
    command: &mut tokio::process::Command,
) -> std::process::Output {
    command.env("PLOYZ_ENROLL_TOKEN", token);
    if json {
        command.arg("--json");
    }
    command.args([
        "--connect",
        &format!("ssh://root@{machine_addr}"),
        "server",
        "add",
        "--cloud-url",
        enroll_url,
        "--name",
        "founder",
        "--accepts-ingress=false",
        "--yes",
    ]);
    if show_code {
        command.arg("--show-recovery-code");
    }
    command.args(extra);
    command.output().await.unwrap()
}

fn code_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|line| line.contains(CODE_FIELD))
        .collect()
}

#[tokio::test]
async fn seed_enrolls_for_recovery_and_prints_no_code() {
    let expected_public_key = SealingPublicKey::from_bytes([9; 32]);
    let backup = SealingKeyBackup::from_bytes(b"seed backup".to_vec());
    for backup in [None, Some(backup)] {
        let enroll = EnrollListen::script([initialize(Some(json!({
            "kind": "seed",
            "expectedPublicKey": expected_public_key.to_string(),
            "backup": backup,
        })))])
        .await;
        let daemon = founder_daemon().with_recovery_rpcs();
        let machine_addr = serve_machine(daemon.clone()).await;

        let output = found(&machine_addr, &enroll.url, false, false, &[]).await;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert_eq!(
            daemon.recovery_seeds(),
            [RecoverySeed {
                expected_public_key,
                backup: backup.clone(),
            }]
        );
        assert_eq!(daemon.initialize_request().name.as_str(), "founder");
        assert_eq!(daemon.wrap_calls(), 0);
        assert!(code_lines(&stdout).is_empty(), "{stdout}");
        assert!(stderr.contains("ployz recover "), "{stderr}");
        assert_eq!(enroll.callbacks(), [plain_callback()]);
    }
}

fn refused_without_a_code(output: &std::process::Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stdout}\n{stderr}");
    let result: serde_json::Value =
        serde_json::from_str(stdout.lines().last().unwrap_or_default()).unwrap();
    assert_eq!(result.get("recoveryCode"), None, "{stdout}");
    let error = result
        .get("error")
        .map(ToString::to_string)
        .unwrap_or_default();
    assert!(error.contains("Recovery code not saved"), "{stdout}");
    assert!(error.contains(ROTATE_HINT), "{stdout}");
}

#[tokio::test]
async fn back_up_without_a_matching_echo_exits_without_a_code() {
    let wrong_digest = json!({
        "machineId": founder_machine().id.as_str(),
        "recoveryBackupDigest": hex::encode([0; 32]),
    });
    for reply in [CallbackReply::Echo, CallbackReply::Body(wrong_digest)] {
        let enroll = EnrollListen::script([initialize(Some(json!({ "kind": "back_up" })))]).await;
        enroll.set_callback_reply(reply);
        let daemon = founder_daemon().with_recovery_rpcs();
        let machine_addr = serve_machine(daemon.clone()).await;

        let output = found(&machine_addr, &enroll.url, true, true, &[]).await;

        refused_without_a_code(&output);
        assert_eq!(daemon.wrap_calls(), 1);
        assert_eq!(enroll.callbacks().len(), 1);
    }
}

#[tokio::test]
async fn back_up_with_a_dropped_echo_retries_then_exits_without_a_code() {
    back_up_without_an_echo(CallbackReply::Drop, 5).await;
}

#[tokio::test]
async fn back_up_with_a_hanging_echo_retries_then_exits_without_a_code() {
    // Past the client's 15s request timeout, so a second try starts.
    back_up_without_an_echo(CallbackReply::Hang, 20).await;
}

/// The CLI gives up on Cloud after `wait_secs`, not its real minute.
async fn back_up_without_an_echo(reply: CallbackReply, wait_secs: u64) {
    let enroll = EnrollListen::script([initialize(Some(json!({ "kind": "back_up" })))]).await;
    enroll.set_callback_reply(reply);
    let daemon = founder_daemon().with_recovery_rpcs();
    let machine_addr = serve_machine(daemon.clone()).await;

    let mut cli = harness::cli();
    cli.env(
        "PLOYZ_FAULT_CALLBACK_WAIT_MS",
        (wait_secs * 1000).to_string(),
    );
    let output = found_with(TOKEN, &machine_addr, &enroll.url, true, true, &[], &mut cli).await;

    refused_without_a_code(&output);
    let callbacks = enroll.callbacks();
    assert!(callbacks.len() > 1, "the callback retries: {callbacks:?}");
    assert!(
        callbacks
            .iter()
            .all(|callback| *callback == callback_with_backup())
    );
    assert_eq!(daemon.wrap_calls(), 1);
}

#[tokio::test]
async fn founding_without_a_terminal_or_the_opt_in_leaves_the_backup_for_rotate() {
    for json in [false, true] {
        let enroll = EnrollListen::script([initialize(Some(json!({ "kind": "back_up" })))]).await;
        let daemon = founder_daemon().with_recovery_rpcs();
        let machine_addr = serve_machine(daemon.clone()).await;

        let output = found(&machine_addr, &enroll.url, json, false, &[]).await;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}\n{stderr}");
        if json {
            let result: serde_json::Value =
                serde_json::from_str(stdout.lines().last().unwrap_or_default()).unwrap();
            assert_eq!(result.get("recoveryCode"), None, "{stdout}");
        } else {
            assert!(code_lines(&stdout).is_empty(), "{stdout}");
        }
        let said = if json { &stdout } else { &stderr };
        assert!(said.contains(ROTATE_HINT), "{said}");
        assert_eq!(daemon.wrap_calls(), 0);
        assert_eq!(enroll.callbacks(), [plain_callback()]);
    }
}

#[tokio::test]
async fn json_show_recovery_code_carries_the_code() {
    let enroll = EnrollListen::script([initialize(Some(json!({ "kind": "back_up" })))]).await;
    enroll.set_callback_reply(matching_echo());
    let daemon = founder_daemon().with_recovery_rpcs();
    let machine_addr = serve_machine(daemon.clone()).await;

    let output = found(&machine_addr, &enroll.url, true, true, &[]).await;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    let result: serde_json::Value =
        serde_json::from_str(stdout.lines().last().unwrap_or_default()).unwrap();
    let code = result
        .get("recoveryCode")
        .and_then(serde_json::Value::as_str)
        .expect("recoveryCode is a string");
    RecoveryCode::parse(code).expect("the JSON recovery code parses");
    assert!(!stderr.contains(code), "{stderr}");
    assert_eq!(daemon.wrap_calls(), 1);
    assert_eq!(enroll.callbacks(), [callback_with_backup()]);
}

/// The public Sealing Key a Start over line names: the one the person gave up.
fn abandoned() -> String {
    SealingPublicKey::from_bytes([5; 32]).to_string()
}

fn resumed(mut initialize: serde_json::Value) -> serde_json::Value {
    initialize
        .as_object_mut()
        .unwrap()
        .insert("resumed".to_owned(), json!(true));
    initialize
}

#[tokio::test]
async fn abandoning_a_sealing_key_names_it_to_cloud_and_a_rerun_shows_a_new_code() {
    let back_up = || initialize(Some(json!({ "kind": "back_up" })));
    let enroll = EnrollListen::script([back_up(), resumed(back_up())]).await;
    enroll.set_callback_status(500);
    let daemon = founder_daemon().with_recovery_rpcs();
    let machine_addr = serve_machine(daemon.clone()).await;
    let abandon = ["--abandon-sealing-key", &abandoned()];

    let lost = found(&machine_addr, &enroll.url, true, true, &abandon).await;

    let stdout = String::from_utf8_lossy(&lost.stdout);
    assert!(!lost.status.success(), "{stdout}");
    let result: serde_json::Value =
        serde_json::from_str(stdout.lines().last().unwrap_or_default()).unwrap();
    assert_eq!(result.get("recoveryCode"), None, "{stdout}");
    assert!(!stdout.contains(ROTATE_HINT), "{stdout}");

    enroll.set_callback_reply(matching_echo());
    let output = found(&machine_addr, &enroll.url, true, true, &abandon).await;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    let result: serde_json::Value =
        serde_json::from_str(stdout.lines().last().unwrap_or_default()).unwrap();
    let code = result
        .get("recoveryCode")
        .and_then(serde_json::Value::as_str)
        .expect("a new recovery code");
    RecoveryCode::parse(code).unwrap();
    assert!(!stderr.contains(code), "{stderr}");
    let posts = enroll.posts();
    assert_eq!(posts.len(), 2);
    for post in posts {
        assert_eq!(
            post.get("abandonsSealingKey"),
            Some(&json!(abandoned())),
            "{post}"
        );
    }
    let mut completing = callback_with_backup();
    completing
        .as_object_mut()
        .unwrap()
        .insert("abandonsSealingKey".to_owned(), json!(abandoned()));
    assert_eq!(enroll.callbacks(), [completing.clone(), completing]);
    assert!(
        enroll
            .publications()
            .iter()
            .all(|publication| publication.get("abandonsSealingKey").is_none())
    );
    assert_eq!(daemon.initialize_requests().len(), 1);
    assert_eq!(daemon.wrap_calls(), 2);
}

/// Run an abandon line that must refuse before it resets this Server or founds on it.
async fn refused_before_any_write(
    key: &str,
    extra: &[&str],
    show_code: bool,
    reply: Option<serde_json::Value>,
) {
    let answers = reply.is_some();
    let enroll = EnrollListen::script(reply).await;
    let daemon = founder_daemon().with_recovery_rpcs();
    let daemon = if extra.contains(&"--reset") {
        daemon.participating()
    } else {
        daemon
    };
    let machine_addr = serve_machine(daemon.clone()).await;
    let args = [&["--abandon-sealing-key", key][..], extra].concat();

    let output = found(&machine_addr, &enroll.url, true, show_code, &args).await;

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert_eq!(daemon.reset_count(), 0);
    assert!(daemon.initialize_requests().is_empty());
    assert!(daemon.recovery_seeds().is_empty());
    assert_eq!(daemon.join_attempts(), 0);
    assert_eq!(enroll.posts().len(), usize::from(answers));
    let callbacks = enroll.callbacks();
    assert!(
        callbacks
            .iter()
            .all(|callback| callback.get("stage") == Some(&json!("release"))),
        "{callbacks:?}"
    );
}

#[tokio::test]
async fn an_abandon_line_naming_no_key_is_refused() {
    refused_before_any_write("not a key", &["--reset"], true, None).await;
}

#[tokio::test]
async fn an_abandon_line_that_would_hide_the_new_code_is_refused() {
    refused_before_any_write(&abandoned(), &["--reset"], false, None).await;
}

#[tokio::test]
async fn an_abandon_line_cloud_answers_with_the_old_key_founds_nothing() {
    let seed = initialize(Some(json!({
        "kind": "seed",
        "expectedPublicKey": abandoned(),
    })));
    refused_before_any_write(&abandoned(), &[], true, Some(seed)).await;
}

#[tokio::test]
async fn an_abandon_line_cloud_answers_with_a_join_joins_nothing() {
    let registration = harness::registration();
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
        .args([
            "--json",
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
            "--show-recovery-code",
            "--abandon-sealing-key",
            &abandoned(),
        ])
        .output()
        .await
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(stdout.contains("joined nothing"), "{stdout}");
    assert!(stdout.contains("ployz recovery rotate"), "{stdout}");
    assert!(!stdout.to_lowercase().contains("forget"), "{stdout}");
    assert_eq!(daemon.join_attempts(), 0);
    assert_eq!(enroll.posts().len(), 1);
}

/// A founder that holds the new Sealing Key its Start over line founded with.
fn founder_holding_the_new_key() -> JoinDaemon {
    let mut assigned_machine = founder_machine();
    assigned_machine.runtime.sealing = Some(ployz_core::Sealing::Held {
        public_key: fake_wrapped().public_key,
    });
    JoinDaemon::new(Registered {
        assigned_machine,
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    })
    .with_recovery_rpcs()
}

/// A Start over line whose completion Cloud committed, but whose reply was lost to a 502 on the
/// way back. Unlike a dropped reply, the CLI doesn't retry it for a minute;
/// `back_up_with_a_dropped_echo_retries_then_exits_without_a_code` covers that.
async fn lost_after_commit(
    machine_addr: &std::net::SocketAddr,
    enroll: &EnrollListen,
) -> std::process::Output {
    enroll.set_callback_reply(CallbackReply::Status(502));
    let output = found(
        machine_addr,
        &enroll.url,
        true,
        true,
        &["--abandon-sealing-key", &abandoned()],
    )
    .await;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(!stdout.contains("recoveryCode"), "{stdout}");
    output
}

/// The rerun's committed JSON result and its follow-up error, which carries no recovery code.
fn rerun_result(output: &std::process::Output) -> (serde_json::Value, String) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stdout}\n{stderr}");
    assert!(!stdout.contains("recoveryCode"), "{stdout}");
    let result: serde_json::Value =
        serde_json::from_str(stdout.lines().last().unwrap_or_default()).unwrap();
    let error = result
        .get("follow_up_error")
        .map(ToString::to_string)
        .unwrap_or_default();
    (result, error)
}

#[tokio::test]
async fn a_start_over_rerun_after_cloud_kept_the_new_key_finishes_and_asks_for_a_rotate() {
    let new_key = fake_wrapped().public_key.to_string();
    let seed = resumed(initialize(Some(json!({
        "kind": "seed",
        "expectedPublicKey": new_key,
        "backup": SealingKeyBackup::from_bytes(b"unseen code's backup".to_vec()),
    }))));
    let enroll = EnrollListen::script([initialize(Some(json!({ "kind": "back_up" }))), seed]).await;
    let daemon = founder_holding_the_new_key();
    let machine_addr = serve_machine(daemon.clone()).await;
    lost_after_commit(&machine_addr, &enroll).await;
    let completions = enroll.callbacks().len();

    enroll.set_callback_reply(CallbackReply::Echo);
    let output = found(
        &machine_addr,
        &enroll.url,
        true,
        true,
        &["--abandon-sealing-key", &abandoned()],
    )
    .await;

    let (result, error) = rerun_result(&output);
    assert_eq!(result.get("founded"), Some(&json!(false)), "{result}");
    assert!(error.contains(ROTATE_HINT), "{error}");
    let callbacks = enroll.callbacks();
    assert_eq!(callbacks.len(), completions + 1);
    assert_eq!(
        callbacks.last(),
        Some(&json!({
            "machineId": founder_machine().id.as_str(),
            "pairingCredential": PAIRING,
            "sealing": { "kind": "held", "publicKey": new_key },
        }))
    );
    assert_eq!(daemon.initialize_requests().len(), 1);
    assert_eq!(daemon.reset_count(), 0);
    assert!(daemon.recovery_seeds().is_empty());
    assert_eq!(daemon.wrap_calls(), 1);
}

#[tokio::test]
async fn a_start_over_rerun_whose_token_cloud_spent_points_at_a_rotate() {
    let enroll = EnrollListen::script([initialize(Some(json!({ "kind": "back_up" })))]).await;
    let daemon = founder_holding_the_new_key();
    let machine_addr = serve_machine(daemon.clone()).await;
    lost_after_commit(&machine_addr, &enroll).await;
    let completions = enroll.callbacks().len();

    let output = found_with(
        "pmet_spent",
        &machine_addr,
        &enroll.url,
        true,
        true,
        &["--abandon-sealing-key", &abandoned()],
        &mut harness::cli(),
    )
    .await;

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(!stdout.contains("recoveryCode"), "{stdout}");
    assert!(stdout.contains(ROTATE_HINT), "{stdout}");
    assert_eq!(enroll.callbacks().len(), completions);
    assert_eq!(daemon.initialize_requests().len(), 1);
    assert_eq!(daemon.reset_count(), 0);
}

#[tokio::test]
async fn a_start_over_rerun_cloud_answers_with_the_abandoned_key_founds_nothing() {
    a_start_over_rerun_expecting(abandoned()).await;
}

#[tokio::test]
async fn a_start_over_rerun_cloud_answers_with_an_unknown_key_founds_nothing() {
    a_start_over_rerun_expecting(SealingPublicKey::from_bytes([6; 32]).to_string()).await;
}

/// Cloud's answer names a key this Server lacks.
async fn a_start_over_rerun_expecting(expected: String) {
    let seed = resumed(initialize(Some(json!({
        "kind": "seed",
        "expectedPublicKey": expected,
    }))));
    let enroll = EnrollListen::script([initialize(Some(json!({ "kind": "back_up" }))), seed]).await;
    let daemon = founder_holding_the_new_key();
    let machine_addr = serve_machine(daemon.clone()).await;
    lost_after_commit(&machine_addr, &enroll).await;
    let completions = enroll.callbacks().len();

    enroll.set_callback_reply(CallbackReply::Echo);
    let output = found(
        &machine_addr,
        &enroll.url,
        true,
        true,
        &["--abandon-sealing-key", &abandoned()],
    )
    .await;

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(stdout.contains("didn't agree"), "{stdout}");
    assert_eq!(enroll.callbacks().len(), completions);
    assert_eq!(enroll.publications().len(), 1);
    assert!(daemon.recovery_seeds().is_empty());
    assert_eq!(daemon.initialize_requests().len(), 1);
}
