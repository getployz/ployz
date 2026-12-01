//! The registry's skills and prompts as MCP serves them: skills through the Skills
//! extension, each file read through `resources/read`, and prompts as slash commands.

use std::collections::BTreeMap;

use ployz_agent_tools::guide::{self, PROMPTS, SKILLS};
use rmcp::ErrorData as McpError;
use rmcp::model::{
    GetPromptRequestParams, GetPromptResult, GetSkillResult, Prompt, PromptArgument, PromptMessage,
    ReadResourceResult, Resource, ResourceContents, Role, Skill, SkillFrontmatter, SkillResource,
    SkillResources,
};

const MARKDOWN: &str = "text/markdown";

fn entry(skill: &guide::Skill) -> Skill {
    let uri = skill.uri();
    Skill::new(
        &uri,
        SkillFrontmatter::new(skill.name, skill.description()),
        SkillResources::Files(vec![SkillResource::from_bytes(&uri, skill.text.as_bytes())]),
    )
}

pub(super) fn skills() -> Vec<Skill> {
    SKILLS.iter().map(entry).collect()
}

pub(super) fn skill(uri: &str) -> Result<GetSkillResult, McpError> {
    SKILLS
        .iter()
        .find(|skill| skill.uri() == uri)
        .map(|skill| GetSkillResult::new(entry(skill)))
        .ok_or_else(|| McpError::invalid_params(format!("no skill at {uri}"), None))
}

/// Each `SKILL.md`, so a host without the Skills extension can still read one.
pub(super) fn resources() -> Vec<Resource> {
    SKILLS
        .iter()
        .map(|skill| {
            Resource::new(skill.uri(), skill.name)
                .with_description(skill.description())
                .with_mime_type(MARKDOWN)
                .with_size(skill.text.len() as u64)
        })
        .collect()
}

pub(super) fn read(uri: &str) -> Result<ReadResourceResult, McpError> {
    SKILLS
        .iter()
        .find(|skill| skill.uri() == uri)
        .map(|skill| {
            ReadResourceResult::new(vec![
                ResourceContents::text(skill.text, uri).with_mime_type(MARKDOWN),
            ])
        })
        .ok_or_else(|| McpError::resource_not_found(format!("no resource at {uri}"), None))
}

pub(super) fn prompts() -> Vec<Prompt> {
    PROMPTS
        .iter()
        .map(|prompt| {
            let arguments = prompt
                .arguments
                .iter()
                .map(|argument| {
                    PromptArgument::new(argument.name)
                        .with_description(argument.description)
                        .with_required(false)
                })
                .collect();
            Prompt::new(prompt.name, Some(prompt.description), Some(arguments))
                .with_title(prompt.title)
        })
        .collect()
}

pub(super) fn prompt(request: GetPromptRequestParams) -> Result<GetPromptResult, McpError> {
    let Some(prompt) = guide::prompt(&request.name) else {
        let unknown = format!("no prompt named {}", request.name);
        return Err(McpError::invalid_params(unknown, None));
    };
    let arguments = request
        .arguments
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(name, value)| Some((name, value.as_str()?.to_owned())))
        .collect::<BTreeMap<_, _>>();
    let message = PromptMessage::new_text(Role::User, prompt.message(&arguments));
    Ok(GetPromptResult::new(vec![message]).with_description(prompt.description))
}
