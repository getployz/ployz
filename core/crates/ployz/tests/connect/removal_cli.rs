use super::*;

/// The last Server is forgotten with its Cluster: nothing is sent to it, and the output says
/// nothing about it after. A failed context cleanup comes after the removal, which already
/// went through.
#[tokio::test]
async fn removing_the_last_server_sends_it_nothing_and_says_nothing_about_it() {
    for invalid_config in [false, true] {
        let service = at_one();
        let resets = service.reset_machines.clone();
        let removals = service.removed_machines.clone();
        let erased = service.removed_volumes.clone();
        let (address, server) = serve_discovery(service).await;
        let config = std::env::temp_dir().join(format!(
            "ployz-removal-invalid-{}.yaml",
            MachineId::random()
        ));
        if invalid_config {
            std::fs::write(&config, "contexts: [invalid]").unwrap();
        }
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
            .arg("--why=test")
            .args([
                "--connect",
                &format!("tcp://{address}"),
                "--ployz-config",
                config.to_str().unwrap(),
                "server",
                "rm",
                "one",
                "--yes",
            ])
            .output()
            .await
            .unwrap();
        if invalid_config {
            std::fs::remove_file(config).unwrap();
        }
        assert_eq!(output.status.success(), !invalid_config, "{output:?}");
        assert!(resets.lock().unwrap().is_empty());
        assert!(removals.lock().unwrap().is_empty());
        assert!(erased.lock().unwrap().is_empty());
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stdout.contains("Removed Server one."), "{stdout}");
        assert!(
            stdout.contains("Volume data was only on one; the Cluster no longer has it."),
            "{stdout}"
        );
        assert!(!stdout.contains("ployz-uninstall"), "{stdout}");
        if invalid_config {
            assert!(
                stderr.contains("error: Server removed; local context cleanup failed."),
                "{stderr}"
            );
        }
        assert!(!stderr.contains("No changes made"), "{stderr}");
        server.abort();
    }
}

/// Removing a Server takes it out of the Cluster: another Server forgets it, which deletes
/// its row and refuses its key, and nothing is sent to the Server itself. It asks only for
/// the Volumes no other Server holds.
#[tokio::test]
async fn removing_a_server_forgets_it_through_another_and_never_resets_it() {
    let mut service = at_one();
    service.machines.push(machine('c', "two"));
    service.storage_capacity = Some(empty_storage());
    let resets = service.reset_machines.clone();
    let removals = service.removed_machines.clone();
    let output = remove_server(&service, Dial::Local, "two", &[], &["--yes"]).await;
    assert!(output.status.success(), "{output:?}");
    assert!(resets.lock().unwrap().is_empty());
    assert_eq!(*removals.lock().unwrap(), [machine_id('c')]);
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result.pointer("/data_loss/0/id/name"), Some(&json!("data")));
    assert_eq!(result.get("still_running"), Some(&json!(false)), "{result}");
}

/// A Server holding no Volume only it has asks only for its name.
#[tokio::test]
async fn removing_a_server_without_a_sole_copy_needs_only_its_name() {
    let mut service = at_one();
    service.machines.push(machine('c', "two"));
    service.storage_capacity = Some(empty_storage());
    service
        .listed_volumes
        .lock()
        .unwrap()
        .insert(machine_id('c'), vec![]);
    let removals = service.removed_machines.clone();
    let output = remove_server(&service, Dial::Local, "two", &[], &["--yes"]).await;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(*removals.lock().unwrap(), [machine_id('c')]);
    assert!(service.reset_machines.lock().unwrap().is_empty());
}

#[tokio::test]
async fn server_removal_without_a_yes_names_what_goes_and_the_retry() {
    let service = at_one();
    let resets = service.reset_machines.clone();
    let removals = service.removed_machines.clone();
    let (address, server) = serve_discovery(service).await;
    let connect = format!("tcp://{address}");
    let run = |extra: &'static [&'static str]| {
        let connect = connect.clone();
        async move {
            tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
                .arg("--why=test")
                .args(["--json", "--connect", &connect, "server", "rm", "one"])
                .args(extra)
                .output()
                .await
                .unwrap()
        }
    };

    let output = run(&[]).await;
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let at = |pointer: &str| error.pointer(pointer).unwrap().clone();
    assert_eq!(at("/error/code"), "confirmation_required", "{error}");
    assert_eq!(at("/error/details/asked"), "Remove Server one?", "{error}");
    let does = at("/error/details/does").to_string();
    assert!(does.contains("data"), "{error}");
    let next = at("/error/details/retry");
    let next = next.as_str().unwrap();
    assert!(next.starts_with("ployz --connect "), "{next}");
    assert!(next.ends_with(" server rm one --yes"), "{next}");

    assert!(resets.lock().unwrap().is_empty());
    assert!(removals.lock().unwrap().is_empty());
    server.abort();
}

