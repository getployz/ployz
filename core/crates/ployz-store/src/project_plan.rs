//! Plan a project file into its Environment: only what differs from Working State,
//! removals of what the file last applied and no longer declares, and the edits made
//! since that it would overwrite.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::RpcError;
use ployz_core::config::{SavedEnvironmentIntent, SavedServiceIntent, render_variable_parts};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ts_rs::TS;

use crate::applied;
use crate::scope::{self, Environment, EnvironmentRef, EnvironmentSummary};
use crate::settings::{ServiceSetting, SettingPath};
use crate::storage::Tx;
use crate::template::{self, Naming};
use crate::{
    Actor, AddDomain, Batch, BatchCommand, Change, DeleteConfig, Edit, MissingTemplateSecret,
    RecordApplied, RemoveConfigFile, RemoveService, RemoveVolume, TemplatePlanQuery,
    TemplateSecretKind, TemplateSecretSlot, TemplateService, TemplateSpec, VolumeName,
};

/// Plan `spec`, read from a project file, into an Environment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectPlanQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub spec: Box<TemplateSpec>,
    /// Where the spec came from, such as `ployz.ts`, recorded with it on apply.
    pub source: String,
    /// Secret input keys the caller holds and seals into `secretSlots` before
    /// writing `batch`.
    #[serde(default)]
    pub secret_inputs_provided: BTreeSet<String>,
}

/// What applying a project file changes. Writing `batch` is refused once Working
/// State has moved on from the revision it was planned at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPlanView {
    pub environment: EnvironmentSummary,
    pub batch: Batch,
    pub changes: Vec<ProjectChange>,
    pub secret_slots: Vec<TemplateSecretSlot>,
    pub missing_secrets: Vec<MissingTemplateSecret>,
    pub post_batch_domains: Vec<AddDomain>,
}

impl ProjectPlanView {
    /// As [`crate::TemplatePlanView::apply_user_secrets`].
    ///
    /// # Errors
    /// Returns `invalid_argument` if a declared `UserInput` slot has no supplied value.
    pub fn apply_user_secrets(
        &mut self,
        secrets: &BTreeMap<String, String>,
    ) -> Result<(), RpcError> {
        template::seal_user_secrets(&mut self.batch, &self.secret_slots, secrets)
    }

    /// Whether applying it would change nothing but the applied record.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.post_batch_domains.is_empty()
    }
}

/// One Service, Volume or Config the plan creates, changes or removes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectChange {
    pub kind: ProjectChangeKind,
    pub node: ProjectNode,
    pub name: String,
    pub fields: Vec<ProjectField>,
    /// Removes something whose data or history goes with it.
    pub destructive: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProjectChangeKind {
    Create,
    Change,
    Remove,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProjectNode {
    Service,
    Volume,
    Config,
}

/// One field a change sets or clears.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectField {
    pub field: String,
    pub from: Option<Value>,
    pub to: Option<Value>,
    /// Someone changed it after the project file was last applied, and this
    /// overwrites their change.
    pub changed_since_applied: bool,
}

pub(crate) fn plan_query(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &ProjectPlanQuery,
) -> Result<ProjectPlanView, RpcError> {
    let environment = scope::environment(tx, who, &query.environment)?;
    let last = applied::load(tx, &environment.summary.id)?.map(|applied| applied.spec);
    plan(tx, &environment, query, last.as_ref())
}

fn template_query(
    environment: &EnvironmentRef,
    spec: &TemplateSpec,
    secret_inputs_provided: BTreeSet<String>,
) -> TemplatePlanQuery {
    TemplatePlanQuery {
        environment: environment.clone(),
        secret_inputs_provided,
        ..TemplatePlanQuery::of(spec.clone())
    }
}

/// Each Service's settings patch in `batch`, by Service name.
fn patches(batch: &Batch) -> BTreeMap<String, Map<String, Value>> {
    let mut patches = BTreeMap::new();
    for command in &batch.commands {
        let BatchCommand::Edit(edit) = command else {
            continue;
        };
        for change in &edit.changes {
            if let Change::Patch {
                path,
                value: Value::Object(settings),
            } = change
            {
                patches.insert(path.to_string(), settings.clone());
            }
        }
    }
    patches
}

fn service<'a>(working: &'a SavedEnvironmentIntent, name: &str) -> Option<&'a SavedServiceIntent> {
    working.services.iter().find(|service| service.slug == name)
}

