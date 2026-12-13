//! An Environment's Settings as `get` shows them. Depth decides how much: the
//! whole Environment lists only Settings that differ from their default (all of
//! them with `all`); one Service lists every Setting and its `values` object; one
//! Setting lists itself. Variables list as `SERVICE.env.KEY`, secrets as
//! `{"secret": true}`: no read shows a secret.

use std::collections::BTreeMap;

use ployz_core::config::{SavedEnvironmentIntent, SavedServiceIntent};
use ployz_core::{ConfigName, Region, RpcError};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ts_rs::TS;

use crate::Actor;
use crate::id::VolumeName;
use crate::policy::{self, Policy};
use crate::scope::{self, EnvironmentRef, EnvironmentSummary};
use crate::service::query::SourceKind;
use crate::settings::{Apply, Needs, ServiceSetting, SettingPath, Target};
use crate::storage::Tx;
use crate::variables::{self, VariableKey};

/// Read an Environment's Working State, narrowed to `SERVICE`, `SERVICE.SETTING` or
/// `@environment.region`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
    /// Narrow to one Service or one Setting; omitted means every Setting.
    #[serde(default)]
    pub path: Option<SettingPath>,
    /// Include Settings at their default across the whole Environment.
    #[serde(default)]
    pub all: bool,
}

/// An Environment's Settings in Working State.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct EnvironmentView {
    /// The Environment, at the revision read.
    pub environment: EnvironmentSummary,
    /// Every Setting asked for, by Service name then Setting.
    pub settings: Vec<SettingRow>,
    /// For one Service: its Settings as one object, the shape `set --patch` takes.
    /// Settings without a value are left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Map<String, Value>>,
    /// The Environment's region, whichever Settings were asked for. `settings` lists it
    /// only when the read names `@environment.region`: a `ployz` from before regions
    /// refuses a reply that holds a path it can't parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<Region>,
    /// How many Settings a read of the whole Environment left out for being at their
    /// default; `all` lists them. Absent when none were, and from a Store from before it.
    #[serde(default, skip_serializing_if = "is_zero")]
    #[ts(optional, as = "Option<u32>")]
    pub hidden_defaults: u32,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl EnvironmentView {
    /// The region as the row a read of `@environment.region` lists; none without a region.
    #[must_use]
    pub fn region_row(&self) -> Option<SettingRow> {
        self.region
            .as_ref()
            .map(|region| SettingRow::region(Some(region)))
    }
}

/// One Setting's current Working State value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct SettingRow {
    pub path: SettingPath,
    /// Its value in Working State; `null` when it has none.
    pub value: Value,
    /// The value `unset` restores.
    pub default: Value,
    /// Whether a change to it waits for a Deploy.
    pub apply: Apply,
    /// A variable's row, which [`crate::NeverSync`] names it by.
    // ponytail: only variables, the one Setting the dashboard marks from here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub row: Option<crate::RowId>,
    /// Why its value may not act, such as push policy on a repository Ployz may not hear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

impl SettingRow {
    fn region(region: Option<&Region>) -> Self {
        Self {
            path: SettingPath::REGION,
            value: json!(region),
            default: Value::Null,
            apply: Apply::Staged,
            row: None,
            note: None,
        }
    }
}

/// Default metadata for one Service Setting, emitted once per [`crate::CanvasView`] so the client
/// can expand omitted default rows lazily for any Service without repeating them per Service.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct SettingDefault {
    pub setting: String,
    pub default: Value,
    pub apply: Apply,
    /// Service source kinds this Setting applies to; absent means every source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sources: Option<Vec<SourceKind>>,
    /// Per-source default overrides when a Setting's default depends on the Service's source kind.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<SourceKind, Value>>")]
    pub source_defaults: BTreeMap<SourceKind, Value>,
    /// True when the Setting's default is the Service's own name (`privateDns`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub default_is_service_name: bool,
}

#[derive(Clone, Copy)]
enum SettingsFilter {
    All,
    NonDefault,
    /// Hide rows at their default unless they carry a per-service `note`.
    Compact,
}

pub(crate) fn service_defaults() -> Vec<SettingDefault> {
    ServiceSetting::ALL
        .into_iter()
        .map(|setting| {
            let spec = setting.spec();
            let sources = match spec.needs {
                Needs::Any => None,
                Needs::Image => Some(vec![SourceKind::Image]),
                Needs::Built => Some(vec![
                    SourceKind::Empty,
                    SourceKind::Uploaded,
                    SourceKind::Git,
                ]),
                Needs::Git => Some(vec![SourceKind::Git]),
                Needs::Sourced => Some(vec![SourceKind::Git, SourceKind::Image]),
                Needs::ImageFrom => Some(vec![SourceKind::ImageFrom]),
            };
            let mut source_defaults = BTreeMap::new();
            if matches!(
                setting,
                ServiceSetting::Policy(crate::policy::PolicySetting::AutoDeploy)
            ) {
                source_defaults.insert(SourceKind::Image, json!(false));
            }
            SettingDefault {
                setting: spec.name.to_owned(),
                default: setting.default(None),
                apply: spec.apply,
                sources,
                source_defaults,
                default_is_service_name: matches!(setting, ServiceSetting::PrivateDns),
            }
        })
        .collect()
}

