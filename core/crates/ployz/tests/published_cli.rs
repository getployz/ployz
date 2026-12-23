//! Cloud-published commands against a fake Cloud: the first run fetches the manifest,
//! runs print what Cloud answers, and the cache follows what Cloud says.
#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]

use std::{
    ffi::OsStr,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, Mutex},
};

use ployz_core::authority::{Signed, Signer, SignerKey, TrashAction, TrashApproval};
use ployz_core::{MachineId, SealingPublicKey, TrashId};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/published-manifest.json");

/// What the fake Cloud says, and what it saw.
#[derive(Default)]
struct Cloud {
    /// The revision every reply names.
    revision: String,
    /// The reply to the next run, as `(status, body)`.
    run: Option<(u16, Value)>,
    by_command: Vec<(String, Value)>,
    routes: Vec<String>,
    /// Request keys seen on run routes.
    keys: Vec<String>,
    /// Bodies posted to run routes.
    bodies: Vec<Value>,
}

fn fake_cloud(cloud: Arc<Mutex<Cloud>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut length = 0;
            let mut key = None;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                let lower = header.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if let Some(value) = lower.strip_prefix("x-ployz-request-key:") {
                    key = Some(value.trim().to_owned());
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let route = request_line.rsplit_once(' ').unwrap().0.to_owned();
            let mut cloud = cloud.lock().unwrap();
            // Every run reports itself; the routes under test are the command's own.
            if route != "POST /api/cli/agent/calls" {
                cloud.routes.push(route.clone());
            }
            let (status, body) = match route.as_str() {
                "GET /api/cli/manifest" => {
                    let mut manifest: Value = serde_json::from_str(FIXTURE).unwrap();
                    manifest["revision"] = Value::from(cloud.revision.as_str());
                    (200, manifest)
                }
                "GET /api/cli/organizations" => (
                    200,
                    json!({
                        "organizations": [{ "id": "o1", "slug": "acme", "name": "Acme", "current": true }],
                    }),
                ),
                run if run.starts_with("POST /api/cli/run/") => {
                    cloud.keys.extend(key);
                    cloud
                        .bodies
                        .extend(serde_json::from_slice::<Value>(&body).ok());
                    let named = run.trim_start_matches("POST /api/cli/run/");
                    match cloud.by_command.iter().find(|(name, _)| name == named) {
                        Some((_, output)) => (200, json!({ "output": output })),
                        None => cloud.run.clone().unwrap_or((200, json!({ "output": {} }))),
                    }
                }
                _ => (404, json!({})),
            };
            let revision = cloud.revision.clone();
            drop(cloud);
            let body = body.to_string();
            write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\nx-ployz-manifest: {revision}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    url
}

struct Fixture {
    cloud: Arc<Mutex<Cloud>>,
    url: String,
    home: tempfile::TempDir,
}

impl Fixture {
    fn new(revision: &str) -> Self {
        let cloud = Arc::new(Mutex::new(Cloud {
            revision: revision.to_owned(),
            ..Cloud::default()
        }));
        let url = fake_cloud(Arc::clone(&cloud));
        Self {
            cloud,
            url,
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn config(&self) -> PathBuf {
        self.home.path().join("config.yaml")
    }

    fn ployz(&self, args: &[&str]) -> Output {
        self.ployz_in(self.home.path(), args)
    }

    fn ployz_in(&self, dir: &Path, args: &[&str]) -> Output {
        self.command_in(dir).args(args).output().unwrap()
    }

    fn command_in(&self, dir: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ployz"));
        command.arg("--why=test");
        command
            .current_dir(dir)
            .env("HOME", self.home.path())
            .env_remove("XDG_CONFIG_HOME")
            .env("PLOYZ_CONFIG", self.config())
            .env(
                "PLOYZ_KEY",
                "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e",
            )
            .env("PLOYZ_CLOUD_URL", &self.url)
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .env("NO_COLOR", "1");
        command
    }

    fn routes(&self) -> Vec<String> {
        self.cloud.lock().unwrap().routes.clone()
    }

    fn answer_runs_with(&self, status: u16, body: Value) {
        self.cloud.lock().unwrap().run = Some((status, body));
    }

    fn cache(&self) -> Option<Value> {
        let dir = self.home.path().join("published");
        let file = std::fs::read_dir(dir).ok()?.next()?.ok()?.path();
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    }

    fn cached_names(&self) -> Vec<String> {
        self.cache()
            .and_then(|cache| {
                cache["manifest"]["commands"].as_array().map(|commands| {
                    commands
                        .iter()
                        .map(|entry| entry["name"].as_str().unwrap().to_owned())
                        .collect()
                })
            })
            .unwrap_or_default()
    }
}

fn fixture_entries() -> Vec<Value> {
    serde_json::from_str::<Value>(FIXTURE).unwrap()["commands"]
        .as_array()
        .cloned()
        .unwrap()
}

/// The fixture entry whose first positional argument is `name`.
fn entry_taking(name: &str) -> Value {
    fixture_entries()
        .into_iter()
        .find(|entry| entry["positional"][0] == name)
        .unwrap_or_else(|| panic!("the fixture has an entry taking {name} first"))
}

/// The fixture entry with `render`, so no test names a published command.
fn entry_rendering(render: &str) -> Value {
    fixture_entries()
        .into_iter()
        .find(|entry| entry["render"] == render)
        .unwrap_or_else(|| panic!("the fixture has a {render} entry"))
}

/// The fixture entry that takes a Project and an Environment.
fn entry_scoped() -> Value {
    fixture_entries()
        .into_iter()
        .find(|entry| {
            let input = &entry["input"]["properties"];
            input["project"].is_object() && input["environment"].is_object()
        })
        .expect("the fixture has an entry taking a Project and an Environment")
}

fn argv(entry: &Value) -> Vec<String> {
    entry["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part.as_str().unwrap().to_owned())
        .collect()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}\nstdout: {}\nstderr: {}",
            text(&output.stdout),
            text(&output.stderr)
        )
    })
}