fn change<'a>(
    changes: &'a mut Vec<ProjectChange>,
    kind: ProjectChangeKind,
    node: ProjectNode,
    name: &str,
) -> &'a mut ProjectChange {
    let at = changes
        .iter()
        .position(|change| change.node == node && change.name == name)
        .unwrap_or_else(|| {
            changes.push(ProjectChange {
                kind,
                node,
                name: name.to_owned(),
                fields: Vec::new(),
                destructive: kind == ProjectChangeKind::Remove,
            });
            changes.len().saturating_sub(1)
        });
    changes
        .get_mut(at)
        .expect("a change was just found or pushed")
}

fn is_secret(value: &Value) -> bool {
    let value = value
        .as_object()
        .and_then(|object| object.get("value"))
        .filter(|_| value.get("exported").is_some())
        .unwrap_or(value);
    value
        .as_object()
        .is_some_and(|object| object.contains_key("secret"))
}

fn plan(
    tx: &mut dyn Tx,
    environment: &Environment,
    query: &ProjectPlanQuery,
    last: Option<&TemplateSpec>,
) -> Result<ProjectPlanView, RpcError> {
    let planned = template::plan_named(
        &query.spec,
        environment,
        &template_query(
            &query.environment,
            &query.spec,
            query.secret_inputs_provided.clone(),
        ),
        Naming::AsDeclared,
    )?;
    let last_patches = last
        .and_then(|spec| {
            template::plan_named(
                spec,
                environment,
                &template_query(&query.environment, spec, BTreeSet::new()),
                Naming::AsDeclared,
            )
            .ok()
        })
        .map(|plan| patches(&plan.batch));
    let working = &environment.working;
    let names = environment.shown_names();
    let env_ref = planned.batch.environment.clone();
    let patches = patches(&planned.batch);

    let mut changes: Vec<ProjectChange> = Vec::new();
    let mut commands: Vec<BatchCommand> = Vec::new();
    let mut images: BTreeMap<String, String> = BTreeMap::new();
    let mut mounts: BTreeMap<String, Map<String, Value>> = BTreeMap::new();

    for command in planned.batch.commands {
        match command {
            BatchCommand::CreateService(create) => {
                if service(working, create.name.as_str()).is_some() {
                    if let Some(image) = create.image {
                        images.insert(create.name.to_string(), image);
                    }
                } else {
                    change(
                        &mut changes,
                        ProjectChangeKind::Create,
                        ProjectNode::Service,
                        create.name.as_str(),
                    );
                    commands.push(BatchCommand::CreateService(create));
                }
            }
            BatchCommand::CreateVolume(create) => {
                let Some(volume) = working
                    .volumes
                    .iter()
                    .find(|volume| volume.name == create.name.as_str())
                else {
                    change(
                        &mut changes,
                        ProjectChangeKind::Create,
                        ProjectNode::Volume,
                        create.name.as_str(),
                    );
                    commands.push(BatchCommand::CreateVolume(create));
                    continue;
                };
                for mount in create.mounts {
                    let mounted = service(working, mount.service.as_str()).and_then(|service| {
                        service.volume_attachments.iter().find(|attachment| {
                            working.volume_of(attachment).map(|v| &v.resource_id)
                                == Some(&volume.resource_id)
                        })
                    });
                    if mounted.is_some_and(|attachment| attachment.mount_path == mount.path) {
                        continue;
                    }
                    mounts
                        .entry(mount.service.to_string())
                        .or_default()
                        .insert(volume.name.clone(), json!(mount.path));
                }
            }
            BatchCommand::CreateConfig(create) => {
                if !working
                    .configs
                    .iter()
                    .any(|config| config.name == create.name)
                {
                    change(
                        &mut changes,
                        ProjectChangeKind::Create,
                        ProjectNode::Config,
                        create.name.as_str(),
                    );
                    commands.push(BatchCommand::CreateConfig(create));
                }
            }
            BatchCommand::PutConfigFile(put) => {
                let existing = working
                    .configs
                    .iter()
                    .find(|config| config.name == put.config);
                if let Some(config) = existing {
                    let current = config.files.get(&put.file);
                    let from = current.map(|file| render_variable_parts(&file.content, &names));
                    let same = current.is_some_and(|file| {
                        from.as_deref() == Some(put.content.as_str())
                            && put.mode.is_none_or(|mode| mode == file.mode)
                            && put.uid.is_none_or(|uid| uid == file.uid)
                            && put.gid.is_none_or(|gid| gid == file.gid)
                    });
                    if same {
                        continue;
                    }
                    change(
                        &mut changes,
                        ProjectChangeKind::Change,
                        ProjectNode::Config,
                        put.config.as_str(),
                    )
                    .fields
                    .push(ProjectField {
                        field: format!("files.{}", put.file),
                        from: from.map(Value::String),
                        to: Some(Value::String(put.content.clone())),
                        changed_since_applied: false,
                    });
                }
                commands.push(BatchCommand::PutConfigFile(put));
            }
            BatchCommand::AttachConfig(attach) => {
                let config = working
                    .configs
                    .iter()
                    .find(|config| config.name == attach.config);
                let mounted = config.and_then(|config| {
                    service(working, attach.service.as_str())?
                        .config_attachments
                        .iter()
                        .find(|attachment| attachment.config_resource_id == config.resource_id)
                });
                if mounted.is_some_and(|attachment| attachment.mount_dir.to_string() == attach.dir)
                {
                    continue;
                }
                if config.is_some() {
                    change(
                        &mut changes,
                        ProjectChangeKind::Change,
                        ProjectNode::Config,
                        attach.config.as_str(),
                    )
                    .fields
                    .push(ProjectField {
                        field: format!("mounts.{}", attach.service),
                        from: mounted.map(|attachment| json!(attachment.mount_dir.to_string())),
                        to: Some(json!(attach.dir)),
                        changed_since_applied: false,
                    });
                }
                commands.push(BatchCommand::AttachConfig(attach));
            }
            BatchCommand::AddDomain(add) => {
                let existing = service(working, add.service.as_str());
                if existing.is_some_and(|service| !service.config.managed_hostnames.is_empty()) {
                    continue;
                }
                if existing.is_some() {
                    change(
                        &mut changes,
                        ProjectChangeKind::Change,
                        ProjectNode::Service,
                        add.service.as_str(),
                    )
                    .fields
                    .push(ProjectField {
                        field: "domain".to_owned(),
                        from: None,
                        to: Some(json!("generated")),
                        changed_since_applied: false,
                    });
                }
                commands.push(BatchCommand::AddDomain(add));
            }
            BatchCommand::Edit(_) => {}
            other @ (BatchCommand::StageMove(_)
            | BatchCommand::RestoreVolume(_)
            | BatchCommand::RemoveConfigFile(_)
            | BatchCommand::RenameConfig(_)
            | BatchCommand::DeleteConfig(_)
            | BatchCommand::DetachConfig(_)
            | BatchCommand::Discard(_)
            | BatchCommand::RemoveService(_)
            | BatchCommand::RemoveVolume(_)
            | BatchCommand::RecordApplied(_)) => commands.push(other),
        }
    }

    let mut edit = Vec::new();
    for declared in &query.spec.services {
        let name = declared.key.as_str();
        let path = SettingPath::parse(name)?;
        let mut patch = patches.get(name).cloned().unwrap_or_default();
        if let Some(mounts) = mounts.remove(name) {
            patch.insert("mounts".to_owned(), Value::Object(mounts));
        }
        let Some(existing) = service(working, name) else {
            if !patch.is_empty() {
                edit.push(Change::Patch {
                    path,
                    value: Value::Object(patch),
                });
            }
            continue;
        };
        if let Some(image) = images.remove(name) {
            patch.insert("image".to_owned(), json!(image));
        }
        let (patch, fields) = existing_service(
            tx,
            environment,
            existing,
            declared,
            patch,
            last_patches.as_ref().and_then(|last| last.get(name)),
            last.and_then(|last| last.services.iter().find(|s| s.key == name)),
        )?;
        edit.extend(patch);
        if !fields.is_empty() {
            change(
                &mut changes,
                ProjectChangeKind::Change,
                ProjectNode::Service,
                name,
            )
            .fields
            .extend(fields);
        }
    }

    let held = |service_name: &str, key: &str| {
        service(working, service_name)
            .is_some_and(|service| service.variables.iter().any(|variable| variable.key == key))
    };
    let secret_slots: Vec<TemplateSecretSlot> = planned
        .secret_slots
        .into_iter()
        .filter(|slot| !held(slot.service_name.as_str(), &slot.env_key))
        .collect();
    for slot in &secret_slots {
        if matches!(slot.kind, TemplateSecretKind::UserInput { .. })
            && service(working, slot.service_name.as_str()).is_some()
        {
            change(
                &mut changes,
                ProjectChangeKind::Change,
                ProjectNode::Service,
                slot.service_name.as_str(),
            )
            .fields
            .push(ProjectField {
                field: format!("env.{}", slot.env_key),
                from: None,
                to: Some(json!({ "secret": true })),
                changed_since_applied: false,
            });
        }
    }
    let missing_secrets = planned
        .missing_secrets
        .into_iter()
        .filter(|missing| !held(missing.service_name.as_str(), &missing.env_key))
        .collect();
    let post_batch_domains = planned
        .post_batch_domains
        .into_iter()
        .filter(|add| {
            let Some(hostname) = &add.hostname else {
                return true;
            };
            !service(working, add.service.as_str()).is_some_and(|service| {
                service
                    .config
                    .routes
                    .iter()
                    .any(|route| route.hostname == hostname.as_str())
            })
        })
        .collect();

    if !edit.is_empty() {
        commands.push(BatchCommand::Edit(Edit {
            environment: env_ref.clone(),
            expect: None,
            changes: edit,
        }));
    }

    if let Some(last) = last {
        removals(
            last,
            &query.spec,
            environment,
            &env_ref,
            &mut commands,
            &mut changes,
        )?;
    }

    commands.push(BatchCommand::RecordApplied(RecordApplied {
        environment: env_ref.clone(),
        spec: query.spec.clone(),
        source: query.source.clone(),
    }));

    Ok(ProjectPlanView {
        environment: environment.summary.clone(),
        batch: Batch {
            environment: env_ref,
            commands,
            expect: Some(environment.summary.revision),
        },
        changes,
        secret_slots,
        missing_secrets,
        post_batch_domains,
    })
}

