//! `org rm`, `server forget` of every Server and `cluster name` against a fake Cloud that
//! asks the person first, as Cloud asks a full login: the CLI asks in the terminal, or
//! takes `--yes`, and sends the call again with the digest Cloud named. An `org rm` a
//! Server leaves partial names the command that finishes it.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::{Command, Output},
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};

/// Each destructive request's route, with the digest it carried.
type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// The digest the fake Cloud asks a person's yes to.
const DIGEST: &str = "d1";

/// Cloud that removes Organization acme, forgets its Servers or renames its Cluster once
/// the request carries [`DIGEST`], asking the person first otherwise, and records each
/// such request in `seen`. Unless `confirms`, a Server
/// never confirms unpairing, so the removal stays partial.
fn fake_cloud(seen: Seen, confirms: bool) -> String {
    fake_cloud_planning(seen, confirms, false)
}

/// [`fake_cloud`]. With `refuses_logout`, it answers a bare `403` to a sign-out, as Cloud does to a sign-in that
/// left its Organization.
fn fake_cloud_planning(seen: Seen, confirms: bool, refuses_logout: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let (mut length, mut approval) = (0, None);
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                let lower = header.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if let Some(value) = lower.strip_prefix("x-ployz-approval:") {
                    approval = Some(value.trim().to_owned());
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let route = line.rsplit_once(' ').unwrap().0.to_owned();
            let destroys = route.starts_with("DELETE /api/cli/organizations/")
                || route == "POST /api/cli/forget-servers"
                || route == "POST /api/cli/run/cluster_rename";
            let (status, reply) = match route.as_str() {
                _ if destroys && approval.as_deref() != Some(DIGEST) => (
                    "403 Forbidden",
                    json!({ "error": {
                        "code": "approval_required",
                        "message": "This needs your yes. Nothing ran.",
                        "details": { "who": "you", "approval": DIGEST, "asked": "this change", "effects": [] },
                    } })
                    .to_string(),
                ),
                "DELETE /api/cli/organizations/o1" => (
                    "200 OK",
                    json!({
                        "organization": "acme",
                        "removed": confirms,
                        "servers": {
                            "confirmed": [],
                            "unconfirmed": if confirms { vec![] } else { vec!["0123456789abcdef0123456789abcdef"] },
                        },
                    })
                    .to_string(),
                ),
                "POST /api/cli/logout" if refuses_logout => ("403 Forbidden", "{}".to_owned()),
                "POST /api/cli/forget-servers" => (
                    "200 OK",
                    json!({ "organization": "acme", "servers": [], "volumes": [], "cancelled": [] }).to_string(),
                ),
                "POST /api/cli/run/cluster_rename" => (
                    "200 OK",
                    json!({ "output": { "name": "beta" }, "message": "Saved beta as the Cluster's name. It applies when a Server is online." })
                        .to_string(),
                ),
                "POST /api/cli/server-access" => (
                    "200 OK",
                    json!({ "connections": [], "unreachable": ["a".repeat(32)] }).to_string(),
                ),
                "GET /api/cli/forget-servers" => (
                    "200 OK",
                    json!({
                        "organization": "acme",
                        "servers": [{ "id": "a".repeat(32), "name": "web-1", "reach": "didnt_answer" }],
                        "volumes": [],
                    })
                    .to_string(),
                ),
                "POST /api/auth/device/code" => (
                    "200 OK",
                    json!({
                        "device_code": "device-secret",
                        "user_code": "ABCD2345",
                        "verification_uri": "http://cloud/device",
                        "verification_uri_complete": "http://cloud/device?user_code=ABCD2345",
                        "expires_in": 1800,
                        "interval": 1,
                    })
                    .to_string(),
                ),
                "POST /api/auth/device/token" => (
                    "200 OK",
                    json!({ "access_token": "session-token" }).to_string(),
                ),
                "GET /api/auth/get-session" => (
                    "200 OK",
                    json!({
                        "user": { "id": "u1", "email": "dev@example.test", "name": "Dev" },
                        "session": { "activeOrganizationId": "o1", "activeOrganizationSlug": "acme" },
                    })
                    .to_string(),
                ),
                "GET /api/cli/organizations" => (
                    "200 OK",
                    json!({ "organizations": [{ "id": "o1", "slug": "acme", "name": "Acme", "current": true }] })
                        .to_string(),
                ),
                _ => ("404 Not Found", "{}".to_owned()),
            };
            if destroys {
                seen.lock().unwrap().push((route, approval));
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    url
}

fn ployz(cloud: &str, args: &[&str]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let mut command = run(&dir.path().join("config.yaml"), args);
    command
        .env(
            "PLOYZ_KEY",
            "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e",
        )
        .env("PLOYZ_CLOUD_URL", cloud)
        .output()
        .unwrap()
}

/// `ployz` signed in to `cloud` as device `d1` of acme, its config under `dir`.
fn signed_in(cloud: &str, dir: &std::path::Path, args: &[&str]) -> Output {
    let config = dir.join("config.yaml");
    for login in [
        &["login", "--json", "--cloud-url", cloud][..],
        &["login", "--json"],
    ] {
        let output = run(&config, login).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    run(&config, args).output().unwrap()
}

fn run(config: &std::path::Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ployz"));
    command.arg("--why=test");
    command
        .args(["--ployz-config", config.to_str().unwrap()])
        .args(args)
        .env_remove("PLOYZ_KEY")
        .env_remove("PLOYZ_CLOUD_URL")
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy");
    command
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

/// Catches a yes that Cloud never sees: with `--yes`, each command is sent again carrying
/// the digest Cloud asked about.
#[test]
fn org_rm_forgetting_every_server_and_a_cluster_rename_resend_the_digest_cloud_asked() {
    let seen = Arc::default();
    let cloud = fake_cloud(Arc::clone(&seen), true);
    let cases: [(&[&str], &str); 3] = [
        (
            &["org", "rm", "acme", "--yes"],
            "DELETE /api/cli/organizations/o1",
        ),
        (
            &["server", "forget", "--yes"],
            "POST /api/cli/forget-servers",
        ),
        (
            &["cluster", "name", "beta", "--yes"],
            "POST /api/cli/run/cluster_rename",
        ),
    ];
    for (args, route) in cases {
        let ran = ployz(&cloud, &[&["--json"], args].concat());
        assert!(ran.status.success(), "{}", json_of(&ran));
        assert_eq!(
            seen.lock().unwrap().drain(..).collect::<Vec<_>>(),
            [
                (route.to_owned(), None),
                (route.to_owned(), Some(DIGEST.to_owned()))
            ],
        );
    }
}

/// Catches a rename running on no one's yes: without a terminal and without `--yes`, it
/// never sends Cloud's digest and names the command with `--yes`.
#[test]
fn a_cluster_rename_without_a_terminal_names_the_retry_with_yes() {
    let seen: Seen = Arc::default();
    let cloud = fake_cloud(Arc::clone(&seen), true);

    let json = json_of(&ployz(&cloud, &["--json", "cluster", "name", "beta"]));
    assert_eq!(
        json.pointer("/error/code"),
        Some(&json!("confirmation_required")),
        "{json}"
    );
    let retry = json
        .pointer("/error/details/retry")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(retry.ends_with("cluster name beta --yes"), "{retry}");
    assert_eq!(
        seen.lock().unwrap().drain(..).collect::<Vec<_>>(),
        [("POST /api/cli/run/cluster_rename".to_owned(), None)],
        "nothing renamed"
    );
}

#[test]
fn forgetting_every_server_says_it_is_asking_cloud_except_under_json() {
    let cloud = fake_cloud(Arc::default(), true);

    let asked = ployz(&cloud, &["server", "forget"]);
    assert_eq!(asked.status.code(), Some(4), "{asked:?}");
    let stderr = String::from_utf8_lossy(&asked.stderr);
    assert!(
        stderr.starts_with("Asking Cloud which Servers to forget…\n"),
        "{stderr}"
    );
    assert!(stderr.contains("needs your yes"), "{stderr}");

    let json = ployz(&cloud, &["--json", "server", "forget"]);
    assert_eq!(
        json_of(&json).pointer("/error/code"),
        Some(&json!("confirmation_required"))
    );
    let stderr = String::from_utf8_lossy(&json.stderr);
    assert!(!stderr.contains("Asking Cloud"), "{stderr}");
}

#[test]
fn forgetting_a_lone_server_that_does_not_answer_says_it_is_asking_cloud() {
    let cloud = fake_cloud(Arc::default(), true);

    let asked = ployz(&cloud, &["server", "forget", "web-1"]);
    assert_eq!(asked.status.code(), Some(4), "{asked:?}");
    let stderr = String::from_utf8_lossy(&asked.stderr);
    assert_eq!(
        stderr
            .matches("Asking Cloud which Servers to forget…")
            .count(),
        1,
        "{stderr}"
    );
    assert!(stderr.contains("needs your yes"), "{stderr}");

    let forgot = ployz(&cloud, &["server", "forget", "web-1", "--yes"]);
    assert!(forgot.status.success(), "{forgot:?}");
    let stderr = String::from_utf8_lossy(&forgot.stderr);
    assert_eq!(
        stderr
            .matches("Asking Cloud which Servers to forget…")
            .count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        stderr
            .matches("Asking Cloud to forget the Servers…")
            .count(),
        1,
        "{stderr}"
    );
    // Ployz no longer warns about what a forgotten Server keeps on its disk.
    assert!(!stderr.contains("! "), "{stderr}");
}

/// `--yes` is the yes: without a terminal the forget runs at once, on the digest Cloud
/// asked about.
#[test]
fn forgetting_every_server_with_yes_runs_without_a_terminal() {
    let seen = Arc::default();
    let cloud = fake_cloud(Arc::clone(&seen), true);

    let forgot = ployz(&cloud, &["server", "forget", "--yes"]);
    assert!(forgot.status.success(), "{forgot:?}");
    let stderr = String::from_utf8_lossy(&forgot.stderr);
    assert_eq!(
        stderr
            .matches("Asking Cloud to forget the Servers…")
            .count(),
        1,
        "{stderr}"
    );
    assert_eq!(seen.lock().unwrap().drain(..).count(), 2);
}

/// The next Server recovers the Cluster's key, so the pin that checks it stays.
#[test]
fn forgetting_every_server_keeps_this_computers_pin() {
    let cloud = fake_cloud(Arc::default(), true);
    let dir = tempfile::tempdir().unwrap();
    let pins = dir.path().join("sealing-keys.json");
    let key = ployz_core::SealingPublicKey::from_bytes([7; 32]).to_string();
    let pinned = json!({ "organizations": { "o1": { "public_key": key, "server": "web-1" } } });
    std::fs::write(&pins, pinned.to_string()).unwrap();

    let forgot = run(
        &dir.path().join("config.yaml"),
        &["server", "forget", "--yes"],
    )
    .env(
        "PLOYZ_KEY",
        "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e",
    )
    .env("PLOYZ_CLOUD_URL", &cloud)
    .output()
    .unwrap();

    assert!(forgot.status.success(), "{forgot:?}");
    let kept: Value = serde_json::from_slice(&std::fs::read(&pins).unwrap()).unwrap();
    assert_eq!(kept, pinned);
}

#[test]
fn a_partial_org_rm_names_the_command_that_finishes_it() {
    let seen = Arc::default();
    let cloud = fake_cloud(Arc::clone(&seen), false);
    let args = ["org", "rm", "acme", "--yes"];

    let passed = ployz(&cloud, &[&["--json"], &args[..]].concat());
    assert_eq!(passed.status.code(), Some(3), "{}", json_of(&passed));
    let next = json_of(&passed);
    let next = next
        .pointer("/next")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(next.ends_with("org rm acme --yes"), "{next}");
    assert_eq!(
        seen.lock().unwrap().drain(..).collect::<Vec<_>>(),
        [
            ("DELETE /api/cli/organizations/o1".to_owned(), None),
            (
                "DELETE /api/cli/organizations/o1".to_owned(),
                Some(DIGEST.to_owned())
            )
        ],
    );
}

#[test]
fn logging_out_works_though_cloud_refuses_a_sign_in_that_left_its_organization() {
    let cloud = fake_cloud_planning(Arc::default(), true, true);
    let dir = tempfile::tempdir().unwrap();
    let logout = signed_in(&cloud, dir.path(), &["logout"]);
    assert!(logout.status.success(), "{logout:?}");
    let stderr = String::from_utf8_lossy(&logout.stderr);
    assert!(
        stderr.contains("Cloud refused to sign this device out: this sign-in's Organization acme is no longer one of yours. Signed out here only:"),
        "{stderr}"
    );
    assert!(!stderr.contains("Could not reach"), "{stderr}");
    assert!(!dir.path().join("cloud.json").exists());

    let config = dir.path().join("config.yaml");
    let again = run(&config, &["org", "rm", "acme", "--yes"])
        .output()
        .unwrap();
    assert_eq!(again.status.code(), Some(1), "{again:?}");
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(!stderr.contains("no longer one of yours"), "{stderr}");
    assert!(
        stderr.lines().any(|line| line == "next: ployz login"),
        "{stderr}"
    );
}

#[test]
fn context_config_org_removal_hint_ignores_the_context_environment() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yaml");
    let cloud = fake_cloud(Arc::default(), true);
    let execute = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ployz"))
            .args(args)
            .env_clear()
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path())
            .env("PLOYZ_CONFIG", &path)
            .env("PLOYZ_CONTEXT", "b")
            .env(
                "PLOYZ_KEY",
                "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e",
            )
            .env("PLOYZ_CLOUD_URL", &cloud)
            .output()
            .unwrap()
    };
    let asked = json_of(&execute(&["--why=test", "org", "rm", "acme", "--json"]));
    let retry = asked
        .pointer("/error/details/retry")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(!retry.contains("--context"), "{retry}");
    let words = shell_words::split(retry).unwrap();
    // A retry withholds the typed reason, which the person types again.
    let args = words
        .get(1..)
        .unwrap()
        .iter()
        .map(|word| match word.as_str() {
            "<REASON>" => "test",
            word => word,
        })
        .collect::<Vec<_>>();
    let approved = execute(&args);
    assert!(approved.status.success(), "{}", json_of(&approved));
}