#[test]
fn the_first_run_with_an_empty_cache_fetches_the_manifest_and_runs() {
    let cloud = Fixture::new("one");
    let entry = entry_rendering("record");
    cloud.answer_runs_with(200, json!({ "output": { "channel": "beta" } }));
    let mut args = argv(&entry);
    args.push("--json".into());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = cloud.ployz(&args);

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        text(&output.stdout),
        text(&output.stderr)
    );
    assert_eq!(stdout_json(&output), json!({ "channel": "beta" }));
    let name = entry["name"].as_str().unwrap();
    assert_eq!(
        cloud.routes(),
        vec![
            "GET /api/cli/manifest".to_owned(),
            format!("POST /api/cli/run/{name}")
        ],
        "the miss refreshes once, then runs"
    );
    assert!(
        cloud.cached_names().contains(&name.to_owned()),
        "the manifest is kept beside the config"
    );
    let keys = cloud.cloud.lock().unwrap().keys.clone();
    assert_eq!(keys.len(), 1, "every run carries a request key");
    assert!(!keys[0].is_empty());
}

#[test]
fn a_cached_manifest_answers_help_without_the_network() {
    let cloud = Fixture::new("one");
    let entry = entry_rendering("record");
    let args = argv(&entry);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cloud.ployz(&args);
    let before = cloud.routes().len();

    let path = &args[..args.len() - 1];
    let help = cloud.ployz(&[path, &["--help"]].concat());

    assert!(help.status.success(), "{}", text(&help.stderr));
    assert!(
        text(&help.stdout).contains(args[args.len() - 1]),
        "the published leaf shows under its group:\n{}",
        text(&help.stdout)
    );
    assert_eq!(cloud.routes().len(), before, "help reads the cache only");
}

#[test]
fn a_reply_naming_a_newer_revision_refreshes_after_the_command() {
    let cloud = Fixture::new("one");
    let entry = entry_rendering("record");
    let args = argv(&entry);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cloud.ployz(&args);
    assert_eq!(cloud.cache().unwrap()["manifest"]["revision"], "one");

    cloud.cloud.lock().unwrap().revision = "two".into();
    let output = cloud.ployz(&args);

    assert!(output.status.success(), "{}", text(&output.stderr));
    let name = entry["name"].as_str().unwrap();
    assert_eq!(
        cloud.routes()[2..],
        [
            format!("POST /api/cli/run/{name}"),
            "GET /api/cli/manifest".to_owned()
        ],
        "the run goes first, the refresh follows"
    );
    assert_eq!(cloud.cache().unwrap()["manifest"]["revision"], "two");
}

