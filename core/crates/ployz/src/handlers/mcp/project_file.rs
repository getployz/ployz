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

fn arguments(tool: &str, input: &JsonObject, intent: &str) -> Result<Vec<String>, String> {
    let verb = if tool == APPLY { "apply" } else { "plan" };
    let mut args = vec![
        format!("--why={intent}"),
        "--json".to_owned(),
        verb.to_owned(),
    ];
    let saved = if verb == "apply" { "plan" } else { "out" };
    for key in ["file", "project", "env", saved] {
        match input.get(key) {
            Some(Value::String(value)) => args.push(format!("--{key}={value}")),
            Some(_) => return Err(format!("{key} must be a string.")),
            None => {}
        }
    }
    Ok(args)
}

pub(super) async fn run(
    tool: &str,
    input: &JsonObject,
    intent: &str,
    config: &Path,
) -> CallToolResult {
    let args = match arguments(tool, input, intent) {
        Ok(args) => args,
        Err(refusal) => return refused(refusal),
    };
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{APPLY, arguments};

    #[test]
    fn an_agent_never_says_yes_for_the_person() {
        let input = json!({ "file": "--yes", "env": "-y", "plan": "p.json", "yes": true });
        let serde_json::Value::Object(input) = input else {
            unreachable!("a JSON object literal")
        };
        let args = arguments(APPLY, &input, "stage the file").unwrap();
        assert_eq!(
            args,
            [
                "--why=stage the file",
                "--json",
                "apply",
                "--file=--yes",
                "--env=-y",
                "--plan=p.json"
            ]
        );
    }
}
