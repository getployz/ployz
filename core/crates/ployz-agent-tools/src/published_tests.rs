use ployz_core::{RpcError, RpcErrorCode};
use serde_json::json;

use super::*;
use crate::{Ask, HeldOn, Place, StoreAt, Write, resume, start};

const PLACE: Place = Place {
    project: None,
    environment: None,
    store: StoreAt::Local,
};

fn command(writes: bool) -> PublishedCommand {
    PublishedCommand {
        name: "org_member_role".to_owned(),
        title: None,
        about: "Change a member's role.".to_owned(),
        input: json!({ "type": "object", "properties": { "role": {}, "credential": {} } }),
        output: json!({ "type": "object" }),
        writes,
        asks: false,
        removes: false,
        idempotent: true,
        open_world: false,
    }
}

#[test]
fn a_published_write_runs_once_as_the_call_s_one_write_and_answers_cloud_s_output() {
    let commands = [command(true)];
    let (step, state) = start(
        "org_member_role",
        json!({ "role": "admin" }),
        &PLACE,
        "call-1",
        &commands,
    );
    let Step::Write { write } = step else {
        panic!("a write: {step:?}");
    };
    let Write::Command(run) = *write else {
        panic!("a published run: {write:?}");
    };
    assert_eq!(run.key, RequestKey::effective(None, "call-1"));
    assert_eq!(run.input, json!({ "role": "admin" }));
    let (step, _) = resume(state, vec![Ok(json!({ "role": "admin" }))]);
    assert_eq!(
        step,
        Step::Done {
            result: ToolResult::Ok(json!({ "role": "admin" }))
        }
    );
}

#[test]
fn a_published_read_is_asked_not_written() {
    let commands = [command(false)];
    let (step, _) = start("org_member_role", json!({}), &PLACE, "call-1", &commands);
    assert!(
        matches!(&step, Step::Read { asks } if matches!(asks.as_slice(), [Ask::Command(_)])),
        "{step:?}"
    );
}

#[test]
fn a_published_command_s_refusal_never_repeats_a_secret_s_text() {
    let commands = [command(true)];
    let input = json!({ "role": 7, "credential": { "secret": "SENTINEL-3473-do-not-echo" } });
    let (_, state) = start("org_member_role", input, &PLACE, "call-1", &commands);
    let error = RpcError::invalid_argument("This input does not fit".to_owned())
        .with_details(json!({ "field": "role", "writes": "none" }));
    let (step, _) = resume(state, vec![Err(error)]);
    let refused = serde_json::to_value(&step).unwrap_or_default();
    assert!(!refused.to_string().contains("SENTINEL-3473"), "{refused}");
    assert!(
        refused.pointer("/result/refusal/retry").is_none(),
        "{refused}"
    );
    assert_eq!(
        refused.pointer("/result/refusal/field"),
        Some(&json!("role")),
        "{refused}"
    );
}

#[test]
fn a_published_command_waiting_on_a_proposal_is_held_and_never_retried() {
    let commands = [command(true)];
    let (_, state) = start(
        "org_member_role",
        json!({ "role": "admin" }),
        &PLACE,
        "call-1",
        &commands,
    );
    let url = "https://ployz.dev/cloud/acme/approve/p-1";
    let error = RpcError::new(
        RpcErrorCode::Conflict,
        format!("Waiting for approval at {url}."),
    )
    .with_details(
        json!({ "proposal_id": "p-1", "status": "presented", "url": url, "writes": "none" }),
    );
    let (step, _) = resume(state, vec![Err(error)]);
    let Step::Done {
        result: ToolResult::Held(held),
    } = step
    else {
        panic!("held: {step:?}");
    };
    assert_eq!(
        held.on,
        HeldOn::Proposal {
            proposal_id: "p-1".to_owned(),
            url: url.to_owned()
        }
    );
    assert!(held.fallback.retry.is_same(), "{held:?}");
}