/// What `declared` changes on `existing`: `patch` cut to what differs from its
/// settings, and an unset for each setting or variable the file last applied and no
/// longer declares.
fn existing_service(
    tx: &mut dyn Tx,
    environment: &Environment,
    existing: &SavedServiceIntent,
    declared: &TemplateService,
    patch: Map<String, Value>,
    last_patch: Option<&Map<String, Value>>,
    last_service: Option<&TemplateService>,
) -> Result<(Vec<Change>, Vec<ProjectField>), RpcError> {
    let working = &environment.working;
    let name = declared.key.as_str();
    let path = SettingPath::parse(name)?;
    let current = crate::settings::query::values(tx, environment, existing)?;
    let policy = crate::policy::load(tx, &environment.summary.id, &existing.id)?;
    let as_read = |key: &str, to: &Value| {
        let setting = ServiceSetting::parse(key).ok()?;
        let mut config = existing.config.clone();
        setting
            .set(&mut config, to.clone(), &crate::Trusted::default())
            .ok()?;
        Some(setting.read(working, &config, &policy))
    };
    let current_env = current.get("env").and_then(Value::as_object);
    let last_read = |key: &str| {
        let last = last_patch?.get(key)?;
        Some(as_read(key, last).unwrap_or_else(|| last.clone()))
    };
    let last_env = last_patch
        .and_then(|patch| patch.get("env"))
        .and_then(Value::as_object);
    let overwrites =
        |from: Option<&Value>, last: Option<&Value>| last_patch.is_some() && from != last;
    let declared_keys: BTreeSet<String> = patch.keys().cloned().collect();
    let mut fields = Vec::new();
    let mut kept = Map::new();
    let mut edit = Vec::new();
    for (key, to) in patch {
        if key == "env" {
            let Value::Object(variables) = to else {
                continue;
            };
            let mut env = Map::new();
            for (variable, to) in variables {
                let from = current_env.and_then(|env| env.get(&variable));
                if from.is_some() && is_secret(&to) || from == Some(&to) {
                    continue;
                }
                fields.push(ProjectField {
                    field: format!("env.{variable}"),
                    from: from.cloned(),
                    to: Some(if is_secret(&to) {
                        json!({ "secret": true })
                    } else {
                        to.clone()
                    }),
                    changed_since_applied: overwrites(
                        from,
                        last_env.and_then(|env| env.get(&variable)),
                    ),
                });
                env.insert(variable, to);
            }
            if !env.is_empty() {
                kept.insert(key, Value::Object(env));
            }
            continue;
        }
        if key == "mounts" {
            let Value::Object(wanted) = &to else { continue };
            for (volume, path) in wanted {
                fields.push(ProjectField {
                    field: format!("mounts.{volume}"),
                    from: current
                        .get("mounts")
                        .and_then(|mounts| mounts.get(volume))
                        .cloned(),
                    to: Some(path.clone()),
                    changed_since_applied: false,
                });
            }
            kept.insert(key, to);
            continue;
        }
        let from = current.get(&key);
        if from == Some(&to) || from.is_some() && as_read(&key, &to).as_ref() == from {
            continue;
        }
        fields.push(ProjectField {
            field: key.clone(),
            from: from.cloned(),
            to: Some(to.clone()),
            changed_since_applied: overwrites(from, last_read(&key).as_ref()),
        });
        kept.insert(key, to);
    }
    if !kept.is_empty() {
        edit.push(Change::Patch {
            path,
            value: Value::Object(kept),
        });
    }

    if let Some(last_service) = last_service {
        for key in last_patch.into_iter().flat_map(Map::keys) {
            if matches!(key.as_str(), "env" | "mounts" | "configs" | "image")
                || declared_keys.contains(key.as_str())
            {
                continue;
            }
            let Some(from) = current.get(key) else {
                continue;
            };
            let Ok(setting) = ServiceSetting::parse(key) else {
                continue;
            };
            if setting.spec().unset.is_none() {
                continue;
            }
            fields.push(ProjectField {
                field: key.clone(),
                from: Some(from.clone()),
                to: None,
                changed_since_applied: overwrites(Some(from), last_read(key).as_ref()),
            });
            edit.push(Change::Unset {
                path: SettingPath::parse(&format!("{name}.{key}"))?,
            });
        }
        for variable in last_service.env.keys() {
            if declared.env.contains_key(variable) {
                continue;
            }
            let Some(from) = current_env.and_then(|env| env.get(variable)) else {
                continue;
            };
            fields.push(ProjectField {
                field: format!("env.{variable}"),
                from: Some(from.clone()),
                to: None,
                changed_since_applied: overwrites(
                    Some(from),
                    last_env.and_then(|env| env.get(variable)),
                ),
            });
            edit.push(Change::Unset {
                path: SettingPath::parse(&format!("{name}.env.{variable}"))?,
            });
        }
    }
    Ok((edit, fields))
}

