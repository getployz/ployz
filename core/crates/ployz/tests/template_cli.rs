//! CLI tests for `ployz template ls`, `show`, and `install` (catalog, `--file -`,
//! `--set` secret refusal, `--secret-file`, custom `--domain`, and zero plaintext over HTTP).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use ployz_core::{Keypair, RpcErrorCode};
use ployz_store::{
    Actor, ClusterDomain, ClusterDomainStatus, Command as StoreCommand, ConfigStore,
    DomainEvidence, Hostname, OrganizationId, Permission, Principal, Query as StoreQuery,
    SealingKey, SealingRecipient, Trusted, View,
};
use serde_json::{Value, json};

fn isolated(home: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ployz"));
    command
        .arg("--why=test")
        .env("HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env("PLOYZ_CONFIG", home.join("config.yaml"))
        .env_remove("PLOYZ_STORE")
        .env_remove("PLOYZ_KEY")
        .env("PLOYZ_CLOUD_URL", "http://127.0.0.1:9")
        .env_remove("PLOYZ_PROJECT")
        .env_remove("PLOYZ_ENV");
    command
}

#[derive(Default)]
struct RecordedWire {
    reads: Vec<String>,
    writes: Vec<String>,
    sealing_calls: usize,
}

fn start_fake_cloud(
    public_key: ployz_core::SealingPublicKey,
    recorded: Arc<Mutex<RecordedWire>>,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let store = ConfigStore::open("sqlite::memory:", SealingKey::new(&[7u8; 32]).unwrap()).unwrap();
    let who = Actor {
        organization: OrganizationId::parse("org").unwrap(),
        principal: Some(Principal::parse("alice").unwrap()),
    };
    let trusted = Trusted {
        domains: DomainEvidence {
            cluster_domain: Some(ClusterDomain {
                name: Hostname::parse("org.ployz.app").unwrap(),
                status: ClusterDomainStatus::Ready,
            }),
            ..DomainEvidence::default()
        },
        sealing: Some(SealingRecipient { public_key }),
        permissions: Some(Permission::ALL.iter().copied().collect()),
        ..Trusted::default()
    };
    store
        .write_trusted(
            &who,
            &ployz_store::CreateProject {
                id: ployz_store::ProjectId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                name: ployz_store::ProjectName::parse("shop").unwrap(),
                default_environment: ployz_store::EnvironmentId::parse(
                    "00000000-0000-4000-8000-000000000002",
                )
                .unwrap(),
                region: None,
            },
            &trusted,
        )
        .unwrap();

    let handle = std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            handle_connection(stream, &store, &who, &trusted, &public_key, &recorded);
        }
    });
    (format!("http://{addr}"), handle)
}

fn handle_connection(
    mut stream: TcpStream,
    store: &ConfigStore,
    who: &Actor,
    trusted: &Trusted,
    public_key: &ployz_core::SealingPublicKey,
    recorded: &Arc<Mutex<RecordedWire>>,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        let _ = reader.read_exact(&mut body);
    }
    let body_text = String::from_utf8_lossy(&body).into_owned();

    let (status, payload) = match path.as_str() {
        "/api/config/read" => {
            recorded.lock().unwrap().reads.push(body_text);
            let query: StoreQuery = serde_json::from_slice(&body).unwrap();
            match store.read_trusted(who, &query, trusted) {
                Ok(view) => (200, serde_json::to_value(view).unwrap()),
                Err(err) => (error_status(&err.code), json!({ "error": err })),
            }
        }
        "/api/config/write" => {
            recorded.lock().unwrap().writes.push(body_text);
            let cmd: StoreCommand = serde_json::from_slice(&body).unwrap();
            match store.write_trusted(who, &cmd, trusted) {
                Ok(written) => (200, serde_json::to_value(written).unwrap()),
                Err(err) => (error_status(&err.code), json!({ "error": err })),
            }
        }
        "/api/config/sealing" => {
            recorded.lock().unwrap().sealing_calls += 1;
            let query: ployz_store::SealingTargetsQuery = serde_json::from_slice(&body).unwrap();
            match store.read_trusted(who, &query, trusted) {
                Ok(targets) => (
                    200,
                    json!({
                        "state": "ready",
                        "publicKey": public_key,
                        "targets": View::SealingTargets(targets),
                    }),
                ),
                Err(err) => (error_status(&err.code), json!({ "error": err })),
            }
        }
        _ => (
            404,
            json!({ "error": { "code": "not_found", "message": "unknown route" } }),
        ),
    };

    let bytes = serde_json::to_vec(&payload).unwrap();
    let response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(&bytes);
}

