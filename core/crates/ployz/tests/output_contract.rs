//! Every command that names its kind of output in `ployz schema --json` prints what that
//! kind allows, as a program reads it and as a pipe reads it. A command joins this check
//! the day it names its kind.
#![cfg(unix)]

use std::process::{Command, Output, Stdio};

use serde_json::Value;

/// One way to call each command that names its kind, after the commands that set it up.
/// None of them reaches a Server, so most end in a refusal, which the kinds cover too.
type Call = (
    &'static str,
    &'static [&'static [&'static str]],
    &'static [&'static str],
);

const CALLS: &[Call] = &[
    ("server ls", &[], &["server", "ls"]),
    (
        "deploy",
        &[
            &["project", "new", "shop"],
            &["service", "add", "web", "--image", "alpine:3.23.3"],
        ],
        &["deploy", "--plan"],
    ),
    ("logs", &[], &["logs", "web"]),
    ("server logs", &[], &["server", "logs"]),
    ("exec", &[], &["exec", "web", "--", "true"]),
];

fn ployz(home: &std::path::Path, args: &[&str], json: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ployz"));
    if json {
        command.arg("--json");
    }
    command
        .args(args)
        .args(["--ployz-config", home.join("config.yaml").to_str().unwrap()])
        .current_dir(home)
        .env("HOME", home)
        .env("AI_AGENT", "off")
        .env(
            "PLOYZ_STORE",
            format!("sqlite:{}", home.join("store.db").display()),
        )
        .env("PLOYZ_CLOUD_URL", "http://127.0.0.1:9")
        .stdin(Stdio::null());
    for unset in [
        "XDG_CONFIG_HOME",
        "PLOYZ_CONTEXT",
        "PLOYZ_CONNECT",
        "PLOYZ_KEY",
        "PLOYZ_LOGIN",
        "PLOYZ_PROJECT",
        "PLOYZ_ENV",
        "CI",
        "CLICOLOR_FORCE",
    ] {
        command.env_remove(unset);
    }
    command.output().unwrap()
}

/// The commands that name their kind, with the kind.
fn kinds() -> Vec<(String, String)> {
    let home = tempfile::tempdir().unwrap();
    let schema = ployz(home.path(), &["schema"], true);
    let schema: Value = serde_json::from_slice(&schema.stdout).unwrap();
    schema
        .get("x-ployz-commands")
        .and_then(Value::as_array)
        .expect("schema lists commands")
        .iter()
        .filter_map(|command| {
            Some((
                command.get("command")?.as_str()?.to_owned(),
                command.get("output")?.as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn is_error(value: &Value) -> bool {
    ["/error/code", "/error/message"]
        .iter()
        .all(|field| value.pointer(field).is_some_and(Value::is_string))
}

/// stdout as a program reads it: one object, or one object per line.
fn objects(command: &str, stdout: &[u8]) -> Vec<Value> {
    let stdout = std::str::from_utf8(stdout).unwrap();
    if let Ok(one) = serde_json::from_str::<Value>(stdout) {
        return vec![one];
    }
    stdout
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|error| {
                panic!("`{command}` printed a line that isn't JSON ({error}): {line:?}")
            })
        })
        .collect()
}

#[test]
fn each_command_prints_what_its_kind_allows() {
    let kinds = kinds();
    assert!(!kinds.is_empty(), "no command names its kind of output");
    for (command, kind) in &kinds {
        let (_, setup, args) = CALLS
            .iter()
            .find(|(named, ..)| named == command)
            .unwrap_or_else(|| panic!("`{command}` names its kind; add a call for it to CALLS"));
        let home = tempfile::tempdir().unwrap();
        for step in *setup {
            let ran = ployz(home.path(), step, true);
            assert!(ran.status.success(), "{step:?}: {ran:?}");
        }

        let read = ployz(home.path(), args, true);
        let code = read.status.code();
        if kind == "raw" {
            assert_eq!(
                code,
                Some(2),
                "`{command}` passes bytes on, so it refuses --json"
            );
        } else {
            let objects = objects(command, &read.stdout);
            let (last, before) = objects
                .split_last()
                .unwrap_or_else(|| panic!("`{command}` printed nothing under --json"));
            assert!(last.is_object(), "`{command}`: {last}");
            assert_eq!(
                is_error(last),
                code != Some(0) && code != Some(3),
                "`{command}` exited {code:?} with {last}"
            );
            for object in before {
                match kind.as_str() {
                    "events" => assert!(
                        ["/event", "/at"]
                            .iter()
                            .all(|field| object.pointer(field).is_some_and(Value::is_string)),
                        "`{command}` printed {object} before its result"
                    ),
                    "lines" => assert!(object.is_object(), "`{command}`: {object}"),
                    _ => panic!("`{command}` is a {kind}, and printed {object} before its result"),
                }
            }
        }

        let piped = ployz(home.path(), args, false);
        let stdout = String::from_utf8(piped.stdout).unwrap();
        let stderr = String::from_utf8(piped.stderr).unwrap();
        assert!(
            !stdout.contains('\u{1b}') && !stderr.contains('\u{1b}'),
            "`{command}` colors what a pipe reads"
        );
        assert!(
            !stdout.trim_start().starts_with('{'),
            "`{command}` prints JSON to a person: {stdout}"
        );
        if piped.status.code() != Some(0) {
            assert!(stderr.contains("error:"), "`{command}`: {stderr}");
        }
    }
}
