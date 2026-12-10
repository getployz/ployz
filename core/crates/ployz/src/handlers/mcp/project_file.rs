//! `ployz_ts_plan` and `ployz_ts_apply`: `ployz plan` and `ployz apply` for an agent
//! working in a repository. Only the local server has them: Cloud never runs ployz.ts.
//! The apply runs without `--yes`, so removing anything waits for a person.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use serde_json::{Value, json};

use crate::agent_call;

pub(super) const PLAN: &str = "ployz_ts_plan";
pub(super) const APPLY: &str = "ployz_ts_apply";

pub(super) fn tools() -> [Tool; 2] {
    [
        tool(
            PLAN,
            "Plan ployz.ts",
            "Show what the repository's ployz.ts changes in an Environment: each Service, Volume and Config it creates, changes or removes, edits made in the dashboard it would undo, and secrets not set yet. Changes nothing.",
            false,
        )
        .annotate(
            ToolAnnotations::new()
                .read_only(true)
                .destructive(false)
                .idempotent(true)
                .open_world(false),
        ),
        tool(
            APPLY,
            "Apply ployz.ts",
            "Stage what ployz.ts changes in an Environment; deploy ships it. A plan that removes something is refused here: the person runs ployz apply to confirm it.",
            true,
        )
        .annotate(
            ToolAnnotations::new()
                .read_only(false)
                .destructive(false)
                .idempotent(true)
                .open_world(false),
        ),
    ]
}

fn tool(name: &'static str, title: &'static str, about: &'static str, apply: bool) -> Tool {
    let (key, description) = if apply {
        (
            "plan",
            "A plan ployz_ts_plan saved with out; refused if anything moved since.",
        )
    } else {
        (
            "out",
            "Save the plan to this path, for ployz_ts_apply's plan.",
        )
    };
    let properties = json!({
        "file": { "type": "string", "description": "Path to ployz.ts. Default: the nearest one from the working directory up." },
        "project": { "type": "string", "description": "Project. Default: the linked or only one." },
        "env": { "type": "string", "description": "Environment. Default: the Project's Default Environment." },
        key: { "type": "string", "description": description },
    });
    let mut input = JsonObject::new();
    input.insert("type".to_owned(), json!("object"));
    input.insert("properties".to_owned(), properties);
    agent_call::mcp::with_intent(&mut input);
    Tool::new(name, about, Arc::new(input)).with_title(title)
}

/// Run the CLI's own `plan` or `apply` with `input`, under the same Ployz config.
pub(super) async fn run(
    tool: &str,
    input: &JsonObject,
    intent: &str,
    config: &Path,
) -> CallToolResult {
    let verb = if tool == APPLY { "apply" } else { "plan" };
    let mut args = vec![
        format!("--why={intent}"),
        "--json".to_owned(),
        verb.to_owned(),
    ];
    let saved = if verb == "apply" {
        ("plan", "--plan")
    } else {
        ("out", "--out")
    };
    for (key, flag) in [
        ("file", "--file"),
        ("project", "--project"),
        ("env", "--env"),
        saved,
    ] {
        match input.get(key) {
            Some(Value::String(value)) => args.extend([flag.to_owned(), value.clone()]),
            Some(_) => return refused(format!("{key} must be a string.")),
            None => {}
        }
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return refused(error.to_string()),
    };
    let output = tokio::process::Command::new(exe)
        .args(&args)
        .env("PLOYZ_CONFIG", config)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await;
    let output = match output {
        Ok(output) => output,
        Err(error) => return refused(error.to_string()),
    };
    match serde_json::from_slice::<Value>(&output.stdout) {
        Ok(value) if output.status.success() => CallToolResult::structured(value),
        Ok(value) => CallToolResult::error(vec![ContentBlock::text(value.to_string())]),
        Err(_) => refused(String::from_utf8_lossy(&output.stdout).into_owned()),
    }
}

fn refused(text: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}
