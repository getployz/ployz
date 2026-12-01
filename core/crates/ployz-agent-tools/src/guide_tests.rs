use std::collections::BTreeMap;

use super::{PROMPTS, SKILLS, prompt};
use crate::ToolId;

const TOOL_NOUNS: &[&str] = &[
    "project",
    "environment",
    "service",
    "domain",
    "volume",
    "config",
    "deployment",
    "server",
    "region",
    "github",
];

fn named_tools(text: &str) -> Vec<&str> {
    let parts = text.split('`').collect::<Vec<_>>();
    parts
        .iter()
        .zip(parts.iter().skip(1))
        .step_by(2)
        .filter(|(before, word)| {
            let called = before.to_ascii_lowercase().ends_with("call ");
            let prefixed = word.split_once('_').is_some_and(|(noun, rest)| {
                TOOL_NOUNS.contains(&noun)
                    && !rest.is_empty()
                    && rest.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
            });
            called || prefixed
        })
        .map(|(_, word)| *word)
        .collect()
}

#[test]
fn every_tool_a_skill_or_prompt_names_is_in_the_catalog() {
    let all = BTreeMap::from([
        ("project".to_owned(), "shop".to_owned()),
        ("environment".to_owned(), "production".to_owned()),
        ("service".to_owned(), "web".to_owned()),
    ]);
    let rendered = PROMPTS
        .iter()
        .map(|each| each.message(&all))
        .collect::<Vec<_>>();
    let texts = SKILLS
        .iter()
        .map(|skill| skill.text)
        .chain(rendered.iter().map(String::as_str));
    let mut unknown = Vec::new();
    let mut found = 0;
    for text in texts {
        for name in named_tools(text) {
            found += 1;
            if !ToolId::ALL.iter().any(|id| id.name() == name) {
                unknown.push(name);
            }
        }
    }
    assert!(found > 10, "the scan found {found} tool names");
    assert!(unknown.is_empty(), "no tool named {unknown:?}");
}

/// Hosts reject a skill whose frontmatter `name` isn't its folder's, or that has no description.
#[test]
fn each_skill_s_frontmatter_names_it_and_says_when_to_use_it() {
    for skill in SKILLS {
        assert_eq!(
            skill.frontmatter("name"),
            Some(skill.name),
            "{}",
            skill.uri()
        );
        let description = skill.description();
        assert!(!description.is_empty(), "{}", skill.uri());
        assert!(
            !description.contains(": ") && !description.contains(" #"),
            "{} needs a plain YAML scalar: {description}",
            skill.uri()
        );
        assert!(description.len() <= 1024, "{}", skill.uri());
    }
}

#[test]
fn a_prompt_carries_the_place_it_was_given() {
    let place = BTreeMap::from([
        ("project".to_owned(), "shop".to_owned()),
        ("environment".to_owned(), "staging".to_owned()),
        ("service".to_owned(), "api".to_owned()),
    ]);
    for each in PROMPTS {
        let text = each.message(&place);
        for argument in each.arguments {
            let value = place
                .get(argument.name)
                .expect("the test gives every argument");
            assert!(text.contains(value.as_str()), "{}: {text}", each.name);
        }
        let blank = BTreeMap::from([("project".to_owned(), "  ".to_owned())]);
        let text = each.message(&blank);
        assert!(!text.contains("``"), "{}: {text}", each.name);
    }
    assert!(prompt("kubectl").is_none());
}