/// Remove what `last` declared, `spec` no longer does, and the Environment still has.
fn removals(
    last: &TemplateSpec,
    spec: &TemplateSpec,
    environment: &Environment,
    env_ref: &EnvironmentRef,
    commands: &mut Vec<BatchCommand>,
    changes: &mut Vec<ProjectChange>,
) -> Result<(), RpcError> {
    let working = &environment.working;
    let names = environment.shown_names();
    for gone in &last.services {
        if spec.services.iter().any(|s| s.key == gone.key) {
            continue;
        }
        let Some(existing) = service(working, &gone.key) else {
            continue;
        };
        change(
            changes,
            ProjectChangeKind::Remove,
            ProjectNode::Service,
            &gone.key,
        );
        commands.push(BatchCommand::RemoveService(RemoveService {
            environment: env_ref.clone(),
            service: ployz_core::ServiceName::parse(existing.slug.clone())
                .map_err(|_| crate::error::internal("a saved Service name parses"))?,
        }));
    }
    for gone in &last.volumes {
        if spec.volumes.iter().any(|v| v.key == gone.key)
            || !working.volumes.iter().any(|v| v.name == gone.key)
        {
            continue;
        }
        change(
            changes,
            ProjectChangeKind::Remove,
            ProjectNode::Volume,
            &gone.key,
        );
        commands.push(BatchCommand::RemoveVolume(RemoveVolume {
            environment: env_ref.clone(),
            volume: VolumeName::parse(gone.key.clone())?,
        }));
    }
    for gone in &last.configs {
        let Some(config) = working.configs.iter().find(|c| c.name.as_str() == gone.key) else {
            continue;
        };
        let Some(kept) = spec.configs.iter().find(|c| c.key == gone.key) else {
            change(
                changes,
                ProjectChangeKind::Remove,
                ProjectNode::Config,
                &gone.key,
            );
            commands.push(BatchCommand::DeleteConfig(DeleteConfig {
                environment: env_ref.clone(),
                config: config.name.clone(),
            }));
            continue;
        };
        for file in &gone.files {
            if kept.files.iter().any(|f| f.name == file.name) {
                continue;
            }
            let Some(current) = config.files.get(&file.name) else {
                continue;
            };
            change(
                changes,
                ProjectChangeKind::Change,
                ProjectNode::Config,
                &gone.key,
            )
            .fields
            .push(ProjectField {
                field: format!("files.{}", file.name),
                from: Some(json!(render_variable_parts(&current.content, &names))),
                to: None,
                changed_since_applied: false,
            });
            commands.push(BatchCommand::RemoveConfigFile(RemoveConfigFile {
                environment: env_ref.clone(),
                config: config.name.clone(),
                file: file.name.clone(),
            }));
        }
    }
    Ok(())
}