pub(crate) fn compact_environment(
    environment: &scope::Environment,
    policies: &BTreeMap<String, Policy>,
) -> Result<EnvironmentView, RpcError> {
    let mut services = environment.working.services.iter().collect::<Vec<_>>();
    services.sort_by(|a, b| a.slug.cmp(&b.slug));
    let (settings, hidden_defaults) = collect_settings(
        environment,
        &services,
        None,
        SettingsFilter::Compact,
        |service_id| Ok(policies.get(service_id).cloned().unwrap_or_default()),
    )?;
    Ok(EnvironmentView {
        region: environment.working.region.clone(),
        environment: environment.summary.clone(),
        settings,
        values: None,
        hidden_defaults,
    })
}

pub(crate) fn environment(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &EnvironmentQuery,
) -> Result<EnvironmentView, RpcError> {
    let environment = scope::environment(tx, who, &query.environment)?;
    let path = query.path.as_ref();
    let region = path.is_some_and(|path| path.environment().is_some());
    let only = path.and_then(SettingPath::target);
    let services = match path {
        Some(_) if region => Vec::new(),
        Some(path) => vec![environment.service(path.settings_of()?)?],
        None => {
            let mut services = environment.working.services.iter().collect::<Vec<_>>();
            services.sort_by(|a, b| a.slug.cmp(&b.slug));
            services
        }
    };
    let values = path
        .filter(|path| path.target().is_none())
        .and_then(|_| services.first())
        .map(|service| values(tx, &environment, service))
        .transpose()?;
    let filter = if path.is_none() && !query.all {
        SettingsFilter::NonDefault
    } else {
        SettingsFilter::All
    };
    let bulk_policies = (services.len() > 1)
        .then(|| policy::load_all(tx, &environment.summary.id))
        .transpose()?;
    let (mut settings, hidden_defaults) = collect_settings(
        &environment,
        &services,
        only,
        filter,
        |service_id| match &bulk_policies {
            Some(policies) => Ok(policies.get(service_id).cloned().unwrap_or_default()),
            None => policy::load(tx, &environment.summary.id, service_id),
        },
    )?;
    if region {
        settings.insert(0, SettingRow::region(environment.working.region.as_ref()));
    }
    Ok(EnvironmentView {
        region: environment.working.region.clone(),
        environment: environment.summary,
        settings,
        values,
        hidden_defaults,
    })
}

