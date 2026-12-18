//! `ployz schema` lists each command Ployz Cloud publishes with its arguments under
//! origin "cloud".
#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::Command,
};

use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/published-manifest.json");

fn fake_cloud(manifest: Value) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let route = request_line.rsplit_once(' ').unwrap().0.to_owned();
            let (status, body) = match route.as_str() {
                "GET /api/cli/manifest" => (200, manifest.clone()),
                run if run.starts_with("POST /api/cli/run/") => (200, json!({ "output": {} })),
                _ => (404, json!({})),
            };
            let revision = manifest["revision"].as_str().unwrap();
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
    url: String,
    home: tempfile::TempDir,
}

impl Fixture {
    fn serving(manifest: Value) -> Self {
        Self {
            url: fake_cloud(manifest),
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn new() -> Self {
        Self::serving(serde_json::from_str(FIXTURE).unwrap())
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ployz"));
        command.arg("--why=test");
        command
            .args(args)
            .env("HOME", self.home.path())
            .env_remove("XDG_CONFIG_HOME")
            .env("PLOYZ_CONFIG", self.home.path().join("config.yaml"))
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

    /// The first run of any published command fills the cache `ployz schema` reads.
    fn warm(&self) {
        let entry = entries()
            .into_iter()
            .find(|entry| {
                entry["input"]["required"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
            })
            .expect("the fixture has an entry that needs no argument");
        let entry = &entry;
        let path: Vec<&str> = entry["path"]
            .as_array()
            .unwrap()
            .iter()
            .map(|segment| segment.as_str().unwrap())
            .collect();
        let output = self.command(&path).output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
    }

    fn schema_commands(&self) -> Vec<Value> {
        let output = self.command(&["schema"]).output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["x-ployz-commands"]
            .as_array()
            .unwrap()
            .clone()
    }
}

fn entries() -> Vec<Value> {
    serde_json::from_str::<Value>(FIXTURE).unwrap()["commands"]
        .as_array()
        .unwrap()
        .clone()
}

fn path(entry: &Value) -> String {
    entry["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|segment| segment.as_str().unwrap())
        .collect::<Vec<_>>()
        .join(" ")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn expected_args(entry: &Value) -> Vec<String> {
    let positional: Vec<&str> = entry["positional"]
        .as_array()
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut args: Vec<String> = entry["input"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(|property| {
            if positional.contains(&property.as_str()) {
                property.to_uppercase()
            } else if property == "environment" {
                "--env".to_owned()
            } else {
                format!("--{}", property.replace('_', "-"))
            }
        })
        .collect();
    if entry["gate"] == "ask" {
        args.push("--yes".to_owned());
    }
    args.sort();
    args
}

#[test]
fn schema_lists_every_published_entry_under_origin_cloud_with_one_arg_per_property() {
    let fixture = Fixture::new();
    fixture.warm();
    let commands = fixture.schema_commands();
    let entries = entries();
    assert!(!entries.is_empty(), "the fixture publishes something");
    let mut owned = 0;
    for entry in &entries {
        let listed = commands
            .iter()
            .find(|command| command["command"] == path(entry))
            .unwrap_or_else(|| panic!("schema lists {}", path(entry)));
        let mut args: Vec<String> = listed["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg["name"].as_str().unwrap().to_owned())
            .collect();
        args.sort();
        if listed["origin"] == "compiled" {
            let missing: Vec<String> = expected_args(entry)
                .into_iter()
                .filter(|arg| !args.contains(arg))
                .collect();
            assert!(
                missing.is_empty(),
                "compiled {} lacks {missing:?}",
                path(entry)
            );
            owned += 1;
            continue;
        }
        assert_eq!(listed["origin"], "cloud", "{listed}");
        assert_eq!(listed["surface"], "cloud", "{listed}");
        assert_eq!(listed["about"], entry["about"], "{listed}");
        assert_eq!(args, expected_args(entry), "{}", path(entry));
        let required: Vec<&str> = listed["args"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|arg| arg["required"] == true)
            .map(|arg| arg["name"].as_str().unwrap())
            .collect();
        let schema_required: Vec<&str> = entry["input"]["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap())
            .collect();
        assert_eq!(
            required.len(),
            schema_required.len(),
            "{} requires {schema_required:?}, schema says {required:?}",
            path(entry)
        );
    }
    let compiled = commands
        .iter()
        .filter(|command| command["origin"] == "compiled")
        .count();
    assert!(compiled > 0, "compiled commands keep their origin");
    assert_eq!(
        commands.len(),
        compiled + entries.len() - owned,
        "no entry is listed twice"
    );
}
