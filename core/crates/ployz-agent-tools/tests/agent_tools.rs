//! The agent tool catalog as a model sees it, checked against a snapshot.

use std::path::PathBuf;

use ployz_agent_tools::docs::PAGES_LISTED;
use ployz_agent_tools::{DESCRIPTION, INSTRUCTIONS, Step, TITLE, ToolResult, catalog, start};
use serde_json::{Value, json};

const CAP_BYTES: usize = 82_500;

fn snapshot_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/agent_tools.json")
}

fn catalog_without_docs_pages() -> Value {
    let mut tools = catalog(&[]);
    for tool in &mut tools {
        tool.description = tool
            .description
            .replace(PAGES_LISTED, "<every docs/user page>");
    }
    json!({ "title": TITLE, "description": DESCRIPTION, "instructions": INSTRUCTIONS, "tools": tools })
}

#[test]
fn the_catalog_matches_its_snapshot() {
    let mut text = serde_json::to_string_pretty(&catalog_without_docs_pages()).unwrap();
    text.push('\n');
    let path = snapshot_path();
    if std::env::var_os("PLOYZ_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
    }
    let saved = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        saved == text,
        "the catalog changed; rerun with PLOYZ_BLESS=1 and review tests/snapshots/agent_tools.json"
    );
}

// The cap counts what a model reads every turn. Hosts show titles and hints to
// people and check output against its schema; none of them reaches the model.
#[test]
fn the_catalog_fits_the_cap() {
    let mut tools = serde_json::to_value(catalog(&[])).unwrap();
    for tool in tools.as_array_mut().unwrap() {
        let tool = tool.as_object_mut().unwrap();
        for unread in ["output_schema", "title", "idempotent", "open_world"] {
            tool.remove(unread);
        }
    }
    let sent = json!({ "instructions": INSTRUCTIONS, "tools": tools });
    let bytes = serde_json::to_vec(&sent).unwrap().len();
    println!("catalog bytes: {bytes}");
    assert!(
        bytes < CAP_BYTES,
        "the catalog is {bytes} B, over {CAP_BYTES} B"
    );
}

// Every input struct is `deny_unknown_fields`, written by hand or by `tool_input!`.
#[test]
fn every_tool_refuses_an_unknown_field_and_names_the_fields_it_has() {
    for tool in catalog(&[]) {
        let (step, _) = start(&tool.name, json!({ "unknown_probe": 1 }), "probe-0001", &[]);
        let Step::Done {
            result: ToolResult::Refused(refusal),
        } = step
        else {
            panic!("{} took an unknown field", tool.name);
        };
        let mut named: Vec<&str> = refusal.message.split('`').skip(1).step_by(2).collect();
        named.sort_unstable();
        let mut declared: Vec<&str> = tool
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|properties| properties.keys().map(String::as_str).collect())
            .unwrap_or_default();
        declared.sort_unstable();
        assert!(
            refusal.message.contains("unknown field"),
            "{}: {}",
            tool.name,
            refusal.message
        );
        assert_eq!(named, declared, "{}: {}", tool.name, refusal.message);
    }
}

// Claude Code cuts server instructions past 2 KB; `ployz mcp` adds a sentence.
#[test]
fn the_instructions_fit_what_hosts_keep() {
    let bytes = INSTRUCTIONS.len();
    assert!(
        bytes <= 1_900,
        "the instructions are {bytes} B, over 1900 B"
    );
}