fn error_status(code: &RpcErrorCode) -> u16 {
    if *code == RpcErrorCode::NotFound {
        404
    } else if *code == RpcErrorCode::Conflict {
        409
    } else {
        400
    }
}

fn pin_sealing_key(home: &std::path::Path, keypair: &Keypair) {
    let key = keypair.public();
    let pins = json!({
        "organizations": {
            "org": {
                "public_key": key,
                "server": "web-1",
                "recipient": key,
            }
        }
    });
    std::fs::write(home.join("sealing-keys.json"), pins.to_string()).unwrap();
}

#[test]
fn template_ls_and_show_work_offline() {
    let home = tempfile::tempdir().unwrap();
    let ls = isolated(home.path())
        .args(["template", "ls", "--json"])
        .output()
        .unwrap();
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    let ls_json: Value = serde_json::from_slice(&ls.stdout).unwrap();
    let templates = ls_json
        .get("templates")
        .and_then(Value::as_array)
        .expect("templates array");
    assert_eq!(templates.len(), 8);

    let show = isolated(home.path())
        .args(["template", "show", "n8n", "--json"])
        .output()
        .unwrap();
    assert!(
        show.status.success(),
        "{}",
        String::from_utf8_lossy(&show.stderr)
    );
    let show_json: Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(
        show_json.pointer("/template/id").and_then(Value::as_str),
        Some("n8n")
    );

    let missing = isolated(home.path())
        .args(["template", "show", "nonexistent", "--json"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
}

#[test]
fn template_install_from_stdin_refuses_argv_secret_and_seals_secret_file_with_custom_domain() {
    let home = tempfile::tempdir().unwrap();
    let keypair = Keypair::generate();
    let recorded = Arc::new(Mutex::new(RecordedWire::default()));
    let (url, _server) = start_fake_cloud(keypair.public(), Arc::clone(&recorded));
    pin_sealing_key(home.path(), &keypair);
    let test_key = "0123456789abcdef".repeat(4);

    let spec = json!({
        "schema": 1,
        "id": "demo",
        "version": 1,
        "name": "Demo",
        "description": "Demo stack with user secret",
        "category": "test",
        "icon": "box",
        "inputs": [{
            "key": "API_KEY",
            "label": "API Key",
            "kind": "secret",
            "required": true
        }],
        "services": [{
            "key": "web",
            "source": { "kind": "image", "image": "alpine:3.21" },
            "public": { "port": 8080 },
            "env": {
                "API_KEY": { "value": "${{ inputs.API_KEY }}" },
                "SESSION_SECRET": { "value": "${{ secret(32, \"a-zA-Z0-9\") }}" },
                "BASE_URL": { "value": "https://${{ PLOYZ_PUBLIC_DOMAIN }}" }
            }
        }]
    });
    let spec_bytes = serde_json::to_vec(&spec).unwrap();

    // 1. Passing a secret input on argv via --set is refused locally (zero Cloud calls).
    let mut refused_child = isolated(home.path())
        .env("PLOYZ_CLOUD_URL", &url)
        .env("PLOYZ_KEY", &test_key)
        .args([
            "template",
            "install",
            "--file",
            "-",
            "--set",
            "API_KEY=leaked-on-argv",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    refused_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&spec_bytes)
        .unwrap();
    let refused = refused_child.wait_with_output().unwrap();
    assert!(!refused.status.success());
    let refused_stdout = String::from_utf8_lossy(&refused.stdout);
    assert!(
        refused_stdout.contains("--secret-file"),
        "expected --secret-file guidance, got: {refused_stdout}"
    );
    assert!(recorded.lock().unwrap().reads.is_empty());

    // 2. Installing with --secret-file + custom --domain seals locally and sends zero plaintext!
    let secret_value = "super-secret-api-key-987654321";
    let secret_path = home.path().join("api-key.txt");
    std::fs::write(&secret_path, format!("{secret_value}\n")).unwrap();

    let mut child = isolated(home.path())
        .env("PLOYZ_CLOUD_URL", &url)
        .env("PLOYZ_KEY", &test_key)
        .args([
            "template",
            "install",
            "--file",
            "-",
            "--secret-file",
            &format!("API_KEY={}", secret_path.display()),
            "--domain",
            "web=demo.example.com",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&spec_bytes)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let wire = recorded.lock().unwrap();
    assert_eq!(
        wire.sealing_calls, 1,
        "expected exactly 1 sealing round trip"
    );
    for req in wire.reads.iter().chain(wire.writes.iter()) {
        assert!(
            !req.contains(secret_value),
            "plaintext secret leaked onto wire: {req}"
        );
    }
    // 1 Batch write + 1 top-level AddDomain write for custom hostname.
    assert_eq!(wire.writes.len(), 2, "writes: {:?}", wire.writes);
}
