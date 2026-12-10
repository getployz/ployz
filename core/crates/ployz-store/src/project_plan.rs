use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::{
    SavedConfigFile, SavedEnvironmentIntent, SavedServiceIntent, SavedVolumeIntent,
    render_variable_parts,
};
use ployz_core::{ConfigFileName, RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ts_rs::TS;

use crate::applied::{self, Applied, Owned};
use crate::error;
use crate::id::Principal;
use crate::scope::{self, Environment, EnvironmentRef, EnvironmentSummary};
use crate::settings::{ServiceSetting, SettingPath};
use crate::storage::Tx;
use crate::template::{self, Naming};
use crate::{
    Actor, AddDomain, Batch, BatchCommand, Change, CreateVolume, DeleteConfig, Edit,
    MissingTemplateSecret, PutConfigFile, RecordApplied, RemoveConfigFile, RemoveService,
    RemoveVolume, TemplateConfig, TemplatePlanQuery, TemplateSecretKind, TemplateSecretSlot,
    TemplateService, TemplateSpec, TemplateVolume, Trusted, VolumeName,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectPlanQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub spec: Box<TemplateSpec>,
    /// Where the spec came from, such as `ployz.ts`, recorded with it on apply.
    pub source: String,
    /// The commit the file was read at, recorded with it on apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit: Option<String>,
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectField {
    pub field: String,
    pub from: Option<Value>,
    pub to: Option<Value>,
    pub changed_since_applied: bool,
}

pub(crate) fn plan_query(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &ProjectPlanQuery,
) -> Result<ProjectPlanView, RpcError> {
    let environment = scope::environment(tx, who, &query.environment)?;
    let last = applied::load(tx, &environment.summary.id)?;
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

#[derive(Default)]
struct Desired {
    patches: BTreeMap<String, Map<String, Value>>,
    files: BTreeMap<(String, String), PutConfigFile>,
    domains: BTreeMap<String, AddDomain>,
}

impl Desired {
    fn of(batch: &Batch) -> Self {
        let mut desired = Self::default();
        for command in &batch.commands {
            if let BatchCommand::CreateService(create) = command
                && let Some(image) = &create.image
            {
                desired
                    .patch(create.name.as_str())
                    .insert("image".to_owned(), json!(image));
            }
            if let BatchCommand::CreateVolume(create) = command {
                for mount in &create.mounts {
                    desired
                        .entries(mount.service.as_str(), "mounts")
                        .insert(create.name.to_string(), json!(mount.path));
                }
            }
            if let BatchCommand::AttachConfig(attach) = command {
                desired
                    .entries(attach.service.as_str(), "configs")
                    .insert(attach.config.to_string(), json!(attach.dir));
            }
            if let BatchCommand::AddDomain(add) = command {
                desired.domains.insert(add.service.to_string(), add.clone());
            }
            if let BatchCommand::PutConfigFile(put) = command {
                desired
                    .files
                    .insert((put.config.to_string(), put.file.to_string()), put.clone());
            }
            if let BatchCommand::Edit(edit) = command {
                for change in &edit.changes {
                    if let Change::Patch {
                        path,
                        value: Value::Object(settings),
                    } = change
                    {
                        desired.patch(&path.to_string()).extend(settings.clone());
                    }
                }
            }
        }
        desired
    }

    fn patch(&mut self, service: &str) -> &mut Map<String, Value> {
        self.patches.entry(service.to_owned()).or_default()
    }

    fn entries(&mut self, service: &str, key: &str) -> &mut Map<String, Value> {
        let entry = self
            .patch(service)
            .entry(key.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        entry.as_object_mut().expect("an object was just put there")
    }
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

fn unwrapped(value: &Value) -> &Value {
    match value.as_object() {
        Some(object) if object.contains_key("exported") => object.get("value").unwrap_or(value),
        _ => value,
    }
}

fn is_exported(value: &Value) -> bool {
    value.get("exported") == Some(&Value::Bool(true))
}

static NOTHING_OWNED: Owned = Owned {
    services: BTreeMap::new(),
    volumes: BTreeMap::new(),
    configs: BTreeMap::new(),
};

fn domain_drifted(existing: &SavedServiceIntent, last: Option<&AddDomain>) -> bool {
    let Some(last) = last else {
        return false;
    };
    existing
        .config
        .managed_hostnames
        .first()
        .is_none_or(|managed| {
            last.port.is_some_and(|port| port != managed.target_port)
                || last
                    .login
                    .as_ref()
                    .is_some_and(|login| *login != managed.login)
        })
}

fn owns_service(last: Option<&Applied>, existing: &SavedServiceIntent) -> bool {
    last.is_some_and(|applied| {
        applied.owned.services.get(&existing.slug) == Some(&existing.lineage_id)
    })
}

fn holds_sealed(value: &Value) -> bool {
    *unwrapped(value) == json!({ "secret": true })
}

fn is_secret(value: &Value) -> bool {
    unwrapped(value)
        .as_object()
        .is_some_and(|object| object.contains_key("secret"))
}

fn variable_ignoring_case<'a>(
    env: Option<&'a Map<String, Value>>,
    key: &str,
) -> Option<(&'a String, &'a Value)> {
    env?.iter()
        .find(|(stored, _)| stored.eq_ignore_ascii_case(key))
}

fn holds_secret(
    working: &SavedEnvironmentIntent,
    names: &BTreeMap<String, String>,
    service_name: &str,
    key: &str,
) -> bool {
    service(working, service_name).is_some_and(|service| {
        service.variables.iter().any(|variable| {
            variable.key.eq_ignore_ascii_case(key)
                && holds_sealed(&crate::variables::shown(variable, names))
        })
    })
}

fn same_file(
    file: &SavedConfigFile,
    put: &PutConfigFile,
    names: &BTreeMap<String, String>,
) -> bool {
    render_variable_parts(&file.content, names) == put.content
        && put.mode.is_none_or(|mode| mode == file.mode)
        && put.uid.is_none_or(|uid| uid == file.uid)
        && put.gid.is_none_or(|gid| gid == file.gid)
}

fn refuse_volume_change(
    declared: Option<&TemplateVolume>,
    planned: &CreateVolume,
    volume: &SavedVolumeIntent,
) -> Result<(), RpcError> {
    if declared.is_some_and(|declared| declared.size_gb.is_some())
        && planned.storage != volume.storage
    {
        return Err(error::invalid(
            format!(
                "Volume {} isn't the size the project file says. Resize it with `ployz volume set --size`, or change the file to match.",
                volume.name
            ),
            json!({ "volume": volume.name }),
        ));
    }
    if planned.shared_writes != volume.shared_writes {
        return Err(error::invalid(
            format!(
                "Volume {} doesn't have the shared writes the project file says. Change it in the dashboard, or change the file to match.",
                volume.name
            ),
            json!({ "volume": volume.name }),
        ));
    }
    Ok(())
}

fn plan(
    tx: &mut dyn Tx,
    environment: &Environment,
    query: &ProjectPlanQuery,
    last: Option<&Applied>,
) -> Result<ProjectPlanView, RpcError> {
    let planned = template::plan_named(
        &query.spec,
        environment,
        &template_query(
            &query.environment,
            &query.spec,
            query.secret_inputs_provided.clone(),
        ),
        Naming::InPlace,
    )?;
    let last_desired = last
        .map(|applied| {
            template::plan_named(
                &applied.spec,
                environment,
                &template_query(&query.environment, &applied.spec, BTreeSet::new()),
                Naming::InPlace,
            )
        })
        .transpose()?
        .map(|plan| Desired::of(&plan.batch))
        .unwrap_or_default();
    let want = Desired::of(&planned.batch);
    let working = &environment.working;
    let names = environment.shown_names();
    let env_ref = planned.batch.environment.clone();

    let mut changes: Vec<ProjectChange> = Vec::new();
    let mut commands: Vec<BatchCommand> = Vec::new();

    for command in planned.batch.commands {
        match command {
            BatchCommand::CreateService(create) => {
                if service(working, create.name.as_str()).is_none() {
                    change(
                        &mut changes,
                        ProjectChangeKind::Create,
                        ProjectNode::Service,
                        create.name.as_str(),
                    );
                    commands.push(BatchCommand::CreateService(create));
                }
            }
            BatchCommand::CreateVolume(mut create) => {
                match working
                    .volumes
                    .iter()
                    .find(|volume| volume.name == create.name.as_str())
                {
                    Some(volume) => refuse_volume_change(
                        query
                            .spec
                            .volumes
                            .iter()
                            .find(|declared| declared.key == volume.name),
                        &create,
                        volume,
                    )?,
                    None => {
                        change(
                            &mut changes,
                            ProjectChangeKind::Create,
                            ProjectNode::Volume,
                            create.name.as_str(),
                        );
                        create.mounts.clear();
                        commands.push(BatchCommand::CreateVolume(create));
                    }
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
                if let Some(config) = working
                    .configs
                    .iter()
                    .find(|config| config.name == put.config)
                {
                    let current = config.files.get(&put.file);
                    if current.is_some_and(|file| same_file(file, &put, &names)) {
                        continue;
                    }
                    let owned = last.is_some_and(|applied| {
                        applied.owned.configs.get(put.config.as_str())
                            == Some(&config.resource_lineage_id)
                    });
                    let last_file = last_desired
                        .files
                        .get(&(put.config.to_string(), put.file.to_string()));
                    let changed_since_applied = owned
                        && match (current, last_file) {
                            (Some(file), Some(last_file)) => !same_file(file, last_file, &names),
                            (None, Some(_)) | (Some(_), None) => true,
                            (None, None) => false,
                        };
                    change(
                        &mut changes,
                        ProjectChangeKind::Change,
                        ProjectNode::Config,
                        put.config.as_str(),
                    )
                    .fields
                    .push(ProjectField {
                        field: format!("files.{}", put.file),
                        from: current
                            .map(|file| json!(render_variable_parts(&file.content, &names))),
                        to: Some(json!(put.content)),
                        changed_since_applied,
                    });
                }
                commands.push(BatchCommand::PutConfigFile(put));
            }
            BatchCommand::AddDomain(add) => {
                let Some(existing) = service(working, add.service.as_str()) else {
                    commands.push(BatchCommand::AddDomain(add));
                    continue;
                };
                let differs = existing
                    .config
                    .managed_hostnames
                    .first()
                    .is_none_or(|managed| {
                        add.port.is_some_and(|port| port != managed.target_port)
                            || add
                                .login
                                .as_ref()
                                .is_some_and(|login| *login != managed.login)
                    });
                if differs {
                    change(
                        &mut changes,
                        ProjectChangeKind::Change,
                        ProjectNode::Service,
                        add.service.as_str(),
                    )
                    .fields
                    .push(ProjectField {
                        field: "domain".to_owned(),
                        from: existing
                            .config
                            .managed_hostnames
                            .first()
                            .map(|managed| json!({ "port": managed.target_port })),
                        to: Some(json!({ "port": add.port.flatten() })),
                        changed_since_applied: owns_service(last, existing)
                            && domain_drifted(
                                existing,
                                last_desired.domains.get(add.service.as_str()),
                            ),
                    });
                    commands.push(BatchCommand::AddDomain(add));
                }
            }
            BatchCommand::AttachConfig(_) | BatchCommand::Edit(_) => {}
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

    let mut unsets = Vec::new();
    let mut patches = Vec::new();
    for declared in &query.spec.services {
        let name = declared.key.as_str();
        let path = SettingPath::parse(name)?;
        let mut patch = want.patches.get(name).cloned().unwrap_or_default();
        let Some(existing) = service(working, name) else {
            patch.remove("image");
            if !patch.is_empty() {
                patches.push(Change::Patch {
                    path,
                    value: Value::Object(patch),
                });
            }
            continue;
        };
        let owned = owns_service(last, existing);
        let last_service = last.filter(|_| owned).and_then(|applied| {
            applied
                .spec
                .services
                .iter()
                .find(|service| service.key == name)
        });
        let diff = ServiceDiff {
            environment,
            existing,
            declared,
            dropped_volumes: &query.spec.volumes,
            dropped_configs: &query.spec.configs,
            last_patch: last_service.and_then(|_| last_desired.patches.get(name)),
            last_service,
            owned: last.map_or(&NOTHING_OWNED, |applied| &applied.owned),
        }
        .run(tx, patch)?;
        unsets.extend(diff.unsets);
        if !diff.patch.is_empty() {
            patches.push(Change::Patch {
                path,
                value: Value::Object(diff.patch),
            });
        }
        if !diff.fields.is_empty() {
            change(
                &mut changes,
                ProjectChangeKind::Change,
                ProjectNode::Service,
                name,
            )
            .fields
            .extend(diff.fields);
        }
    }

    let secret_slots: Vec<TemplateSecretSlot> = planned
        .secret_slots
        .into_iter()
        .filter(|slot| !holds_secret(working, &names, slot.service_name.as_str(), &slot.env_key))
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
        .filter(|missing| {
            !holds_secret(
                working,
                &names,
                missing.service_name.as_str(),
                &missing.env_key,
            )
        })
        .collect();
    let post_batch_domains = planned
        .post_batch_domains
        .into_iter()
        .filter(|add| {
            let Some(hostname) = &add.hostname else {
                return true;
            };
            let route = service(working, add.service.as_str()).and_then(|service| {
                service
                    .config
                    .routes
                    .iter()
                    .find(|route| route.hostname == hostname.as_str())
            });
            route.is_none_or(|route| add.port.is_some_and(|port| port != route.target_port))
        })
        .collect();

    let mut removed = Removed::default();
    if let Some(last) = last {
        removed = removals(
            last,
            &last_desired,
            &query.spec,
            environment,
            &env_ref,
            &mut changes,
        )?;
    }
    let mut batch = removed.before;
    batch.extend(commands);
    if !unsets.is_empty() || !patches.is_empty() {
        unsets.extend(patches);
        batch.push(BatchCommand::Edit(Edit {
            environment: env_ref.clone(),
            expect: None,
            changes: unsets,
        }));
    }
    batch.extend(removed.after);
    batch.push(BatchCommand::RecordApplied(RecordApplied {
        environment: env_ref.clone(),
        spec: query.spec.clone(),
        source: query.source.clone(),
        commit: query.commit.clone(),
        serial: last.map(|applied| applied.serial),
    }));

    Ok(ProjectPlanView {
        environment: environment.summary.clone(),
        batch: Batch {
            environment: env_ref,
            commands: batch,
            expect: Some(environment.summary.revision),
        },
        changes,
        secret_slots,
        missing_secrets,
        post_batch_domains,
    })
}

struct ServiceDiff<'a> {
    environment: &'a Environment,
    existing: &'a SavedServiceIntent,
    declared: &'a TemplateService,
    dropped_volumes: &'a [TemplateVolume],
    dropped_configs: &'a [TemplateConfig],
    last_patch: Option<&'a Map<String, Value>>,
    last_service: Option<&'a TemplateService>,
    owned: &'a Owned,
}

struct ServiceChanges {
    unsets: Vec<Change>,
    patch: Map<String, Value>,
    fields: Vec<ProjectField>,
}

impl ServiceDiff<'_> {
    fn run(&self, tx: &mut dyn Tx, patch: Map<String, Value>) -> Result<ServiceChanges, RpcError> {
        let environment = self.environment;
        let existing = self.existing;
        let name = self.declared.key.as_str();
        let current = crate::settings::query::values(tx, environment, existing)?;
        let policy = crate::policy::load(tx, &environment.summary.id, &existing.id)?;
        let as_read = |key: &str, value: &Value| {
            let setting = ServiceSetting::parse(key).ok()?;
            let mut config = existing.config.clone();
            setting
                .set(&mut config, value.clone(), &Trusted::default())
                .ok()?;
            Some(setting.read(&environment.working, &config, &policy))
        };
        let last_patch = self.last_patch;
        let last_read = |key: &str| {
            let last = last_patch?.get(key)?;
            Some(as_read(key, last).unwrap_or_else(|| last.clone()))
        };
        let overwrites =
            |from: Option<&Value>, last: Option<&Value>| last_patch.is_some() && from != last;
        let current_env = current.get("env").and_then(Value::as_object);
        let last_env = last_patch
            .and_then(|patch| patch.get("env"))
            .and_then(Value::as_object);

        let mut out = ServiceChanges {
            unsets: Vec::new(),
            patch: Map::new(),
            fields: Vec::new(),
        };
        for (key, to) in &patch {
            if key == "env" {
                let Some(variables) = to.as_object() else {
                    continue;
                };
                let mut env = Map::new();
                for (key, to) in variables {
                    let from = variable_ignoring_case(current_env, key).map(|(_, value)| value);
                    if is_secret(to) && from.is_some_and(holds_sealed) {
                        continue;
                    }
                    let to = if from.is_some_and(is_exported) && !is_exported(to) && !is_secret(to)
                    {
                        json!({ "value": unwrapped(to), "exported": false })
                    } else {
                        to.clone()
                    };
                    if from == Some(&to) {
                        continue;
                    }
                    out.fields.push(ProjectField {
                        field: format!("env.{key}"),
                        from: from.cloned(),
                        to: Some(if is_secret(&to) {
                            json!({ "secret": true })
                        } else {
                            to.clone()
                        }),
                        changed_since_applied: overwrites(
                            from,
                            variable_ignoring_case(last_env, key).map(|(_, value)| value),
                        ),
                    });
                    env.insert(key.clone(), to);
                }
                if !env.is_empty() {
                    out.patch.insert(key.clone(), Value::Object(env));
                }
                continue;
            }
            if key == "mounts" || key == "configs" {
                let Some(entries) = to.as_object() else {
                    continue;
                };
                let currently = current.get(key).and_then(Value::as_object);
                let lastly = last_patch
                    .and_then(|patch| patch.get(key))
                    .and_then(Value::as_object);
                let mut kept = Map::new();
                for (node, to) in entries {
                    let from = currently.and_then(|entries| entries.get(node));
                    if from == Some(to) {
                        continue;
                    }
                    out.fields.push(ProjectField {
                        field: format!("{key}.{node}"),
                        from: from.cloned(),
                        to: Some(to.clone()),
                        changed_since_applied: overwrites(
                            from,
                            lastly.and_then(|entries| entries.get(node)),
                        ),
                    });
                    kept.insert(node.clone(), to.clone());
                }
                if !kept.is_empty() {
                    out.patch.insert(key.clone(), Value::Object(kept));
                }
                continue;
            }
            let from = current.get(key);
            if from == Some(to) || from.is_some() && as_read(key, to).as_ref() == from {
                continue;
            }
            out.fields.push(ProjectField {
                field: key.clone(),
                from: from.cloned(),
                to: Some(to.clone()),
                changed_since_applied: overwrites(from, last_read(key).as_ref()),
            });
            out.patch.insert(key.clone(), to.clone());
        }

        let (Some(last_patch), Some(last_service)) = (last_patch, self.last_service) else {
            return Ok(out);
        };
        let mut unset = |field: String,
                         from: &Value,
                         last: Option<&Value>,
                         path: String|
         -> Result<(), RpcError> {
            out.fields.push(ProjectField {
                field,
                from: Some(from.clone()),
                to: None,
                changed_since_applied: last != Some(from),
            });
            out.unsets.push(Change::Unset {
                path: SettingPath::parse(&path)?,
            });
            Ok(())
        };
        for (key, last) in last_patch {
            if patch.contains_key(key)
                || matches!(key.as_str(), "env" | "image" | "mounts" | "configs")
            {
                continue;
            }
            let Some(from) = current.get(key) else {
                continue;
            };
            let Ok(setting) = ServiceSetting::parse(key) else {
                continue;
            };
            if setting.unset(&mut existing.config.clone()).is_err() {
                if std::mem::discriminant(&self.declared.source)
                    != std::mem::discriminant(&last_service.source)
                {
                    continue;
                }
                return Err(error::invalid(
                    format!(
                        "The project file no longer sets {key} on {name}, and it has no default to go back to. Set it in the file."
                    ),
                    json!({ "service": name, "setting": key }),
                ));
            }
            let last = as_read(key, last).unwrap_or_else(|| last.clone());
            unset(key.clone(), from, Some(&last), format!("{name}.{key}"))?;
        }
        for key in last_service.env.keys() {
            if self
                .declared
                .env
                .keys()
                .any(|declared| declared.eq_ignore_ascii_case(key))
            {
                continue;
            }
            let Some((stored, from)) = variable_ignoring_case(current_env, key) else {
                continue;
            };
            let last = variable_ignoring_case(last_env, key).map(|(_, value)| value);
            let last = if holds_sealed(from) { Some(from) } else { last };
            unset(
                format!("env.{stored}"),
                from,
                last,
                format!("{name}.env.{stored}"),
            )?;
        }
        for (key, kept) in [
            (
                "mounts",
                self.dropped_volumes
                    .iter()
                    .map(|volume| volume.key.as_str())
                    .collect::<BTreeSet<_>>(),
            ),
            (
                "configs",
                self.dropped_configs
                    .iter()
                    .map(|config| config.key.as_str())
                    .collect::<BTreeSet<_>>(),
            ),
        ] {
            let wanted = patch.get(key).and_then(Value::as_object);
            let currently = current.get(key).and_then(Value::as_object);
            for (node, last) in last_patch
                .get(key)
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                if !kept.contains(node.as_str())
                    || wanted.is_some_and(|wanted| wanted.contains_key(node))
                {
                    continue;
                }
                let Some(from) = currently.and_then(|entries| entries.get(node)) else {
                    continue;
                };
                let working = &environment.working;
                let (lineage, owned) = if key == "mounts" {
                    (
                        working
                            .volumes
                            .iter()
                            .find(|volume| volume.name == *node)
                            .map(|volume| &volume.resource_lineage_id),
                        self.owned.volumes.get(node),
                    )
                } else {
                    (
                        working
                            .configs
                            .iter()
                            .find(|config| config.name.as_str() == node)
                            .map(|config| &config.resource_lineage_id),
                        self.owned.configs.get(node),
                    )
                };
                if from != last || lineage.is_none() || lineage != owned {
                    continue;
                }
                unset(
                    format!("{key}.{node}"),
                    from,
                    Some(last),
                    format!("{name}.{key}.{node}"),
                )?;
            }
        }
        Ok(out)
    }
}

#[derive(Default)]
struct Removed {
    before: Vec<BatchCommand>,
    after: Vec<BatchCommand>,
}

fn removals(
    last: &Applied,
    last_desired: &Desired,
    spec: &TemplateSpec,
    environment: &Environment,
    env_ref: &EnvironmentRef,
    changes: &mut Vec<ProjectChange>,
) -> Result<Removed, RpcError> {
    let working = &environment.working;
    let names = environment.shown_names();
    let mut removed = Removed::default();
    for gone in &last.spec.services {
        if spec.services.iter().any(|s| s.key == gone.key) {
            continue;
        }
        let Some(existing) = service(working, &gone.key) else {
            continue;
        };
        if last.owned.services.get(&gone.key) != Some(&existing.lineage_id) {
            continue;
        }
        change(
            changes,
            ProjectChangeKind::Remove,
            ProjectNode::Service,
            &gone.key,
        );
        removed
            .after
            .push(BatchCommand::RemoveService(RemoveService {
                environment: env_ref.clone(),
                service: ServiceName::parse(existing.slug.clone())
                    .map_err(|_| error::internal("a saved Service name parses"))?,
            }));
    }
    for gone in &last.spec.volumes {
        if spec.volumes.iter().any(|v| v.key == gone.key) {
            continue;
        }
        let Some(volume) = working.volumes.iter().find(|v| v.name == gone.key) else {
            continue;
        };
        if last.owned.volumes.get(&gone.key) != Some(&volume.resource_lineage_id) {
            continue;
        }
        change(
            changes,
            ProjectChangeKind::Remove,
            ProjectNode::Volume,
            &gone.key,
        );
        removed
            .before
            .push(BatchCommand::RemoveVolume(RemoveVolume {
                environment: env_ref.clone(),
                volume: VolumeName::parse(gone.key.clone())?,
            }));
    }
    for gone in &last.spec.configs {
        let Some(config) = working.configs.iter().find(|c| c.name.as_str() == gone.key) else {
            continue;
        };
        if last.owned.configs.get(&gone.key) != Some(&config.resource_lineage_id) {
            continue;
        }
        let kept = spec.configs.iter().find(|c| c.key == gone.key);
        let declared = |file: &ConfigFileName| gone.files.iter().any(|f| f.name == *file);
        if kept.is_none() && config.files.keys().all(declared) {
            let fields = config
                .files
                .iter()
                .map(|(file, current)| {
                    let last_file = last_desired
                        .files
                        .get(&(gone.key.clone(), file.to_string()));
                    ProjectField {
                        field: format!("files.{file}"),
                        from: Some(json!(render_variable_parts(&current.content, &names))),
                        to: None,
                        changed_since_applied: last_file
                            .is_none_or(|last_file| !same_file(current, last_file, &names)),
                    }
                })
                .collect::<Vec<_>>();
            change(
                changes,
                ProjectChangeKind::Remove,
                ProjectNode::Config,
                &gone.key,
            )
            .fields
            .extend(fields);
            removed
                .before
                .push(BatchCommand::DeleteConfig(DeleteConfig {
                    environment: env_ref.clone(),
                    config: config.name.clone(),
                }));
            continue;
        }
        for file in &gone.files {
            if kept.is_some_and(|kept| kept.files.iter().any(|f| f.name == file.name)) {
                continue;
            }
            let Some(current) = config.files.get(&file.name) else {
                continue;
            };
            let last_file = last_desired
                .files
                .get(&(gone.key.clone(), file.name.to_string()));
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
                changed_since_applied: last_file
                    .is_none_or(|last_file| !same_file(current, last_file, &names)),
            });
            removed
                .before
                .push(BatchCommand::RemoveConfigFile(RemoveConfigFile {
                    environment: env_ref.clone(),
                    config: config.name.clone(),
                    file: file.name.clone(),
                }));
        }
    }
    Ok(removed)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppliedQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AppliedView {
    pub environment: EnvironmentSummary,
    pub applied: Option<AppliedSummary>,
    /// What the last apply set on each Service it still owns, shaped as `get`'s values.
    pub sets: BTreeMap<String, Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AppliedSummary {
    pub source: String,
    pub commit: Option<String>,
    pub by: Option<Principal>,
    /// Seconds since the Unix epoch.
    pub at: i64,
}

pub(crate) fn applied_query(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &AppliedQuery,
) -> Result<AppliedView, RpcError> {
    let environment = scope::environment(tx, who, &query.environment)?;
    let Some(applied) = applied::load(tx, &environment.summary.id)? else {
        return Ok(AppliedView {
            environment: environment.summary,
            applied: None,
            sets: BTreeMap::new(),
        });
    };
    let planned = template::plan_named(
        &applied.spec,
        &environment,
        &template_query(&query.environment, &applied.spec, BTreeSet::new()),
        Naming::InPlace,
    )?;
    let working = &environment.working;
    let sets = Desired::of(&planned.batch)
        .patches
        .into_iter()
        .filter(|(name, _)| {
            service(working, name).is_some_and(|existing| owns_service(Some(&applied), existing))
        })
        .map(|(name, mut patch)| {
            if let Some(Value::Object(env)) = patch.get_mut("env") {
                for value in env.values_mut() {
                    if is_secret(value) {
                        *value = json!({ "secret": true });
                    }
                }
            }
            (name, patch)
        })
        .collect();
    Ok(AppliedView {
        environment: environment.summary,
        applied: Some(AppliedSummary {
            source: applied.source,
            commit: applied.commit,
            by: applied.by,
            at: applied.at,
        }),
        sets,
    })
}