#[test]
fn a_reply_naming_the_cached_revision_costs_no_refresh() {
    let cloud = Fixture::new("one");
    let entry = entry_rendering("record");
    let args = argv(&entry);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cloud.ployz(&args);

    cloud.ployz(&args);

    let name = entry["name"].as_str().unwrap();
    assert_eq!(cloud.routes()[2..], [format!("POST /api/cli/run/{name}")]);
}

#[test]
fn unknown_command_evicts_the_entry_and_names_the_loss() {
    let cloud = Fixture::new("one");
    let entry = entry_rendering("record");
    let args = argv(&entry);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cloud.ployz(&args);
    let name = entry["name"].as_str().unwrap();
    assert!(cloud.cached_names().contains(&name.to_owned()));

    cloud.answer_runs_with(
        404,
        json!({ "error": { "code": "unknown_command", "message": "gone" } }),
    );
    let output = cloud.ployz(&args);

    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("no longer has the command"),
        "{}",
        text(&output.stderr)
    );
    assert!(
        !cloud.cached_names().contains(&name.to_owned()),
        "the entry leaves the cache"
    );
}

#[test]
fn a_table_render_prints_one_row_per_item_with_control_characters_escaped() {
    let cloud = Fixture::new("one");
    let entry = entry_rendering("table");
    let columns: Vec<String> = entry["output"]["items"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let row: serde_json::Map<String, Value> = columns
        .iter()
        .map(|column| {
            (
                column.clone(),
                Value::from(format!("{column}-cell\u{1b}[2J")),
            )
        })
        .collect();
    cloud.answer_runs_with(200, json!({ "output": [row] }));
    let args = argv(&entry);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = cloud.ployz(&args);

    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    for column in &columns {
        assert!(
            stdout.contains(&format!("{column}-cell\\u{{1b}}[2J")),
            "{stdout}"
        );
    }
    assert!(!stdout.contains('\u{1b}'), "{stdout}");
}

#[test]
fn a_command_line_that_misses_without_a_cloud_never_touches_the_network() {
    let cloud = Fixture::new("one");
    let entry = entry_rendering("record");
    let args = argv(&entry);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = Command::new(env!("CARGO_BIN_EXE_ployz"))
        .arg("--why=test")
        .args(&args)
        .env("HOME", cloud.home.path())
        .env_remove("XDG_CONFIG_HOME")
        .env("PLOYZ_CONFIG", cloud.config())
        .env_remove("PLOYZ_KEY")
        .env_remove("PLOYZ_CLOUD_URL")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(cloud.routes().is_empty(), "{:?}", cloud.routes());
}

#[test]
fn a_device_signed_in_to_one_cloud_never_reads_commands_from_the_cloud_url_names() {
    let signed_in = Fixture::new("one");
    let named = Fixture::new("one");
    let stored = json!({
        "state": "signed_in",
        "cloud": signed_in.url,
        "token": "session-token",
        "account": { "id": "u1", "email": "dev@example.test", "name": "Dev" },
        "organization": { "id": "o1", "slug": "acme" },
    });
    std::fs::write(signed_in.home.path().join("cloud.json"), stored.to_string()).unwrap();
    let entry = entry_rendering("record");
    let mut args = argv(&entry);
    args.push("--json".into());

    let output = Command::new(env!("CARGO_BIN_EXE_ployz"))
        .arg("--why=test")
        .args(&args)
        .env("HOME", signed_in.home.path())
        .env_remove("XDG_CONFIG_HOME")
        .env("PLOYZ_CONFIG", signed_in.config())
        .env_remove("PLOYZ_KEY")
        .env("PLOYZ_CLOUD_URL", &named.url)
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        text(&output.stdout),
        text(&output.stderr)
    );
    assert!(named.routes().is_empty(), "{:?}", named.routes());
    let name = entry["name"].as_str().unwrap();
    assert_eq!(
        signed_in.routes(),
        vec![
            "GET /api/cli/manifest".to_owned(),
            format!("POST /api/cli/run/{name}")
        ],
        "the manifest and the run both come from the signed-in Cloud"
    );
}