/// A Cluster whose entry is its Server `one`, as a CLI reaches a Server it names.
fn at_one() -> DiscoveryService {
    DiscoveryService::new(ContractDescription {
        machine_id: machine_id('a'),
        ..test_description()
    })
}

// Catches a removal reporting success on the last Server while Cloud still manages it.
#[tokio::test]
async fn the_last_server_cloud_manages_is_refused_before_any_confirmation() {
    let service = at_one();
    *service.management_clients.lock().unwrap() =
        vec![ployz_core::ManagementClientLabel::parse("cloud").unwrap()];
    let output = remove_server(&service, Dial::Connect, "one", &[], &[]).await;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        error.pointer("/error/code"),
        Some(&json!("unsupported")),
        "{error}"
    );
    assert!(service.reset_machines.lock().unwrap().is_empty());
}

#[derive(Clone, Copy)]
enum Dial {
    Connect,
    Context,
    /// A context reaching the entry on its local socket, as on that Server.
    Local,
}

async fn remove_server(
    service: &DiscoveryService,
    dial: Dial,
    server: &str,
    env: &[(&str, &str)],
    extra: &[&str],
) -> std::process::Output {
    leave_server("rm", service, dial, server, env, extra).await
}

async fn leave_server(
    verb: &str,
    service: &DiscoveryService,
    dial: Dial,
    server: &str,
    env: &[(&str, &str)],
    extra: &[&str],
) -> std::process::Output {
    let fleet = serve_fleet(service.clone()).await;
    let config = std::env::temp_dir().join(format!("ployz-last-{}.yaml", MachineId::random()));
    let (connect, context) = match dial {
        Dial::Connect => (
            vec!["--connect".to_owned(), format!("tcp://{}", fleet.entry)],
            vec![],
        ),
        Dial::Context => {
            fleet.write_config(&config);
            (vec![], vec!["--context".to_owned(), "lab".to_owned()])
        }
        Dial::Local => {
            fleet.write_local_config(&config);
            (vec![], vec!["--context".to_owned(), "lab".to_owned()])
        }
    };
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
        .arg("--why=test")
        .env_remove("PLOYZ_KEY")
        .env("PLOYZ_CLOUD_URL", "http://127.0.0.1:9")
        .envs(env.iter().copied())
        .args(&connect)
        .args([
            "--ployz-config",
            config.to_str().unwrap(),
            "--json",
            "server",
            verb,
            server,
        ])
        .args(&context)
        .args(extra)
        .output()
        .await
        .unwrap();
    let _ = std::fs::remove_file(&config);
    output
}

/// Each removal or forget sent to Cloud: its request line, its body, and whether it
/// carried the `x-ployz-approval` digest Cloud asked a person's yes to.
type Asked = std::sync::Arc<std::sync::Mutex<Vec<(String, serde_json::Value, bool)>>>;
type Reads = std::sync::Arc<tokio::sync::Notify>;

/// The digest the fake Cloud asks a person's yes to.
const DIGEST: &str = "d1";

fn fake_cloud(settled: &'static str) -> (String, Asked, Reads) {
    fake_cloud_settling("200 OK", settled)
}

/// [`fake_cloud`] whose removal reads answer `status`, as Cloud refuses a removal that ended without succeeding.
/// A removal or forget without [`DIGEST`] is asked about first, as Cloud asks a full login.
fn fake_cloud_settling(status: &'static str, settled: &'static str) -> (String, Asked, Reads) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let cloud = format!("http://{}", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(
        String,
        serde_json::Value,
        bool,
    )>::new()));
    let seen = asked.clone();
    let reads = Reads::default();
    let read = reads.clone();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Read, Write};
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let (mut length, mut approved) = (0, false);
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                let header = header.to_ascii_lowercase();
                if let Some(value) = header.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                approved |= header.trim() == format!("x-ployz-approval: {DIGEST}");
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let starts = line.starts_with("DELETE /api/cli/servers/")
                || (line.starts_with("POST /api/cli/servers/") && line.contains("/forget "));
            let (status, reply) = if starts {
                let body = serde_json::from_slice(&body).unwrap();
                seen.lock()
                    .unwrap()
                    .push((line.trim().to_owned(), body, approved));
                match approved {
                    true => ("200 OK", r#"{"id":"r1"}"#),
                    false => (
                        "403 Forbidden",
                        r#"{"error":{"code":"approval_required","message":"Removing Server one needs your yes. Nothing ran.","details":{"who":"you","approval":"d1","asked":"removing Server one","effects":[{"kind":"removes_server","name":"one","node":"n","path":"p"}]}}}"#,
                    ),
                }
            } else if line.starts_with("GET /api/cli/server-removals/r1 ") {
                read.notify_one();
                (status, settled)
            } else {
                ("404 Not Found", r#"{"code":"NOT_FOUND"}"#)
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });

    (cloud, asked, reads)
}

