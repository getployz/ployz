//! Browse and install application templates from the online catalog.

use std::collections::{BTreeMap, BTreeSet};

use ployz_store::{TemplateDomainChoice, TemplateInputKind, TemplateKind, TemplatePlanQuery};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::ToolId;
use super::input::tool_input;
use super::machine::{Cx, Effect, Stop, Tool};
use super::refusal::Refusal;

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Template,
    Database,
}

impl From<Kind> for TemplateKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Template => Self::Template,
            Kind::Database => Self::Database,
        }
    }
}

tool_input! {
    pub(crate) struct TemplateList {
        /// Omit for both.
        #[serde(default)]
        kind: Option<Kind>,
        /// Optional category filter, e.g. `productivity`.
        #[serde(default)]
        #[schemars(length(min = 1), example = &"productivity")]
        category: Option<String>,
    }
}

impl Tool for TemplateList {
    const NAME: &'static str = "template_list";
    const STATUS: ToolId = ToolId::TemplateList;
    const TITLE: &'static str = "List templates";
    const DESCRIPTION: &'static str = "List the application and database templates in the catalog.";
    const EFFECT: Effect = Effect::Read;
    const OPEN_WORLD: bool = true;

    fn example() -> Value {
        json!({})
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let index = cx.catalog_index()?;
        let templates: Vec<Value> = index
            .templates
            .iter()
            .filter(|spec| {
                self.kind
                    .is_none_or(|kind| spec.kind == TemplateKind::from(kind))
                    && self
                        .category
                        .as_deref()
                        .is_none_or(|cat| spec.category.eq_ignore_ascii_case(cat))
            })
            .map(|spec| {
                let mut listed = json!({
                    "id": spec.id,
                    "name": spec.name,
                    "kind": spec.kind,
                    "category": spec.category,
                    "app_version": spec.app_version,
                    "description": spec.description,
                });
                if let Some(fields) = listed.as_object_mut()
                    && !spec.variants.is_empty()
                {
                    let variants = spec
                        .variants
                        .iter()
                        .map(|variant| {
                            json!({
                                "id": variant.id,
                                "name": variant.name,
                                "description": variant.description,
                            })
                        })
                        .collect();
                    fields.insert("variants".to_owned(), variants);
                }
                listed
            })
            .collect();
        if let Some(cat) = self.category.as_deref()
            && templates.is_empty()
        {
            let categories: Vec<&str> = index
                .templates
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
        /// Variant, e.g. `queue`; omit for the default.
        #[serde(default)]
        #[schemars(length(min = 1))]
        variant: Option<String>,
    }
}

impl Tool for TemplateShow {
    const NAME: &'static str = "template_show";
    const STATUS: ToolId = ToolId::TemplateShow;
    const TITLE: &'static str = "Show a template";
    const DESCRIPTION: &'static str = "Show a template's services, volumes, routes, and inputs.";
    const EFFECT: Effect = Effect::Read;
    const OPEN_WORLD: bool = true;

    fn example() -> Value {
        json!({ "template": "n8n" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let spec = cx.catalog_spec(&self.template, self.variant.as_deref())?;
        Ok(json!({ "template": spec }))
    }
}

tool_input! {
    pub(crate) struct TemplateInstall {
        /// Template ID, e.g. `n8n` or `postgres`.
        #[schemars(length(min = 1), example = &"n8n")]
        template: String,
        /// Variant, e.g. `queue`; omit for the default.
        #[serde(default)]
        #[schemars(length(min = 1))]
        variant: Option<String>,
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
    const OPEN_WORLD: bool = true;

    fn example() -> Value {
        json!({ "template": "n8n" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let spec = cx.catalog_spec(&self.template, self.variant.as_deref())?;
        let variant = spec.variant.clone();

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
            spec: Box::new(spec),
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

        let mut answer = json!({
            "at": planned.environment.to_string(),
            "template": self.template,
            "variant": variant,
            "services": planned.services,
            "volumes": planned.volumes,
            "configs": planned.configs,
            "missing_secrets": missing_secrets,
            "staged": true,
        });
        if planned
            .missing_secrets
            .iter()
            .any(|missing| missing.required)
            && let Some(answer) = answer.as_object_mut()
        {
            answer.insert("next".to_owned(), json!(
                "The person sets each required secret when they deploy: Ployz Cloud's Deploy and the deploy approval ask for it. A deploy is refused until it is set."
            ));
        }
        Ok(answer)
    }
}