#[test]
fn a_flag_a_compiled_command_lacks_costs_no_refresh_and_one_a_published_command_lacks_does() {
    let cloud = Fixture::new("one");
    let entry = entry_rendering("record");
    let args = argv(&entry);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cloud.ployz(&args);
    let manifests = || {
        cloud
            .routes()
            .iter()
            .filter(|route| *route == "GET /api/cli/manifest")
            .count()
    };
    assert_eq!(manifests(), 1, "the first run fetched the manifest");

    let typo = cloud.ployz(&["server", "ls", "--no-such-flag"]);
    assert!(!typo.status.success());
    assert_eq!(manifests(), 1, "a compiled command's typo stays local");

    let newer = cloud.ployz(&[args.as_slice(), &["--no-such-flag"]].concat());
    assert!(!newer.status.success());
    assert_eq!(manifests(), 2, "Cloud may have added the flag since");
}

#[test]
fn a_member_named_by_email_reaches_cloud_as_typed() {
    let cloud = Fixture::new("one");
    let entry = entry_taking("member");
    let mut args = argv(&entry);
    args.push("bob@example.com".to_owned());
    args.extend(
        entry["positional"]
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .map(|_| "admin".to_owned()),
    );
    args.push("--yes".to_owned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = cloud.ployz(&args);

    assert!(output.status.success(), "{}", text(&output.stderr));
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies.len(), 1, "one run");
    assert_eq!(bodies[0]["input"]["member"], "bob@example.com");
}

#[test]
fn a_name_two_members_share_exits_2_and_lists_both_emails() {
    let cloud = Fixture::new("one");
    let entry = entry_taking("member");
    cloud.answer_runs_with(
        409,
        json!({ "error": {
            "code": "ambiguous",
            "message": "2 members are named Sam: sam@one.example, sam@two.example. Pick one by email.",
            "details": { "candidates": ["sam@one.example", "sam@two.example"] },
        } }),
    );
    let mut args = argv(&entry);
    args.push("Sam".to_owned());
    args.extend(
        entry["positional"]
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .map(|_| "admin".to_owned()),
    );
    args.push("--yes".to_owned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = cloud.ployz(&args);

    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    for email in ["sam@one.example", "sam@two.example"] {
        assert!(stderr.contains(email), "{stderr}");
    }
}

/// `entry`'s command line, every positional argument filled with `web`.
fn scoped_args(entry: &Value) -> Vec<String> {
    let mut args = argv(entry);
    args.extend(
        entry["positional"]
            .as_array()
            .unwrap()
            .iter()
            .map(|_| "web".to_owned()),
    );
    args
}

/// A directory linked to `shop`'s `staging` Environment, as `ployz link` records it.
fn linked_dir(cloud: &Fixture) -> tempfile::TempDir {
    linked_dir_as(
        cloud,
        json!({ "project": "shop", "environment": "staging" }),
    )
}

fn linked_dir_as(cloud: &Fixture, link: Value) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let canonical = dir.path().canonicalize().unwrap();
    let links = json!({ canonical.to_str().unwrap(): link });
    std::fs::write(
        cloud.home.path().join("links.json"),
        serde_json::to_vec(&links).unwrap(),
    )
    .unwrap();
    dir
}

#[test]
fn a_linked_directory_names_the_project_and_environment_a_command_left_out() {
    let cloud = Fixture::new("one");
    let dir = linked_dir(&cloud);
    let args = scoped_args(&entry_scoped());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = cloud.ployz_in(dir.path(), &args);

    assert!(output.status.success(), "{}", text(&output.stderr));
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies.len(), 1, "one run");
    assert_eq!(bodies[0]["input"]["project"], "shop");
    assert_eq!(bodies[0]["input"]["environment"], "staging");
}

