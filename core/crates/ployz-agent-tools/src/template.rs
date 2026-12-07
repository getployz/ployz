//! Browse and install application templates from the embedded catalog.

use std::collections::{BTreeMap, BTreeSet};

use ployz_store::{TemplateDomainChoice, TemplateInputKind, TemplatePlanQuery};
use serde_json::{Value, json};

use super::ToolId;
use super::input::tool_input;
use super::machine::{Cx, Effect, Stop, Tool};
use super::refusal::{Call, Refusal};

fn unknown_template(name: &str) -> Refusal {
    let names: Vec<&str> = ployz_store::template_catalog()
        .iter()
        .filter_map(|t| t.id.as_deref())
        .collect();
    let closest = ployz_store::did_you_mean(name, names.iter().copied());
    Refusal::not_found(format!("No template `{name}`"))
        .with_did_you_mean(closest)
        .with_valid(names)
        .with_next(Call::to(ToolId::TemplateList, json!({})))
}

tool_input! {
    pub(crate) struct TemplateList {
        /// Optional category filter, e.g. `database`.
        #[serde(default)]
        #[schemars(length(min = 1), example = &"database")]
        category: Option<String>,
    }
}

impl Tool for TemplateList {
    const NAME: &'static str = "template_list";
    const STATUS: ToolId = ToolId::TemplateList;
    const TITLE: &'static str = "List templates";
    const DESCRIPTION: &'static str = "List embedded application and database templates.";
    const EFFECT: Effect = Effect::Read;
    const OPEN_WORLD: bool = false;

    fn example() -> Value {
        json!({})
    }

    fn plan(self, _cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let templates: Vec<Value> = ployz_store::template_catalog()
            .iter()
            .filter(|spec| {
                self.category
                    .as_deref()
                    .is_none_or(|cat| spec.category.eq_ignore_ascii_case(cat))
            })
            .map(|spec| {
                json!({
                    "id": spec.id,
                    "name": spec.name,
                    "category": spec.category,
                    "app_version": spec.app_version,
                    "description": spec.description,
                    "services": spec.services.iter().map(|s| &s.key).collect::<Vec<_>>(),
                    "inputs": spec.inputs.iter().map(|i| json!({
                        "key": i.key,
                        "kind": i.kind,
                        "required": i.required,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        if let Some(cat) = self.category.as_deref()
            && templates.is_empty()
        {
            let categories: Vec<&str> = ployz_store::template_catalog()
                .iter()
                .map(|spec| spec.category.as_str())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            return Ok(json!({
                "templates": templates,
                "note": format!(
                    "No templates in category `{cat}`. Available categories: {}.",
                    categories.join(", ")
                ),
            }));
        }
        Ok(json!({ "templates": templates }))
    }
}

tool_input! {
    pub(crate) struct TemplateShow {
        /// Template ID, e.g. `n8n` or `postgres`.
        #[schemars(length(min = 1), example = &"n8n")]
        template: String,
    }
}

impl Tool for TemplateShow {
    const NAME: &'static str = "template_show";
    const STATUS: ToolId = ToolId::TemplateShow;
    const TITLE: &'static str = "Show a template";
    const DESCRIPTION: &'static str = "Show a template's services, volumes, routes, and inputs.";
    const EFFECT: Effect = Effect::Read;
    const OPEN_WORLD: bool = false;

    fn example() -> Value {
        json!({ "template": "n8n" })
    }

    fn plan(self, _cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let Some(spec) = ployz_store::find_template(&self.template) else {
            return Err(unknown_template(&self.template).into());
        };
        Ok(json!({ "template": spec }))
    }
}

tool_input! {
    pub(crate) struct TemplateInstall {
        /// Template ID, e.g. `n8n` or `postgres`.
        #[schemars(length(min = 1), example = &"n8n")]
        template: String,
        /// Optional prefix for staged Service, Volume, and Config names.
        #[serde(default)]
        #[schemars(length(min = 1), example = &"my-n8n")]
        name: Option<String>,
        /// Non-secret template inputs by key.
        #[serde(default)]
        inputs: BTreeMap<String, Value>,
        /// Per-member domain overrides: `generated` or `none`.
        #[serde(default)]
        domains: BTreeMap<String, String>,
        @revision,
        @place(named),
    }
}

impl Tool for TemplateInstall {
    const NAME: &'static str = "template_install";
    const STATUS: ToolId = ToolId::ServiceShow;
    const TITLE: &'static str = "Install a template";
    const DESCRIPTION: &'static str =
        "Stage a template's Services, Volumes, Configs, and generated domains in one batch.";
    const EFFECT: Effect = Effect::Change { idempotent: false };
    const OPEN_WORLD: bool = false;

    fn example() -> Value {
        json!({ "template": "n8n" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let Some(spec) = ployz_store::find_template(&self.template) else {
            return Err(unknown_template(&self.template).into());
        };

        for input in &spec.inputs {
            if input.kind == TemplateInputKind::Secret && self.inputs.contains_key(&input.key) {
                return Err(Refusal::invalid(
                    format!(
                        "Secret input `{}` cannot be passed in tool arguments; omit it so the member can set it locally with ployz set",
                        input.key
                    ),
                    "inputs",
                )
                .into());
            }
        }

        let scope = cx.scope(&self);
        let mut domains = BTreeMap::new();
        for (member, choice) in self.domains {
            let parsed = match choice.as_str() {
                "generated" => TemplateDomainChoice::Generated,
                "none" => TemplateDomainChoice::None,
                _ => {
                    return Err(Refusal::invalid(
                        format!(
                            "domains.{member}: use `generated` or `none` here, and attach custom hostnames afterwards with domain_set"
                        ),
                        "domains",
                    )
                    .into());
                }
            };
            domains.insert(member, parsed);
        }

        let planned = cx.one(&TemplatePlanQuery {
            environment: scope.clone(),
            template_id: Some(self.template.clone()),
            spec: None,
            name: self.name,
            inputs: self.inputs,
            secret_inputs_provided: BTreeSet::new(),
            domains,
        })?;

        cx.batch(&scope, self.expect_revision, planned.batch.commands)?;

        let missing_secrets: Vec<Value> = planned
            .missing_secrets
            .iter()
            .map(|missing| {
                json!({
                    "service": missing.service_name,
                    "key": missing.env_key,
                    "input": missing.input_key,
                    "required": missing.required,
                    "command": format!(
                        "ployz set {}.env.{} --secret",
                        missing.service_name, missing.env_key
                    ),
                })
            })
            .collect();

        Ok(json!({
            "at": planned.environment.to_string(),
            "template": self.template,
            "services": planned.services,
            "volumes": planned.volumes,
            "configs": planned.configs,
            "missing_secrets": missing_secrets,
            "staged": true,
        }))
    }
}