fn collect_settings(
    environment: &scope::Environment,
    services: &[&SavedServiceIntent],
    only: Option<&Target>,
    filter: SettingsFilter,
    mut load_policy: impl FnMut(&str) -> Result<Policy, RpcError>,
) -> Result<(Vec<SettingRow>, u32), RpcError> {
    let shown_names = environment.shown_names();
    let mut settings = Vec::new();
    let mut hidden_defaults = 0;
    for service in services {
        let name = crate::scope::service_name(service)?;
        let mut row = |target: Target, value: Value, default: Value, apply: Apply| {
            let note = match &target {
                Target::Setting(setting) => setting.note(&service.config),
                Target::Source
                | Target::Variable(_)
                | Target::Exported(_)
                | Target::Description(_)
                | Target::Mount(_)
                | Target::ConfigMount(_)
                | Target::Domains => None,
            };
            let hidden = match filter {
                SettingsFilter::All => false,
                SettingsFilter::NonDefault => value == default,
                SettingsFilter::Compact => value == default && note.is_none(),
            };
            if hidden {
                hidden_defaults += 1;
            } else if only.is_none_or(|only| only.matches_ignoring_case(&target)) {
                let row = match &target {
                    Target::Variable(key) => Some(crate::branch::row_id(
                        &service.lineage_id,
                        &format!("variables.{key}"),
                    )?),
                    Target::Setting(_)
                    | Target::Source
                    | Target::Domains
                    | Target::Exported(_)
                    | Target::Description(_)
                    | Target::Mount(_)
                    | Target::ConfigMount(_) => None,
                };
                settings.push(SettingRow {
                    path: SettingPath::at(&name, target),
                    value,
                    default,
                    apply,
                    row,
                    note,
                });
            }
            Ok::<_, RpcError>(())
        };
        let policy = load_policy(&service.id)?;
        for setting in ServiceSetting::ALL {
            if !setting.applies(&service.config) {
                continue;
            }
            row(
                Target::Setting(setting),
                setting.read(&environment.working, &service.config, &policy),
                match (setting, &service.config.source) {
                    (
                        ServiceSetting::Policy(crate::policy::PolicySetting::AutoDeploy),
                        ployz_core::config::ServiceSource::Image { .. },
                    ) => serde_json::json!(false),
                    _ => setting.default(Some(&name)),
                },
                setting.apply(),
            )?;
        }
        if let Some(Target::Variable(key) | Target::Exported(key) | Target::Description(key)) = only
        {
            variables::find(service, key)?;
        }
        for variable in variables::sorted(service) {
            let key =
                VariableKey::parse(&variable.key).map_err(|_| crate::error::corrupt("variable"))?;
            row(
                Target::Variable(key.clone()),
                variables::shown(&variable.value, &shown_names),
                Value::Null,
                Apply::Staged,
            )?;
            if matches!(only, Some(Target::Description(_))) {
                row(
                    Target::Description(key.clone()),
                    json!(variable.description),
                    Value::Null,
                    Apply::Staged,
                )?;
            }
            row(
                Target::Exported(key),
                Value::Bool(variable.exported),
                Value::Bool(false),
                Apply::Staged,
            )?;
        }
        if let Some(Target::Mount(volume)) = only {
            environment.volume(volume)?;
        }
        for (volume, path) in mounts(service, &environment.working) {
            let volume = VolumeName::parse(volume).map_err(|_| crate::error::corrupt("Volume"))?;
            row(
                Target::Mount(volume),
                Value::String(path),
                Value::Null,
                Apply::Staged,
            )?;
        }
        let selected_config = match only {
            Some(Target::ConfigMount(config)) => Some(config.resolve([&environment.working])?),
            _ => None,
        };
        for (config, dir) in config_mounts(service, &environment.working) {
            let target = match (only, selected_config) {
                (Some(target), Some(selected)) if selected.name == config => target.clone(),
                _ => Target::ConfigMount(config.into()),
            };
            row(target, Value::String(dir), Value::Null, Apply::Staged)?;
        }
    }
    Ok((settings, hidden_defaults))
}

/// A Service's Settings as one object, the shape `set --patch` takes. Settings
/// without a value are left out.
pub(crate) fn values(
    tx: &mut dyn Tx,
    environment: &scope::Environment,
    service: &SavedServiceIntent,
) -> Result<Map<String, Value>, RpcError> {
    let policy = policy::load(tx, &environment.summary.id, &service.id)?;
    let intent = &environment.working;
    let mut values: Map<String, Value> = ServiceSetting::ALL
        .into_iter()
        .filter(|setting| setting.applies(&service.config))
        .map(|setting| {
            (
                setting.name().to_owned(),
                setting.read(intent, &service.config, &policy),
            )
        })
        .filter(|(_, value)| !value.is_null())
        .collect();
    let env = variables::patch_values(service, &environment.shown_names());
    if !env.is_empty() {
        values.insert("env".to_owned(), Value::Object(env));
    }
    let mounts: Map<String, Value> = mounts(service, intent)
        .into_iter()
        .map(|(volume, path)| (volume, Value::String(path)))
        .collect();
    if !mounts.is_empty() {
        values.insert("mounts".to_owned(), Value::Object(mounts));
    }
    let configs: Map<String, Value> = config_mounts(service, intent)
        .into_iter()
        .map(|(config, dir)| (config.to_string(), Value::String(dir)))
        .collect();
    if !configs.is_empty() {
        values.insert("configs".to_owned(), Value::Object(configs));
    }
    Ok(values)
}

/// Where `service` mounts Volumes, as (Volume name, path), sorted by name.
pub(crate) fn mounts(
    service: &SavedServiceIntent,
    intent: &SavedEnvironmentIntent,
) -> Vec<(String, String)> {
    let mut mounts: Vec<(String, String)> = service
        .volume_attachments
        .iter()
        .filter_map(|mount| {
            let volume = intent.volume_of(mount)?;
            Some((volume.name.clone(), mount.mount_path.clone()))
        })
        .collect();
    mounts.sort();
    mounts
}

fn config_mounts(
    service: &SavedServiceIntent,
    intent: &SavedEnvironmentIntent,
) -> Vec<(ConfigName, String)> {
    let mut mounts: Vec<(ConfigName, String)> = service
        .config_attachments
        .iter()
        .filter_map(|mount| {
            let config = intent.config_of(mount)?;
            Some((config.name.clone(), mount.mount_dir.to_string()))
        })
        .collect();
    mounts.sort();
    mounts
}
