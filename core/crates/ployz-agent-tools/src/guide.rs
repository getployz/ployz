//! What a host offers beside the tools: skills a model loads when the work calls for
//! them, and prompts a person runs as slash commands.

use std::collections::BTreeMap;

use serde::Serialize;

/// One skill: a `SKILL.md` whose frontmatter names it and says when to use it.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Skill {
    pub name: &'static str,
    pub text: &'static str,
}

/// In URI order, as Cloud's MCP SDK lists them.
pub const SKILLS: &[Skill] = &[
    Skill {
        name: "ployz-debug",
        text: include_str!("../skills/ployz-debug/SKILL.md"),
    },
    Skill {
        name: "ployz",
        text: include_str!("../skills/ployz/SKILL.md"),
    },
];

impl Skill {
    #[must_use]
    pub fn uri(&self) -> String {
        format!("skill://{}/SKILL.md", self.name)
    }

    #[must_use]
    pub fn description(&self) -> &'static str {
        self.frontmatter("description").unwrap_or_default()
    }

    fn frontmatter(&self, key: &str) -> Option<&'static str> {
        let mut lines = self.text.lines();
        if lines.next() != Some("---") {
            return None;
        }
        lines
            .take_while(|line| *line != "---")
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(": "))
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Prompt {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub arguments: &'static [PromptArgument],
    #[serde(skip)]
    message: fn(&Given<'_>) -> String,
}

/// Every argument is optional: a prompt run with none asks about where the agent works.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct PromptArgument {
    pub name: &'static str,
    pub description: &'static str,
}

const PROJECT: PromptArgument = PromptArgument {
    name: "project",
    description: "The Project, e.g. shop.",
};
const ENVIRONMENT: PromptArgument = PromptArgument {
    name: "environment",
    description: "The Environment, e.g. production. Leave out for the Project's default.",
};
const SERVICE: PromptArgument = PromptArgument {
    name: "service",
    description: "The Service that looks down, e.g. web.",
};

pub const PROMPTS: &[Prompt] = &[
    Prompt {
        name: "deploy",
        title: "Deploy",
        description: "Review what is staged, deploy it and follow the Deployment to its end.",
        arguments: &[PROJECT, ENVIRONMENT],
        message: |given| {
            format!(
                "Deploy {} with Ployz.\n\n\
                 1. Call `review`, and show me what will change and what it destroys. If nothing is staged, say so and stop.\n\
                 2. Call `deploy` with the review's `version`. If it waits on me, give me the link and wait until I say I've approved it.\n\
                 3. Follow the Deployment until it ends: make the call in `next` when the result has it, otherwise call `deployment_show` with the Deployment number it gives. Never read the latest Deployment instead. Tell me how it went, or that you couldn't tell.",
                given.place()
            )
        },
    },
    Prompt {
        name: "why-is-it-down",
        title: "Why is it down?",
        description: "Find out why a Service is down from its status, Deployments, logs and metrics, without changing anything.",
        arguments: &[SERVICE, PROJECT, ENVIRONMENT],
        message: |given| {
            let subject = given.get("service").map_or_else(
                || format!("My app in {}", given.place()),
                |service| format!("Service `{service}` in {}", given.place()),
            );
            format!(
                "{subject} looks down. Find out why with Ployz before changing anything.\n\n\
                 1. Read `service_status`, then the latest Deployment with `deployment_show`.\n\
                 2. Read `service_logs` and `service_metrics` from around when it started failing.\n\
                 3. Name each Server that didn't answer. Its missing rows tell you nothing.\n\
                 4. Tell me the cause, the evidence and the fix. Don't restart, redeploy or change settings until I say so."
            )
        },
    },
];

#[must_use]
pub fn prompt(name: &str) -> Option<&'static Prompt> {
    PROMPTS.iter().find(|prompt| prompt.name == name)
}

impl Prompt {
    /// What the prompt puts to the agent. An argument it doesn't take, or an empty one, is
    /// left out.
    #[must_use]
    pub fn message(&self, arguments: &BTreeMap<String, String>) -> String {
        (self.message)(&Given(arguments))
    }
}

struct Given<'a>(&'a BTreeMap<String, String>);

impl Given<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    fn place(&self) -> String {
        match (self.get("project"), self.get("environment")) {
            (Some(project), Some(environment)) => {
                format!("Environment `{environment}` of Project `{project}`")
            }
            (Some(project), None) => format!("Project `{project}`'s default Environment"),
            (None, Some(environment)) => format!("Environment `{environment}`"),
            (None, None) => "the Environment we're working in".to_owned(),
        }
    }
}

#[cfg(test)]
#[path = "guide_tests.rs"]
mod guide_tests;