#[tokio::test]
async fn a_context_removes_a_server_cloud_does_not_manage_without_cloud() {
    let (cloud, removals, _) = fake_cloud(r#"{"state":"succeeded","release":{"kind":"released"}}"#);
    let service = at_one();
    let output = remove_server(
        &service,
        Dial::Context,
        "one",
        &[
            (
                "PLOYZ_KEY",
                "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e",
            ),
            ("PLOYZ_CLOUD_URL", &cloud),
        ],
        &["--yes"],
    )
    .await;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(service.reset_machines.lock().unwrap().is_empty());
    assert!(
        removals.lock().unwrap().is_empty(),
        "{:?}",
        removals.lock().unwrap()
    );
}

#[tokio::test]
async fn the_entry_server_is_removed_through_another_server() {
    let daemon = |id: char| {
        let mut service = DiscoveryService::new(ContractDescription {
            machine_id: machine_id(id),
            ..test_description()
        });
        service.machines = vec![machine('a', "one"), machine('b', "two")];
        service
    };
    let (entry, other) = (daemon('a'), daemon('b'));
    let (entry_address, _entry) = serve_discovery(entry.clone()).await;
    let root = std::env::temp_dir().join(format!("ployz-entry-{}", MachineId::random()));
    std::fs::create_dir_all(&root).unwrap();
    let socket = root.join("two.sock");
    let _other = tokio::spawn(
        Server::builder()
            .add_service(MachineRpcServer::new(Fake(other.clone())))
            .serve_with_incoming(UnixListenerStream::new(
                UnixListener::bind(&socket).unwrap(),
            )),
    );
    let config = root.join("config.yaml");
    std::fs::write(
        &config,
        format!(
            "contexts:\n  lab:\n    connections:\n      - tcp: {entry_address}\n        machine_id: {}\n      - unix: {}\n        machine_id: {}\n",
            machine_id('a'),
            socket.display(),
            machine_id('b'),
        ),
    )
    .unwrap();
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
        .arg("--why=test")
        .env_remove("PLOYZ_KEY")
        .env("PLOYZ_CLOUD_URL", "http://127.0.0.1:9")
        .args(["--ployz-config", config.to_str().unwrap(), "--json"])
        .args(["server", "rm", "one", "--context", "lab"])
        .args(["--yes"])
        .output()
        .await
        .unwrap();
    let context = std::fs::read_to_string(&config).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(entry.reset_machines.lock().unwrap().is_empty());
    assert!(other.reset_machines.lock().unwrap().is_empty());
    assert_eq!(*other.removed_machines.lock().unwrap(), [machine_id('a')]);
    assert!(!context.contains(&machine_id('a').to_string()), "{context}");
    assert!(context.contains(&machine_id('b').to_string()), "{context}");
}

#[tokio::test]
async fn an_entry_server_dialled_alone_names_connecting_through_another() {
    let mut service = DiscoveryService::new(ContractDescription {
        machine_id: machine_id('a'),
        ..test_description()
    });
    service.machines = vec![machine('a', "one"), machine('b', "two")];
    let output = remove_server(&service, Dial::Connect, "one", &[], &["--yes"]).await;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error.pointer("/error/code"), Some(&json!("conflict")));
    assert!(
        error
            .pointer("/error/message")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("Connect through another Server"),
        "{error}"
    );
    assert!(service.reset_machines.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_server_that_does_not_answer_is_forgotten_only_on_a_yes() {
    let mut service = at_one();
    let mut gone = machine('b', "two");
    gone.membership = MembershipObservation::Down;
    service.machines.push(gone);
    service.machines.push(machine('c', "three"));
    service.storage_capacity = Some(empty_storage());
    let resets = service.reset_machines.clone();
    let removals = service.removed_machines.clone();
    let fleet = serve_fleet(service).await;
    let local = fleet.local_args();
    let run = |server: &'static str, extra: &'static [&'static str]| {
        let local = local.clone();
        async move {
            tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
                .arg("--why=test")
                .env(TARGET_READ_TIMEOUT, "1")
                .env("CI", "1")
                .args(&local)
                .args(["--json", "server", "forget", server])
                .args(extra)
                .output()
                .await
                .unwrap()
        }
    };
    let error_of = |output: &std::process::Output| -> Value {
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
    };

    let output = run("two", &[]).await;
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let error = error_of(&output);
    assert_eq!(
        error.pointer("/error/code").unwrap(),
        "confirmation_required",
        "{error}"
    );
    assert_eq!(
        error.pointer("/error/message").unwrap(),
        DEAD_REFUSAL,
        "{error}"
    );
    let retry = error
        .pointer("/error/details/retry")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(retry.starts_with("ployz --ployz-config "), "{retry}");
    assert!(retry.ends_with(" server forget two --yes"), "{retry}");
    assert!(removals.lock().unwrap().is_empty());

    let output = run("two", &["--yes"]).await;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result.get("warnings"), None, "{result}");
    assert_eq!(*removals.lock().unwrap(), [machine_id('b')]);
    assert!(resets.lock().unwrap().is_empty());
    drop(fleet);
}

/// The entry no longer lists the Server, so an earlier forget finished.
#[tokio::test]
async fn a_server_the_entry_no_longer_lists_is_already_forgotten() {
    let mut service = at_one();
    service.machines.push(machine('b', "two"));
    service.storage_unlisted = Some(machine_id('b'));
    let removals = service.removed_machines.clone();
    let fleet = serve_fleet(service).await;
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
        .arg("--why=test")
        .args(fleet.local_args())
        .args(["--json", "server", "forget", "two", "--yes"])
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result.get("notes"),
        Some(&json!(["Server two was already forgotten. Nothing to do."])),
        "{result}"
    );
    assert_eq!(
        result.get("already_forgotten"),
        Some(&json!(true)),
        "{result}"
    );
    assert_eq!(result.pointer("/server/machine/name"), Some(&json!("two")));
    let mut fields = result
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    fields.sort();
    assert_eq!(fields, ["already_forgotten", "notes", "server"], "{result}");
    assert!(removals.lock().unwrap().is_empty());
    drop(fleet);
}