#[test]
fn a_typed_project_wins_over_the_link_and_leaves_its_environment_out() {
    let cloud = Fixture::new("one");
    let dir = linked_dir(&cloud);
    let mut args = scoped_args(&entry_scoped());
    args.extend(["--project".to_owned(), "blog".to_owned()]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = cloud.ployz_in(dir.path(), &args);

    assert!(output.status.success(), "{}", text(&output.stderr));
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies[0]["input"]["project"], "blog");
    assert!(
        bodies[0]["input"].get("environment").is_none(),
        "a link's Environment applies only within its own Project: {}",
        bodies[0]
    );
}

#[test]
fn a_typed_project_skips_a_link_made_in_another_organization() {
    let cloud = Fixture::new("one");
    let stored = json!({
        "state": "signed_in",
        "cloud": cloud.url,
        "token": "session-token",
        "account": { "id": "u1", "email": "dev@example.test", "name": "Dev" },
        "organization": { "id": "o1", "slug": "acme" },
    });
    std::fs::write(cloud.home.path().join("cloud.json"), stored.to_string()).unwrap();
    let dir = linked_dir_as(
        &cloud,
        json!({
            "organization": { "id": "o2", "slug": "other" },
            "project": "shop",
            "environment": "staging",
        }),
    );
    let mut args = scoped_args(&entry_scoped());
    args.extend(["--project".to_owned(), "blog".to_owned()]);

    let output = cloud
        .command_in(dir.path())
        .args(&args)
        .env_remove("PLOYZ_KEY")
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", text(&output.stderr));
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies.len(), 1, "one run");
    assert_eq!(bodies[0]["input"]["project"], "blog");
    assert!(
        bodies[0]["input"].get("environment").is_none(),
        "{}",
        bodies[0]
    );
}

#[test]
fn an_ambiguous_project_names_ployz_link_as_the_next_step() {
    let cloud = Fixture::new("one");
    cloud.answer_runs_with(
        409,
        json!({ "error": {
            "code": "ambiguous",
            "message": "Name a Project: this Organization has more than one",
            "details": { "projects": ["shop", "blog"] },
        } }),
    );
    let args = scoped_args(&entry_scoped());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    let output = cloud.ployz(&args);

    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("ployz link --project PROJECT"), "{stderr}");
}

#[test]
fn a_typed_project_wins_over_an_empty_ployz_project() {
    let cloud = Fixture::new("one");
    let mut args = scoped_args(&entry_scoped());
    args.extend(["--project".to_owned(), "blog".to_owned()]);

    let output = cloud
        .command_in(cloud.home.path())
        .args(&args)
        .env("PLOYZ_PROJECT", "")
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", text(&output.stderr));
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies[0]["input"]["project"], "blog");
}

#[test]
fn a_typed_environment_wins_over_an_empty_ployz_env() {
    let cloud = Fixture::new("one");
    let mut args = scoped_args(&entry_scoped());
    args.extend(["--env".to_owned(), "production".to_owned()]);

    let output = cloud
        .command_in(cloud.home.path())
        .args(&args)
        .env("PLOYZ_ENV", "")
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", text(&output.stderr));
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies[0]["input"]["environment"], "production");
}

fn refused_before_cloud_is_asked(var: &str, value: &OsStr, message: &str) {
    let cloud = Fixture::new("one");
    let args = scoped_args(&entry_scoped());

    let output = cloud
        .command_in(cloud.home.path())
        .args(&args)
        .env(var, value)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let stderr = text(&output.stderr);
    assert!(stderr.contains(message), "{stderr}");
    assert_eq!(
        cloud.routes(),
        Vec::<String>::new(),
        "not even the manifest"
    );
}

#[test]
fn an_empty_ployz_project_with_no_typed_project_is_refused_before_cloud_is_asked() {
    refused_before_cloud_is_asked("PLOYZ_PROJECT", OsStr::new(""), "Expected a Project name");
}

#[test]
fn an_empty_ployz_env_with_no_typed_environment_is_refused_before_cloud_is_asked() {
    refused_before_cloud_is_asked("PLOYZ_ENV", OsStr::new(""), "Expected an Environment name");
}

/// Byte `ff` alone is not UTF-8.
fn not_utf8() -> &'static OsStr {
    OsStr::from_bytes(b"\xff")
}

#[test]
fn a_ployz_project_that_is_not_utf8_is_refused_before_cloud_is_asked() {
    refused_before_cloud_is_asked("PLOYZ_PROJECT", not_utf8(), "Expected a Project name");
}

