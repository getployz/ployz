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
        .env("PLOYZ_TEMPLATES_URL", ployz_store::testing::catalog::url())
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
    public_key: Option<ployz_core::SealingPublicKey>,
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
        sealing: public_key.map(|public_key| SealingRecipient { public_key }),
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
            handle_connection(
                stream,
                &store,
                &who,
                &trusted,
                public_key.as_ref(),
                &recorded,
            );
        }
    });
    (format!("http://{addr}"), handle)
}

fn handle_connection(
    mut stream: TcpStream,
    store: &ConfigStore,
    who: &Actor,
    trusted: &Trusted,
    public_key: Option<&ployz_core::SealingPublicKey>,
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
            let Some(public_key) = public_key else {
                let payload = json!({ "state": "no_server" });
                let bytes = serde_json::to_vec(&payload).unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(&bytes);
                return;
            };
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
fn template_ls_and_show_read_the_catalog() {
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
    assert_eq!(
        templates.len(),
        ployz_store::testing::catalog::index().templates.len()
    );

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
fn an_unreachable_catalog_fails_the_read_and_names_the_url() {
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/index.json", listener.local_addr().unwrap());
    drop(listener);
    for args in [
        &["template", "ls"][..],
        &["template", "show", "postgres"],
        &["template", "install", "postgres"],
    ] {
        let output = isolated(home.path())
            .env("PLOYZ_TEMPLATES_URL", &url)
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            stderr.contains(&format!("Can't reach the template catalog at {url}")),
            "{args:?}: {stderr}"
        );
    }
}

#[test]
fn a_catalog_template_requiring_an_unknown_feature_is_hidden_and_unknown_fields_are_not() {
    let home = tempfile::tempdir().unwrap();
    let mut index: Value = serde_json::from_slice(
        &std::fs::read(ployz_store::testing::catalog::dir().join("index.json")).unwrap(),
    )
    .unwrap();
    let templates = index
        .get_mut("templates")
        .and_then(Value::as_array_mut)
        .unwrap();
    let shown = templates.len() - 1;
    let first = templates
        .first_mut()
        .and_then(Value::as_object_mut)
        .unwrap();
    first.insert("requires".to_owned(), json!(["auth-gate"]));
    let hidden = first.get("id").and_then(Value::as_str).unwrap().to_owned();
    for entry in templates.iter_mut().skip(1) {
        entry
            .as_object_mut()
            .unwrap()
            .insert("featured".to_owned(), json!(true));
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/index.json", listener.local_addr().unwrap());
    let body = index.to_string();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let ls = isolated(home.path())
        .env("PLOYZ_TEMPLATES_URL", &url)
        .args(["template", "ls", "--json"])
        .output()
        .unwrap();
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    let listed: Value = serde_json::from_slice(&ls.stdout).unwrap();
    let ids: Vec<&str> = listed
        .get("templates")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|entry| entry.get("id").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(ids.len(), shown, "{ids:?}");
    assert!(!ids.contains(&hidden.as_str()), "{ids:?}");
}

#[test]
fn template_install_from_stdin_refuses_argv_secret_and_seals_secret_file_with_custom_domain() {
    let home = tempfile::tempdir().unwrap();
    let keypair = Keypair::generate();
    let recorded = Arc::new(Mutex::new(RecordedWire::default()));
    let (url, _server) = start_fake_cloud(Some(keypair.public()), Arc::clone(&recorded));
    pin_sealing_key(home.path(), &keypair);
    let test_key = "0123456789abcdef".repeat(4);

    let spec = json!({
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

#[test]
fn template_install_file_validates_locally_before_any_cloud_request() {
    let home = tempfile::tempdir().unwrap();
    let keypair = Keypair::generate();
    let recorded = Arc::new(Mutex::new(RecordedWire::default()));
    let (url, _server) = start_fake_cloud(Some(keypair.public()), Arc::clone(&recorded));
    let test_key = "0123456789abcdef".repeat(4);

    let secret_with_default = json!({
        "name": "Bad Secret Default",
        "description": "Secret input with default must fail locally",
        "category": "test",
        "icon": "box",
        "inputs": [{
            "key": "API_KEY",
            "label": "API Key",
            "kind": "secret",
            "required": true,
            "default": "hardcoded-secret"
        }],
        "services": [{
            "key": "web",
            "source": { "kind": "image", "image": "alpine:3.21" }
        }]
    });
    let duplicate_inputs = json!({
        "name": "Duplicate Inputs",
        "description": "Duplicate input keys must fail locally",
        "category": "test",
        "icon": "box",
        "inputs": [
            { "key": "TZ", "label": "TZ 1", "kind": "string", "required": false },
            { "key": "TZ", "label": "TZ 2", "kind": "string", "required": false }
        ],
        "services": [{
            "key": "web",
            "source": { "kind": "image", "image": "alpine:3.21" }
        }]
    });
    let misspelled_secret = json!({
        "name": "Misspelled",
        "description": "A field this release doesn't read must fail locally",
        "category": "test",
        "icon": "box",
        "services": [{
            "key": "web",
            "source": { "kind": "image", "image": "alpine:3.21" },
            "env": { "TOKEN": { "value": "plain", "secrte": true } }
        }]
    });
    let misspelled_nested = json!({
        "name": "Misspelled",
        "description": "A field inside a source or healthcheck must fail locally too",
        "category": "test",
        "icon": "box",
        "services": [{
            "key": "web",
            "source": { "kind": "image", "image": "alpine:3.21", "tag": "3" },
            "healthcheck": { "path": "/", "timeotSeconds": 4 }
        }]
    });

    for (label, bad_spec, expected_msg) in [
        ("secret-default", secret_with_default, "default"),
        ("duplicate-inputs", duplicate_inputs, "Duplicate"),
        (
            "misspelled-field",
            misspelled_secret,
            "services.0.env.TOKEN.secrte",
        ),
        (
            "misspelled-nested",
            misspelled_nested,
            "services.0.healthcheck.timeotSeconds, services.0.source.tag",
        ),
    ] {
        let mut child = isolated(home.path())
            .env("PLOYZ_CLOUD_URL", &url)
            .env("PLOYZ_KEY", &test_key)
            .args(["template", "install", "--file", "-", "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&serde_json::to_vec(&bad_spec).unwrap())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success(), "{label} unexpectedly succeeded");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(expected_msg),
            "{label}: expected `{expected_msg}` in {stdout}"
        );
    }

    let wire = recorded.lock().unwrap();
    assert!(
        wire.reads.is_empty(),
        "expected 0 reads, got {:?}",
        wire.reads
    );
    assert!(
        wire.writes.is_empty(),
        "expected 0 writes, got {:?}",
        wire.writes
    );
    assert_eq!(wire.sealing_calls, 0);
}

#[test]
fn template_install_prints_domain_retry_guidance_when_post_batch_domain_fails() {
    let home = tempfile::tempdir().unwrap();
    let keypair = Keypair::generate();
    let recorded = Arc::new(Mutex::new(RecordedWire::default()));
    let (url, _server) = start_fake_cloud(Some(keypair.public()), Arc::clone(&recorded));
    pin_sealing_key(home.path(), &keypair);
    let test_key = "0123456789abcdef".repeat(4);

    // First install claims `taken.example.com`.
    let first = isolated(home.path())
        .env("PLOYZ_CLOUD_URL", &url)
        .env("PLOYZ_KEY", &test_key)
        .args([
            "template",
            "install",
            "umami",
            "--domain",
            "umami=taken.example.com",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );

    // Second install stages `umami-2` & `umami-2-postgres`, then fails on duplicate custom hostname.
    let second = isolated(home.path())
        .env("PLOYZ_CLOUD_URL", &url)
        .env("PLOYZ_KEY", &test_key)
        .args([
            "template",
            "install",
            "umami",
            "--domain",
            "umami=taken.example.com",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!second.status.success());
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert!(
        stdout.contains("umami-2") && stdout.contains("ployz domain add umami-2 taken.example.com"),
        "expected staged services and domain retry command in: {stdout}"
    );
}

#[test]
fn a_template_installed_before_any_server_waits_for_its_typed_secret_and_refuses_one_now() {
    let home = tempfile::tempdir().unwrap();
    let recorded = Arc::new(Mutex::new(RecordedWire::default()));
    let (url, _server) = start_fake_cloud(None, Arc::clone(&recorded));
    let test_key = "0123456789abcdef".repeat(4);
    let spec = json!({
        "id": "demo",
        "version": 1,
        "name": "Demo",
        "description": "Demo stack with user secret",
        "category": "test",
        "icon": "box",
        "inputs": [{ "key": "API_KEY", "label": "API Key", "kind": "secret", "required": true }],
        "services": [{
            "key": "web",
            "source": { "kind": "image", "image": "alpine:3.21" },
            "env": { "API_KEY": { "value": "${{ inputs.API_KEY }}" } }
        }]
    });
    let spec_bytes = serde_json::to_vec(&spec).unwrap();
    let install = |extra: &[&str]| {
        let mut child = isolated(home.path())
            .env("PLOYZ_CLOUD_URL", &url)
            .env("PLOYZ_KEY", &test_key)
            .args(["template", "install", "--file", "-"])
            .args(extra)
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
        child.wait_with_output().unwrap()
    };

    let secret_path = home.path().join("api-key.txt");
    std::fs::write(&secret_path, "typed-too-early\n").unwrap();
    let refused = install(&[
        "--secret-file",
        &format!("API_KEY={}", secret_path.display()),
    ]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("need a server")
            || String::from_utf8_lossy(&refused.stderr).contains("need a server"),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(recorded.lock().unwrap().writes.is_empty());

    let staged = install(&[]);
    assert!(
        staged.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&staged.stdout),
        String::from_utf8_lossy(&staged.stderr)
    );
    assert!(String::from_utf8_lossy(&staged.stdout).contains("set at deploy"));
    let wire = recorded.lock().unwrap();
    assert_eq!(wire.writes.len(), 1, "writes: {:?}", wire.writes);
    assert!(
        wire.writes[0].contains(r#":API_KEY"}"#) && wire.writes[0].contains("awaitInput"),
        "write: {}",
        wire.writes[0]
    );
    assert!(!wire.writes[0].contains("typed-too-early"));
}