/// Each forget gives a silent Server one second, not the default ten.
const TARGET_READ_TIMEOUT: &str = "PLOYZ_TARGET_READ_TIMEOUT_SECONDS";

const DEAD_REFUSAL: &str =
    "Forget Server two needs your yes, and nothing prompts while CI is set. Nothing removed.";

#[tokio::test]
async fn a_server_listed_up_that_never_replies_is_forgotten_on_a_yes() {
    let mut service = at_one();
    service.machines.push(machine('b', "two"));
    service.storage_hangs_after = Some(0);
    let removals = service.removed_machines.clone();
    let fleet = serve_fleet(service).await;
    let local = fleet.local_args();
    let run = |extra: &'static [&'static str]| {
        let local = local.clone();
        async move {
            tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
                .arg("--why=test")
                .env(TARGET_READ_TIMEOUT, "1")
                .env("CI", "1")
                .args(&local)
                .args(["--json", "server", "forget", "two"])
                .args(extra)
                .output()
                .await
                .unwrap()
        }
    };

    let output = run(&[]).await;
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let error: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    assert_eq!(
        error.pointer("/error/code").unwrap(),
        "confirmation_required",
        "{error}"
    );
    assert_eq!(
        error.pointer("/error/message").unwrap(),
        DEAD_REFUSAL,
        "{error}"
    );
    assert!(removals.lock().unwrap().is_empty());

    let output = run(&["--yes"]).await;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(*removals.lock().unwrap(), [machine_id('b')]);
    drop(fleet);
}

#[tokio::test]
async fn a_server_that_stops_answering_after_the_yes_is_kept() {
    let mut service = at_one();
    service.machines.push(machine('c', "two"));
    service.storage_capacity = Some(empty_storage());
    service.storage_hangs_after = Some(1);
    let removals = service.removed_machines.clone();
    let fleet = serve_fleet(service).await;

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
        .arg("--why=test")
        .env(TARGET_READ_TIMEOUT, "1")
        .args(fleet.local_args())
        .arg("--json")
        .args(["server", "forget", "two", "--yes"])
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let error: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    assert_eq!(
        error.pointer("/error/code").unwrap(),
        "confirmation_required",
        "{error}"
    );
    let retry = error
        .pointer("/error/details/retry")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(retry.ends_with(" server forget two --yes"), "{retry}");
    assert!(removals.lock().unwrap().is_empty());
    drop(fleet);
}
