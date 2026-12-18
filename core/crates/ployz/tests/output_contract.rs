#![cfg(unix)]

use std::process::{Command, Output, Stdio};

use serde_json::Value;

struct Call {
    command: &'static str,
    setup: &'static [&'static [&'static str]],
    args: &'static [&'static str],
}

const fn call(command: &'static str, args: &'static [&'static str]) -> Call {
    Call {
        command,
        setup: &[],
        args,
    }
}

const CALLS: &[Call] = &[
    call("apply", &["apply", "--yes"]),
    call(
        "approval approve",
        &[
            "approval",
            "approve",
            "6f1c2b9e-4a7d-4c1e-9a55-0b8f1e2d3c4a",
            "--yes",
        ],
    ),
    call(
        "approval wait",
        &["approval", "wait", "6f1c2b9e-4a7d-4c1e-9a55-0b8f1e2d3c4a"],
    ),
    call(
        "backup add",
        &[
            "backup",
            "add",
            "https://s3.example.com/backups",
            "--credentials-stdin",
        ],
    ),
    call(
        "backup adopt",
        &[
            "backup",
            "adopt",
            "https://s3.example.com/backups",
            "--credentials-stdin",
        ],
    ),
    call("backup list", &["backup", "list"]),
    call("backup now", &["backup", "now", "data"]),
    call("build", &["build"]),
    call("cloud reset", &["cloud", "reset", "--yes"]),
    call("cluster name", &["cluster", "name"]),
    call("completion", &["completion", "bash"]),
    call("config add", &["config", "add", "app"]),
    call("config inspect", &["config", "inspect", "app"]),
    call("config ls", &["config", "ls"]),
    call(
        "config mount",
        &["config", "mount", "web", "app", "/etc/app"],
    ),
    call("config put", &["config", "put", "app", "app.conf"]),
    call("config rename", &["config", "rename", "app", "site"]),
    call("config rm", &["config", "rm", "app"]),
    call("config rm-file", &["config", "rm-file", "app", "app.conf"]),
    call("config unmount", &["config", "unmount", "web", "app"]),
    call("ctx", &["ctx"]),
    call("ctx ls", &["ctx", "ls"]),
    call("ctx rm", &["ctx", "rm", "nowhere"]),
    call("ctx use", &["ctx", "use", "nowhere"]),
    call("deployment cancel", &["deployment", "cancel", "1"]),
    call("deployment follow", &["deployment", "follow", "1"]),
    call("deployment ls", &["deployment", "ls"]),
    call("deployment redeploy", &["deployment", "redeploy", "1"]),
    call("deployment show", &["deployment", "show", "1"]),
    call("deployment start", &["deployment", "start", "1"]),
    call(
        "device approve",
        &["device", "approve", "ABCD-EFGH", "--yes"],
    ),
    call("device ls", &["device", "ls"]),
    call("device pin", &["device", "pin"]),
    call("device rm", &["device", "rm", "ABCD-EFGH"]),
    call("diff", &["diff"]),
    call("discard", &["discard"]),
    call("docs", &["docs", "cli/overview.md"]),
    call("domain add", &["domain", "add", "web", "example.com"]),
    call("domain check", &["domain", "check", "example.com"]),
    call("domain ls", &["domain", "ls"]),
    call("domain rm", &["domain", "rm", "example.com"]),
    call("domain set", &["domain", "set", "web", "shop"]),
    call("env asks", &["env", "asks", "preview"]),
    call("env default", &["env", "default", "preview"]),
    call("env ls", &["env", "ls"]),
    call("env new", &["env", "new", "preview"]),
    call("env pr", &["env", "pr"]),
    call("env region", &["env", "region", "fsn"]),
    call("env restore", &["env", "restore", "preview"]),
    call("env rm", &["env", "rm", "preview"]),
    call("env shutdown", &["env", "shutdown", "preview"]),
    call("env sync", &["env", "sync", "--from", "preview", "--plan"]),
    call("events", &["events"]),
    call("explain", &["explain", "replicas"]),
    call("get", &["get"]),
    call("github cat", &["github", "cat", "acme/web", "Dockerfile"]),
    call("github connect", &["github", "connect"]),
    call("github disconnect", &["github", "disconnect", "acme"]),
    call("github ls", &["github", "ls"]),
    call("github rule end", &["github", "rule", "end"]),
    call("github rule ls", &["github", "rule", "ls"]),
    call("github tree", &["github", "tree", "acme/web"]),
    call("github workflow", &["github", "workflow", "acme/web"]),
    call("history", &["history"]),
    call("history restore", &["history", "restore", "1", "--preview"]),
    call("history undo", &["history", "undo", "1", "--preview"]),
    call("ingress", &["ingress"]),
    call("ingress use", &["ingress", "use", "public"]),
    call("init", &["init"]),
    call("key add", &["key", "add", "--ci", "--env", "production"]),
    call("key ls", &["key", "ls"]),
    call("key rm", &["key", "rm", "ABCD-EFGH"]),
    call("key rotate", &["key", "rotate", "ABCD-EFGH"]),
    call(
        "key scope",
        &["key", "scope", "ABCD-EFGH", "--env", "production"],
    ),
    call("mcp", &["mcp"]),
    call("metrics", &["metrics", "web"]),
    call("org build-order", &["org", "build-order"]),
    call("org leave", &["org", "leave", "--yes"]),
    call("org ls", &["org", "ls"]),
    call("org new", &["org", "new", "Acme"]),
    call("org rm", &["org", "rm", "acme", "--yes"]),
    call("org use", &["org", "use", "acme"]),
    call("permissions", &["permissions"]),
    call("permissions check", &["permissions", "check", "deploy"]),
    call("plan", &["plan"]),
    call("preview close", &["preview", "close", "42"]),
    call("preview deploy", &["preview", "deploy", "42"]),
    call("preview ls", &["preview", "ls"]),
    call("preview off", &["preview", "off"]),
    call("preview on", &["preview", "on"]),
    call("private-access", &["private-access"]),
    call("private-access off", &["private-access", "off"]),
    call(
        "private-access on",
        &["private-access", "on", "--auth-key-stdin"],
    ),
    call("project ls", &["project", "ls"]),
    call("project new", &["project", "new", "shop"]),
    call("project rename", &["project", "rename", "shop", "store"]),
    call("project restore", &["project", "restore", "shop"]),
    call("project rm", &["project", "rm", "shop"]),
    call("ps", &["ps"]),
    call("recover", &["recover", "--code-stdin"]),
    call(
        "recovery rotate",
        &["recovery", "rotate", "--show-recovery-code"],
    ),
    call("region ls", &["region", "ls"]),
    call("region rename", &["region", "rename", "default", "Home"]),
    call("schema", &["schema"]),
    call("server add", &["server", "add"]),
    call(
        "server build-cache-clear",
        &["server", "build-cache-clear", "--context", "nowhere"],
    ),
    call("server clean", &["server", "clean"]),
    call("server drain", &["server", "drain", "web-1"]),
    call("server forget", &["server", "forget", "web-1", "--yes"]),
    call("server joins", &["server", "joins"]),
    call("server ls", &["server", "ls"]),
    call("server rm", &["server", "rm", "web-1", "--yes"]),
    call(
        "server set",
        &["server", "set", "web-1", "--accepts-ingress=true"],
    ),
    call("server show", &["server", "show", "web-1"]),
    call("server upgrade", &["server", "upgrade", "stable", "web-1"]),
    call(
        "server upgrade-policy set",
        &["server", "upgrade-policy", "set", "--channel", "stable"],
    ),
    call("server volumes", &["server", "volumes", "web-1"]),
    call(
        "service add",
        &["service", "add", "web", "--image", "alpine:3.23.3"],
    ),
    call("service inspect", &["service", "inspect", "web"]),
    call("service ls", &["service", "ls"]),
    call(
        "service port-forward",
        &["service", "port-forward", "web", "8080"],
    ),
    call("service rename", &["service", "rename", "web", "api"]),
    call("service move", &["service", "move", "web", "--to", "web-2"]),
    call("service restart", &["service", "restart", "web"]),
    call("service rm", &["service", "rm", "web"]),
    call("service start", &["service", "start", "web"]),
    call("service stop", &["service", "stop", "web"]),
    call("set", &["set", "web.replicas=3"]),
    call("status", &["status"]),
    call("template install", &["template", "install", "postgres"]),
    call("template ls", &["template", "ls"]),
    call("template show", &["template", "show", "postgres"]),
    call("trash rm", &["trash", "rm", "shop", "--yes"]),
    call("unset", &["unset", "web.replicas"]),
    call("update", &["update", "web"]),
    call("volume add", &["volume", "add", "data"]),
    call("volume failover", &["volume", "failover", "data"]),
    call("volume inspect", &["volume", "inspect", "data"]),
    call("volume leftovers", &["volume", "leftovers"]),
    call(
        "volume leftovers rm",
        &["volume", "leftovers", "rm", "data", "--on", "web-1"],
    ),
    call("volume ls", &["volume", "ls"]),
    call(
        "volume mirror",
        &["volume", "mirror", "data", "--to", "web-2"],
    ),
    call("volume mirror ls", &["volume", "mirror", "ls", "data"]),
    call(
        "volume mirror rm",
        &["volume", "mirror", "rm", "data-web-2"],
    ),
    call("volume move", &["volume", "move", "data", "--to", "web-2"]),
    call("volume release", &["volume", "release", "data"]),
    call("volume rename", &["volume", "rename", "data", "files"]),
    call(
        "volume restore",
        &["volume", "restore", "data", "--from", "web-1"],
    ),
    call(
        "volume retire",
        &["volume", "retire", "data", "--on", "web-2"],
    ),
    call("volume rm", &["volume", "rm", "data"]),
    call(
        "volume rollback",
        &["volume", "rollback", "data", "--to", "manual-1"],
    ),
    call("volume runs", &["volume", "runs", "data"]),
    call("volume set", &["volume", "set", "data", "--size", "10GB"]),
    call("volume snapshot", &["volume", "snapshot", "data"]),
    call("volume snapshots", &["volume", "snapshots", "data"]),
    call(
        "volume start-anyway",
        &["volume", "start-anyway", "data", "--on", "web-2"],
    ),
    call("volume sync", &["volume", "sync", "data"]),
    call("volume trash empty", &["volume", "trash", "empty"]),
    call("volume trash ls", &["volume", "trash", "ls"]),
    call(
        "volume trash restore",
        &["volume", "trash", "restore", "aaaaaaaaaaaaaaaaaaaaaaaaaa"],
    ),
    Call {
        command: "deploy",
        setup: &[
            &["project", "new", "shop"],
            &["service", "add", "web", "--image", "alpine:3.23.3"],
        ],
        args: &["deploy", "--plan"],
    },
    call("link", &["link"]),
    call("login", &["login"]),
    call("logout", &["logout"]),
    call("open", &["open", "grafana.example.com"]),
    call("logs", &["logs", "web"]),
    call("server logs", &["server", "logs"]),
    call("exec", &["exec", "web", "--", "true"]),
];

const SHOWS_JSON: &[&str] = &["schema"];

fn ployz(home: &std::path::Path, args: &[&str], json: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ployz"));
    if json {
        command.arg("--json");
    }
    command
        .args(["--ployz-config", home.join("config.yaml").to_str().unwrap()])
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("PLOYZ_TEMPLATES_URL", ployz_store::testing::catalog::url())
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
        "PLOYZ_ENROLL_TOKEN",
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

fn kinds() -> Vec<(String, String)> {
    let home = tempfile::tempdir().unwrap();
    let schema = ployz(home.path(), &["schema"], true);
    let schema: Value = serde_json::from_slice(&schema.stdout).unwrap();
    schema
        .get("x-ployz-commands")
        .and_then(Value::as_array)
        .expect("schema lists commands")
        .iter()
        .map(|command| {
            let name = command["command"].as_str().unwrap();
            let kind = command["output"]
                .as_str()
                .unwrap_or_else(|| panic!("`{name}` names no kind of output"));
            (name.to_owned(), kind.to_owned())
        })
        .collect()
}

fn is_error(value: &Value) -> bool {
    ["/error/code", "/error/message"]
        .iter()
        .all(|field| value.pointer(field).is_some_and(Value::is_string))
}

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
    for call in CALLS {
        assert!(
            kinds.iter().any(|(command, _)| command == call.command),
            "`{}` is no longer a command",
            call.command
        );
    }
    for (command, kind) in &kinds {
        let Call { setup, args, .. } = CALLS
            .iter()
            .find(|call| call.command == command)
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
            assert!(
                code == Some(3) || read.stderr.is_empty(),
                "`{command}` writes beside its JSON: {}",
                String::from_utf8_lossy(&read.stderr)
            );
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
            SHOWS_JSON.contains(&command.as_str()) || !stdout.trim_start().starts_with('{'),
            "`{command}` prints JSON to a person: {stdout}"
        );
        if piped.status.code() != Some(0) {
            assert!(stderr.contains("error:"), "`{command}`: {stderr}");
        }
    }
}