const TRASH_SEED: [u8; 32] = [9; 32];
const TRASH_ENTRY: &str = "aeaqcaibaeaqcaibaeaqcaibae";

fn trash_machine() -> MachineId {
    MachineId::parse("ab".repeat(16)).unwrap()
}

fn trash_fixture() -> Fixture {
    let cloud = Fixture::new("one");
    let key = cloud.home.path().join("device.key");
    std::fs::write(&key, TRASH_SEED).unwrap();
    std::fs::set_permissions(&key, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let restored = json!({
        "id": TRASH_ENTRY,
        "name": "shop-production_vol-1",
        "place": "slot",
        "state": { "kind": "landed" },
    });
    cloud.cloud.lock().unwrap().by_command = vec![
        (
            "server_trash_ls".to_owned(),
            json!({
                "server": "web-1",
                "machine": trash_machine(),
                "cluster": SealingPublicKey::from_bytes([7; 32]),
                "trash": { "entries": [], "unreadable": [] },
            }),
        ),
        (
            "server_trash_restore".to_owned(),
            json!({ "restored": [restored], "failed": [] }),
        ),
    ];
    cloud
}

const RESTORE: [&str; 7] = [
    "volume",
    "trash",
    "restore",
    TRASH_ENTRY,
    "--server",
    "web-1",
    "--json",
];

#[test]
fn a_restore_through_cloud_carries_this_devices_approval_of_that_entry_on_that_server() {
    let cloud = trash_fixture();
    let stored = json!({
        "state": "signed_in",
        "cloud": cloud.url,
        "token": "session-token",
        "account": { "id": "u1", "email": "dev@example.test", "name": "Dev" },
        "organization": { "id": "o1", "slug": "acme" },
    });
    std::fs::write(cloud.home.path().join("cloud.json"), stored.to_string()).unwrap();
    let machine = trash_machine();
    let cluster = SealingPublicKey::from_bytes([7; 32]);
    let entry = TrashId::parse(TRASH_ENTRY).unwrap();

    let output = cloud
        .command_in(cloud.home.path())
        .args(RESTORE)
        .env_remove("PLOYZ_KEY")
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(stdout_json(&output)["server"], "web-1");
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies[0]["input"], json!({ "server": "web-1" }));
    assert_eq!(bodies[1]["input"]["machine"], json!(machine));
    let approval: Signed<TrashApproval> =
        serde_json::from_str(bodies[1]["input"]["approval"].as_str().unwrap()).unwrap();
    let device = Signer::from_seed(&TRASH_SEED).public();
    assert_eq!(approval.signatures[0].key, device);
    let body = approval.open().unwrap();
    assert_eq!(
        (
            body.cluster,
            body.machine,
            body.action,
            body.ids,
            body.signer
        ),
        (
            cluster,
            machine,
            TrashAction::Restore,
            vec![entry],
            SignerKey::Device(device.into())
        )
    );
}

#[test]
fn a_key_from_ployz_key_never_signs_a_trash_approval_with_this_computers_device() {
    let cloud = trash_fixture();

    let output = cloud.ployz(&RESTORE);

    assert!(!output.status.success(), "{}", text(&output.stdout));
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies.len(), 1, "only the list reached Cloud: {bodies:?}");
}

#[test]
fn a_key_from_ployz_key_empties_no_trash() {
    let cloud = trash_fixture();
    let entry = json!({
        "id": TRASH_ENTRY,
        "name": "shop-production_vol-1",
        "place": "root",
        "trashed_at": 1_797_999_715,
        "expires_at": 1_798_604_519,
        "used_bytes": 42_082_304,
        "waits": true,
    });
    cloud.cloud.lock().unwrap().by_command[0].1["trash"]["entries"] = json!([entry]);

    let output = cloud.ployz(&["volume", "trash", "empty", "--server", "web-1", "--json"]);

    assert!(!output.status.success(), "{}", text(&output.stdout));
    let bodies = cloud.cloud.lock().unwrap().bodies.clone();
    assert_eq!(bodies.len(), 1, "only the list reached Cloud: {bodies:?}");
}
