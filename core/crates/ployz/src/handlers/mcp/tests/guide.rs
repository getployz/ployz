use sha2::{Digest, Sha256};

use super::*;

async fn asked(client: &mut Client, id: u64, method: &str, params: Value) -> Value {
    client.send(&request(id, method, params)).await;
    client.reply().await
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

/// A host verifies every file it loads against the manifest, so each file read back must
/// match the digest and size `skills/list` and `skills/get` promised.
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
#[tokio::test]
async fn a_client_loads_each_skill_and_its_file_matches_the_manifest() {
    let place = transcript("deploy", in_org()).place;
    let mut client = Client::connect(on_local(place));
    let hello = asked(
        &mut client,
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "0" },
        }),
    )
    .await;
    let capabilities = &hello["result"]["capabilities"];
    assert!(
        capabilities["extensions"]["io.modelcontextprotocol/skills"].is_object(),
        "{hello}"
    );
    assert!(capabilities["resources"].is_object(), "{hello}");
    client
        .send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await;

    let listed = asked(&mut client, 2, "skills/list", json!({})).await;
    let skills = listed["result"]["skills"].as_array().expect("skills");
    let uris = skills
        .iter()
        .map(|skill| skill["uri"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(
        uris,
        ["skill://ployz-debug/SKILL.md", "skill://ployz/SKILL.md"],
        "{listed}"
    );
    let mut id = 3;
    for skill in skills {
        let uri = skill["uri"].as_str().unwrap_or_default();
        let got = asked(&mut client, id, "skills/get", json!({ "uri": uri })).await;
        assert_eq!(&got["result"]["skill"], skill, "{got}");
        let read = asked(&mut client, id + 1, "resources/read", json!({ "uri": uri })).await;
        id += 2;
        let text = read["result"]["contents"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{uri} reads as text: {read}"));
        let [file] = skill["resources"]
            .as_array()
            .expect("a manifest")
            .as_slice()
        else {
            panic!("one file: {skill}");
        };
        assert_eq!(file["uri"], uri, "{skill}");
        assert_eq!(file["digest"], digest(text.as_bytes()), "{uri}");
        assert_eq!(file["size"], text.len(), "{uri}");
        let name = skill["frontmatter"]["name"].as_str().unwrap_or_default();
        assert!(
            text.starts_with(&format!("---\nname: {name}\n")),
            "{uri} opens with its own frontmatter: {text}"
        );
    }

    let resources = asked(&mut client, id, "resources/list", json!({})).await;
    let listed_uris = resources["result"]["resources"]
        .as_array()
        .expect("resources")
        .iter()
        .map(|resource| resource["uri"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(listed_uris, uris, "{resources}");
}

#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
#[tokio::test]
async fn an_unknown_skill_resource_or_prompt_is_an_mcp_error() {
    let place = transcript("deploy", in_org()).place;
    let mut client = Client::initialized(on_local(place), json!({})).await;
    let skill = asked(
        &mut client,
        2,
        "skills/get",
        json!({ "uri": "skill://kubectl/SKILL.md" }),
    )
    .await;
    assert_eq!(skill["error"]["code"], -32602, "{skill}");
    let read = asked(
        &mut client,
        3,
        "resources/read",
        json!({ "uri": "skill://ployz/references/missing.md" }),
    )
    .await;
    assert_eq!(read["error"]["code"], -32002, "{read}");
    let prompt = asked(&mut client, 4, "prompts/get", json!({ "name": "kubectl" })).await;
    assert_eq!(prompt["error"]["code"], -32602, "{prompt}");
}

#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
#[tokio::test]
async fn a_prompt_lists_its_arguments_and_renders_with_them() {
    let place = transcript("deploy", in_org()).place;
    let mut client = Client::initialized(on_local(place), json!({})).await;
    let listed = asked(&mut client, 2, "prompts/list", json!({})).await;
    let prompts = listed["result"]["prompts"].as_array().expect("prompts");
    let names = prompts
        .iter()
        .map(|prompt| prompt["name"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(names, ["deploy", "why-is-it-down"], "{listed}");
    let why = prompts
        .iter()
        .find(|prompt| prompt["name"] == "why-is-it-down")
        .expect("listed");
    let arguments = why["arguments"]
        .as_array()
        .expect("arguments")
        .iter()
        .map(|argument| argument["name"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert_eq!(arguments, ["service", "project", "environment"], "{why}");

    let got = asked(
        &mut client,
        3,
        "prompts/get",
        json!({
            "name": "why-is-it-down",
            "arguments": { "service": "web", "project": "shop", "environment": "staging" },
        }),
    )
    .await;
    let message = &got["result"]["messages"][0];
    assert_eq!(message["role"], "user", "{got}");
    let text = message["content"]["text"].as_str().unwrap_or_default();
    for given in ["`web`", "`shop`", "`staging`"] {
        assert!(text.contains(given), "{given} reaches the prompt: {got}");
    }
}

/// Codex keeps a server's first 512 characters of instructions as the part that must stand
/// alone, so the opening paragraph ends inside them.
#[test]
fn the_opening_paragraph_of_the_instructions_fits_in_512_characters() {
    let opening = INSTRUCTIONS.split("\n\n").next().unwrap_or_default();
    assert!(
        opening.chars().count() <= 512 && opening.len() < INSTRUCTIONS.len(),
        "{opening}"
    );
}
