//! The Settings a Service exposes, addressed as `SERVICE.SETTING`: the Service half
//! of the settings catalog. The stored document behind them is never addressed
//! directly. Each Setting carries what `get`, `explain`, `schema`, validation and
//! completion need; [`crate::catalog`] renders them as JSON Schema.

pub(crate) mod edit;
mod path;
pub(crate) mod query;
#[cfg(test)]
mod reference;
mod region;
mod secret;

pub use secret::{SecretCell, SecretInput};

pub(crate) use path::{
    ConfigField, NodeField, Target, config_name, domains_are_read_only, name_a_setting,
};
pub use path::{EnvironmentSetting, NodeName, PlainValue, SettingPath};
pub use region::refuse_unknown as refuse_unknown_region;

pub(crate) mod size;

use ployz_core::config::{
    AuthoredServiceConfig, COMMAND_MAX, CPU_LIMIT_MAX, HEALTHCHECK_PATH_MAX,
    HEALTHCHECK_TIMEOUT_DEFAULT, HEALTHCHECK_TIMEOUT_MAX, IMAGE_MAX, MAX_RETRIES_MAX,
    MEM_LIMIT_MAX, PRE_DEPLOY_TIMEOUT_DEFAULT, PRE_DEPLOY_TIMEOUT_MAX, REPLICAS_MAX,
    RESTART_POLICIES, Replicas, STOP_GRACE_PERIOD_DEFAULT, STOP_GRACE_PERIOD_MAX, STOP_SIGNALS,
    ServiceBuildConfig, ServiceHealthcheck, ServiceImageCredentials, ServiceRestartPolicy,
    ServiceSource, ServiceUpdate, Setting, UPDATE_ORDERS, default_max_retries, default_replicas,
    parse_service_setting,
};
use ployz_core::{Hint, RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

use crate::error;
use crate::followup::{FollowUp, Place};
use crate::git::GitSetting;
use crate::policy::{Policy, PolicySetting};
use crate::scope::EnvironmentSummary;
use crate::trusted::Trusted;

/// Whether a change waits for a Deploy or takes effect at once.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Apply {
    /// Saved in Working State; running Services see it after the next Deploy.
    Staged,
    /// Takes effect as soon as it is written.
    Immediate,
}

/// What one Setting is: everything `get`, `explain`, the catalog and validation say
/// about it. Behavior that differs by Setting beyond its field (`set`, `unset`) stays in code.
#[derive(Clone, Copy)]
pub(crate) struct Spec {
    pub(crate) name: &'static str,
    /// The dashboard's field label.
    pub(crate) label: &'static str,
    pub(crate) description: &'static str,
    /// The core config field it writes, as change rows and restores name it.
    pub(crate) field: &'static str,
    /// Its config field, when it is one field `get`, `set`, `unset` and a review's
    /// restore move whole.
    pub(crate) access: Option<Access>,
    /// The core Setting a review row of it is, if any.
    pub(crate) core: Option<Setting>,
    pub(crate) apply: Apply,
    pub(crate) needs: Needs,
    /// What `unset` restores for the Service named, if one is; `null` for none.
    pub(crate) default: fn(Option<&ServiceName>) -> Value,
    /// The name of what an unset value does when Ployz picks it, `Auto`; none when
    /// unset means nothing.
    pub(crate) unset: Option<&'static str>,
    /// The JSON Schema of a value: its type and allowed values or bounds.
    pub(crate) expected: fn() -> Value,
    /// One to three values `set` accepts.
    pub(crate) examples: fn() -> Value,
}

/// One config field, read and written as the JSON it serializes to.
#[derive(Clone, Copy)]
pub(crate) struct Access {
    pub(crate) read: fn(&AuthoredServiceConfig) -> Value,
    pub(crate) restore: fn(&mut AuthoredServiceConfig, Value) -> Result<(), serde_json::Error>,
}

/// The [`Access`] to the config field at `config.$field`.
macro_rules! access {
    ($($field:ident).+) => {
        $crate::settings::Access {
            read: |config| serde_json::json!(config.$($field).+),
            restore: |config, value| {
                config.$($field).+ = serde_json::from_value(value)?;
                Ok(())
            },
        }
    };
}
pub(crate) use access;

/// The sources a Setting means anything for.
#[derive(Clone, Copy)]
pub(crate) enum Needs {
    Any,
    Image,
    /// Anything built: a repository, or uploads to a Service without a source.
    Built,
    Git,
    Sourced,
    ImageFrom,
}

/// A command's schema.
pub(crate) fn command_line() -> Value {
    json!({ "type": "string", "pattern": "^[^\\u0000]*$", "minLength": 1, "maxLength": COMMAND_MAX })
}

pub(crate) fn command() -> Value {
    json!({
        "anyOf": [
            command_line(),
            { "type": "array", "items": { "type": "string" }, "minItems": 1 },
        ],
    })
}

/// One Setting of one Service. Names are the dashboard's field names, so `diff`,
/// `get` and `set` use the same words.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ServiceSetting {
    CpuLimit,
    /// An HTTP readiness check each replica must pass.
    Healthcheck,
    Image,
    ImageFrom,
    MaxRetries,
    MemLimit,
    Placement,
    PreDeployCommand,
    PreDeployTimeout,
    ReplaceEntrypoint,
    After,
    /// The name other Services reach it at; a rename keeps it.
    PrivateDns,
    /// What an image Service's private image is pulled with; see [`crate::registry`].
    RegistryCredential,
    Replicas,
    RestartPolicy,
    StartCommand,
    /// The Service Template it was created from.
    Template,
    UpdateOrder,
    Update,
    StopSignal,
    StopGracePeriod,
    SnapshotBeforeStart,
    /// A Git-backed Service's source and build.
    Git(GitSetting),
    /// A Git-backed Service's Deployment Policy; see [`crate::policy`].
    Policy(PolicySetting),
}

impl ServiceSetting {
    /// Every Setting, in the order `get` lists them.
    pub(crate) const ALL: [Self; 32] = [
        Self::After,
        Self::CpuLimit,
        Self::Healthcheck,
        Self::Image,
        Self::ImageFrom,
        Self::MaxRetries,
        Self::MemLimit,
        Self::Placement,
        Self::PreDeployCommand,
        Self::PreDeployTimeout,
        Self::PrivateDns,
        Self::RegistryCredential,
        Self::ReplaceEntrypoint,
        Self::Replicas,
        Self::RestartPolicy,
        Self::SnapshotBeforeStart,
        Self::StartCommand,
        Self::StopGracePeriod,
        Self::StopSignal,
        Self::Template,
        Self::Update,
        Self::UpdateOrder,
        Self::Git(GitSetting::Repository),
        Self::Git(GitSetting::Branch),
        Self::Git(GitSetting::RootDir),
        Self::Git(GitSetting::BuildMethod),
        Self::Git(GitSetting::DockerfilePath),
        Self::Git(GitSetting::BuildCommand),
        Self::Policy(PolicySetting::AutoDeploy),
        Self::Policy(PolicySetting::WaitForCi),
        Self::Policy(PolicySetting::WatchPaths),
        Self::Policy(PolicySetting::PreferredBuilder),
    ];

    /// What this Setting is: one row for each.
    pub(crate) const fn spec(self) -> Spec {
        match self {
            Self::CpuLimit => Spec {
                name: "cpuLimit",
                label: "CPU limit",
                description: "Most vCPUs each replica may use. It reserves nothing, so leave the Server room. Unset means no limit.",
                field: "cpuLimit",
                access: Some(access!(cpu_limit)),
                core: Some(Setting::CpuLimit),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: Some("No limit"),
                expected: || json!({ "type": "number", "exclusiveMinimum": 0, "maximum": CPU_LIMIT_MAX }),
                examples: || json!([0.5, 2]),
            },
            Self::Healthcheck => Spec {
                name: "healthcheck",
                label: "Healthcheck",
                description: "A check a new replica must pass before it takes traffic: an HTTP path on its port (default: the domains' port, else PORT) or a command, and how many seconds it may take (default 300, up to 3600). Text sets the path. Unset turns it off, along with the image's own check.",
                field: "healthcheck",
                access: Some(access!(healthcheck)),
                core: Some(Setting::Healthcheck),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: None,
                expected: || {
                    let path = json!({
                        "type": "string",
                        "pattern": "^/[^\\u0000-\\u001f\\u007f-\\u009f]*$",
                        "minLength": 1,
                        "maxLength": HEALTHCHECK_PATH_MAX,
                    });
                    let command = command();
                    let port = json!({ "type": "integer", "minimum": 1, "maximum": 65535 });
                    let timeout = json!({
                        "type": "integer",
                        "minimum": 1,
                        "maximum": HEALTHCHECK_TIMEOUT_MAX,
                        "default": HEALTHCHECK_TIMEOUT_DEFAULT,
                    });
                    let path_check = json!({
                        "properties": { "path": {}, "port": {}, "timeoutSeconds": {} },
                        "required": ["path"],
                        "additionalProperties": false,
                    });
                    let command_check = json!({
                        "properties": { "command": {}, "timeoutSeconds": {} },
                        "required": ["command"],
                        "additionalProperties": false,
                    });
                    json!({
                        "type": "object",
                        "properties": { "path": path, "port": port, "command": command, "timeoutSeconds": timeout },
                        "anyOf": [path_check, command_check],
                        "additionalProperties": false,
                    })
                },
                examples: || {
                    json!([
                        { "path": "/health", "port": 9000, "timeoutSeconds": 30 },
                        { "command": "pg_isready -h 127.0.0.1", "timeoutSeconds": 60 },
                    ])
                },
            },
            Self::Image => Spec {
                name: "image",
                label: "Container image",
                description: "The container image each replica runs.",
                field: "source.image",
                access: None,
                core: None,
                apply: Apply::Staged,
                needs: Needs::Image,
                default: |_| Value::Null,
                unset: None,
                expected: || json!({ "type": "string", "pattern": "^[^\\u0000]*$", "minLength": 1, "maxLength": IMAGE_MAX }),
                examples: || json!(["nginx:1.27", "ghcr.io/acme/web:1.4.0"]),
            },
            Self::ImageFrom => Spec {
                name: "imageFrom",
                label: "Image from",
                description: "The Service whose image it runs, by name. That Service builds from a repository, once for both.",
                field: "source.lineageId",
                access: None,
                core: None,
                apply: Apply::Staged,
                needs: Needs::ImageFrom,
                default: |_| Value::Null,
                unset: None,
                expected: || json!({ "type": "string", "pattern": crate::catalog::NODE_NAME, "maxLength": 63 }),
                examples: || json!(["web"]),
            },
            Self::MaxRetries => Spec {
                name: "maxRetries",
                label: "Max retries",
                description: "How often an on-failure restart policy restarts a replica before it stays stopped.",
                field: "maxRetries",
                access: Some(access!(max_retries)),
                core: Some(Setting::MaxRetries),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| json!(default_max_retries()),
                unset: None,
                expected: || json!({ "type": "integer", "minimum": 0, "maximum": MAX_RETRIES_MAX }),
                examples: || json!([3]),
            },
            Self::MemLimit => Spec {
                name: "memLimit",
                label: "Memory limit",
                description: "Most memory each replica may use. A number is GB; a string takes a unit. Unset means no limit.",
                field: "memLimit",
                access: Some(access!(mem_limit)),
                core: Some(Setting::MemLimit),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: Some("No limit"),
                expected: || {
                    json!({
                        "anyOf": [
                            { "type": "number", "minimum": size::MEM_LIMIT_MIN, "maximum": MEM_LIMIT_MAX },
                            { "type": "string", "pattern": size::PATTERN },
                        ],
                    })
                },
                examples: || json!(["1GiB", "512MiB", 0.5]),
            },
            Self::Placement => Spec {
                name: "placement",
                label: "Placement",
                description: "Servers new replicas fill first or skip. Never holds one back.",
                field: "placement",
                access: Some(access!(placement)),
                core: Some(Setting::Placement),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: None,
                expected: || {
                    let names = json!({ "type": "array", "items": { "type": "string" } });
                    let servers = json!({
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "servers": names,
                            "services": names,
                            "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                        },
                    });
                    json!({
                        "type": "object",
                        "additionalProperties": false,
                        "properties": { "prefer": servers, "avoid": servers },
                    })
                },
                examples: || json!([{ "avoid": { "services": ["db"] } }]),
            },
            Self::PreDeployCommand => Spec {
                name: "preDeployCommand",
                label: "Pre-deploy command",
                description: "Runs once in a new replica before a Deploy starts the Service. A string runs in /bin/sh, an array without a shell. Turn it off and the next Deploy removes the old pre-deploy containers.",
                field: "preDeployCommand",
                access: Some(access!(pre_deploy_command)),
                core: Some(Setting::PreDeployCommand),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: None,
                expected: command,
                examples: || json!(["npm run migrate", ["snuba", "bootstrap"]]),
            },
            Self::ReplaceEntrypoint => Spec {
                name: "replaceEntrypoint",
                label: "Replace entrypoint",
                description: "Run the start command in place of the ENTRYPOINT.",
                field: "replaceEntrypoint",
                access: Some(Access {
                    read: |config| {
                        let replaces =
                            (config.replace_entrypoint).unwrap_or(config.start_command.is_some());
                        if replaces { json!(true) } else { Value::Null }
                    },
                    restore: |config, value| {
                        let replaces =
                            serde_json::from_value::<Option<bool>>(value)?.unwrap_or(false);
                        config.replace_entrypoint =
                            (replaces != config.start_command.is_some()).then_some(replaces);
                        Ok(())
                    },
                }),
                core: Some(Setting::ReplaceEntrypoint),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: None,
                expected: || json!({ "type": "boolean" }),
                examples: || json!([true]),
            },
            Self::After => Spec {
                name: "after",
                label: "Start after",
                description: "Services, by private address, that start healthy before this one. Services its variables reference are waited for already. Deploying only this Service doesn't wait for a repository Service the Deploy leaves out. A Service can't wait for itself, or for one that waits for it.",
                field: "after",
                access: Some(Access {
                    read: |config| match config.after.as_slice() {
                        [] => Value::Null,
                        names => json!(names),
                    },
                    restore: |config, value| {
                        config.after =
                            serde_json::from_value::<Option<_>>(value)?.unwrap_or_default();
                        Ok(())
                    },
                }),
                core: Some(Setting::After),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: Some("None"),
                expected: || json!({ "type": "array", "items": { "type": "string" } }),
                examples: || json!([["snuba-api"]]),
            },
            Self::Update => Spec {
                name: "update",
                label: "Update",
                description: "Image digest or commit the next Deploy runs.",
                field: "update",
                access: Some(access!(update)),
                core: Some(Setting::Update),
                apply: Apply::Staged,
                needs: Needs::Sourced,
                default: |_| Value::Null,
                unset: Some("None"),
                expected: || json!({ "type": "string" }),
                examples: || json!(["9f8e7d6c5b4a39281706f5e4d3c2b1a098f7e6d5"]),
            },
            Self::PreDeployTimeout => Spec {
                name: "preDeployTimeout",
                label: "Pre-deploy timeout",
                description: "Seconds the pre-deploy command may run before the Deploy fails. Raise it for a slow first migration.",
                field: "preDeployTimeout",
                access: Some(Access {
                    read: |config| {
                        json!(
                            config
                                .pre_deploy_timeout
                                .unwrap_or(PRE_DEPLOY_TIMEOUT_DEFAULT)
                        )
                    },
                    restore: |config, value| {
                        let seconds: Option<u16> = serde_json::from_value(value)?;
                        config.pre_deploy_timeout =
                            seconds.filter(|seconds| *seconds != PRE_DEPLOY_TIMEOUT_DEFAULT);
                        Ok(())
                    },
                }),
                core: Some(Setting::PreDeployTimeout),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| json!(PRE_DEPLOY_TIMEOUT_DEFAULT),
                unset: None,
                expected: || json!({ "type": "integer", "minimum": 1, "maximum": PRE_DEPLOY_TIMEOUT_MAX }),
                examples: || json!([1800]),
            },
            Self::PrivateDns => Spec {
                name: "privateDns",
                label: "Private address",
                description: "The name other Services in the Environment reach it at, as NAME.internal. Renaming the Service keeps it. Unset returns it to the Service's name.",
                field: "privateDns",
                access: Some(access!(private_dns)),
                core: Some(Setting::PrivateDns),
                apply: Apply::Staged,
                needs: Needs::Any,
                // The Service's current name, so none until a Service is named.
                default: |service| service.map_or(Value::Null, |name| json!(name)),
                unset: None,
                expected: || json!({ "type": "string", "pattern": crate::catalog::NODE_NAME, "maxLength": 63 }),
                examples: || json!(["api", "api-v2"]),
            },
            Self::RegistryCredential => Spec {
                name: "registryCredential",
                label: "Registry credentials",
                description: "The username and secret a private image is pulled with. A new secret replaces the stored one at once; turning credentials on or off is staged, and unset keeps the stored secret for {\"secret\": true} to turn back on. Reads show {\"secret\": true}, and sending that back keeps it.",
                field: "source.credentials",
                access: None,
                core: None,
                apply: Apply::Immediate,
                needs: Needs::Image,
                default: |_| Value::Null,
                unset: None,
                expected: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "username": { "type": "string", "minLength": 1, "maxLength": 255 },
                            "secret": { "anyOf": [{ "type": "string", "minLength": 1 }, { "const": true }] },
                        },
                        "required": ["secret"],
                        "additionalProperties": false,
                    })
                },
                examples: || json!([SecretInput::Keep.to_value()]),
            },
            Self::Replicas => Spec {
                name: "replicas",
                label: "Replicas",
                description: "How many copies run: a number, counts by region like {\"fsn\":2}, or rows.",
                field: "replicas",
                access: Some(access!(replicas)),
                core: Some(Setting::Replicas),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| json!(default_replicas()),
                unset: None,
                expected: || {
                    let count = json!({ "type": "integer", "minimum": 1, "maximum": REPLICAS_MAX });
                    let name = json!({ "type": "string" });
                    let row = json!({
                        "type": "object",
                        "required": ["count"],
                        "additionalProperties": false,
                        "properties": {
                            "count": { "type": "integer", "minimum": 1, "maximum": REPLICAS_MAX, "description": "Replicas." },
                            "region": { "type": "string", "description": "Default: the Environment's." },
                            "pool": { "type": "string", "description": "Server pool." },
                            "labels": { "type": "object", "additionalProperties": name, "description": "Labels a Server must have." },
                            "without": { "type": "array", "items": name, "description": "Labels a Server must not have." },
                        },
                    });
                    json!({ "anyOf": [
                        count,
                        { "type": "object", "additionalProperties": count },
                        { "type": "array", "minItems": 1, "items": row },
                    ] })
                },
                examples: || json!([3, { "fsn": 2, "syd": 1 }]),
            },
            Self::RestartPolicy => Spec {
                name: "restartPolicy",
                label: "Restart policy",
                description: "When a stopped replica restarts: unless-stopped, unless you stopped it; on-failure, only after an error, so a finished task stays stopped; always, whenever it stops; no, never. A replica you or Ployz stopped stays stopped under any policy, even when its Server restarts.",
                field: "restartPolicy",
                access: Some(access!(restart_policy)),
                core: Some(Setting::RestartPolicy),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| json!(ServiceRestartPolicy::default()),
                unset: None,
                expected: || json!({ "type": "string", "enum": RESTART_POLICIES }),
                examples: || json!(["on-failure"]),
            },
            Self::StartCommand => Spec {
                name: "startCommand",
                label: "Start command",
                description: "Arguments to the image's ENTRYPOINT, or its replacement with replaceEntrypoint.",
                field: "startCommand",
                access: Some(access!(start_command)),
                core: Some(Setting::StartCommand),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: None,
                expected: command,
                examples: || json!(["npm start"]),
            },
            Self::Template => Spec {
                name: "template",
                label: "Template",
                description: "The Service Template it was created from, and its version. It changes nothing that runs. Unset forgets it.",
                field: "template",
                access: Some(access!(template)),
                core: None,
                // ponytail: a tag, not runtime config; nothing lowers it, so a Deploy never ships it.
                apply: Apply::Immediate,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: None,
                expected: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "pattern": crate::catalog::NODE_NAME, "maxLength": 63 },
                            "version": { "type": "integer", "minimum": 1 },
                        },
                        "required": ["id", "version"],
                        "additionalProperties": false,
                    })
                },
                examples: || json!([{ "id": "postgres", "version": 1 }]),
            },
            Self::UpdateOrder => Spec {
                name: "updateOrder",
                label: "Update order",
                description: "How a Deploy replaces replicas; rolling stops one Server's at a time. Unset is stop-first with a Volume, start-first without.",
                field: "updateOrder",
                access: Some(access!(update_order)),
                core: Some(Setting::UpdateOrder),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: Some("Automatic"),
                expected: || json!({ "type": "string", "enum": UPDATE_ORDERS }),
                examples: || json!(["rolling"]),
            },
            Self::SnapshotBeforeStart => Spec {
                name: "snapshotBeforeStart",
                label: "Snapshot before start",
                description: "Services whose Volumes a Deploy snapshots before this one's new replicas start.",
                field: "snapshotBeforeStart",
                access: Some(Access {
                    read: |config| match config.snapshot_before_start.as_slice() {
                        [] => Value::Null,
                        names => json!(names),
                    },
                    restore: |config, value| {
                        config.snapshot_before_start =
                            serde_json::from_value::<Option<_>>(value)?.unwrap_or_default();
                        Ok(())
                    },
                }),
                core: Some(Setting::SnapshotBeforeStart),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: Some("None"),
                expected: || json!({ "type": "array", "items": { "type": "string" } }),
                examples: || json!([["db"]]),
            },
            Self::StopSignal => Spec {
                name: "stopSignal",
                label: "Stop signal",
                description: "Auto: SIGTERM when a start command runs in place of the image's, else the image's. Choose SIGTERM for a queue worker that finishes its job on it. Any case, with or without SIG.",
                field: "stopSignal",
                access: Some(access!(stop_signal)),
                core: Some(Setting::StopSignal),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: Some("Auto"),
                expected: || json!({ "type": "string", "enum": STOP_SIGNALS }),
                examples: || json!(["SIGTERM", "SIGQUIT"]),
            },
            Self::StopGracePeriod => Spec {
                name: "stopGracePeriod",
                label: "Stop grace period",
                description: "Seconds a replica gets to stop before it's killed. Raise it for workers with long jobs.",
                field: "stopGracePeriod",
                // The default is stored as unset, so a document that names it reads as one that doesn't.
                access: Some(Access {
                    read: |config| {
                        json!(
                            config
                                .stop_grace_period
                                .unwrap_or(STOP_GRACE_PERIOD_DEFAULT)
                        )
                    },
                    restore: |config, value| {
                        let seconds: Option<u16> = serde_json::from_value(value)?;
                        config.stop_grace_period =
                            seconds.filter(|seconds| *seconds != STOP_GRACE_PERIOD_DEFAULT);
                        Ok(())
                    },
                }),
                core: Some(Setting::StopGracePeriod),
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| json!(STOP_GRACE_PERIOD_DEFAULT),
                unset: None,
                expected: || json!({ "type": "integer", "minimum": 1, "maximum": STOP_GRACE_PERIOD_MAX }),
                examples: || json!([60]),
            },
            Self::Git(git) => git.spec(),
            Self::Policy(policy) => policy.spec(),
        }
    }

    /// The Setting a core row's `setting` is, if `set` has one.
    pub(crate) fn of(setting: Setting) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|one| one.spec().core == Some(setting))
    }

    /// What discards it: the source holds each of its parts as one change row.
    pub(crate) const fn covering(self) -> Target {
        if matches!(
            self,
            Self::Image
                | Self::ImageFrom
                | Self::RegistryCredential
                | Self::Git(GitSetting::Repository | GitSetting::RootDir)
        ) {
            Target::Source
        } else {
            Target::Setting(self)
        }
    }

    /// The Setting a core change row at `field` writes, if one does.
    pub(crate) fn of_field(field: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|setting| setting.field() == field)
    }

    pub(crate) const fn name(self) -> &'static str {
        self.spec().name
    }

    pub(crate) const fn label(self) -> &'static str {
        self.spec().label
    }

    pub(crate) const fn description(self) -> &'static str {
        self.spec().description
    }

    /// A caveat on this Setting for a Service with `config`: why its value may not act.
    pub(crate) fn note(self, config: &AuthoredServiceConfig) -> Option<String> {
        match self {
            Self::Policy(policy) => policy.note(config),
            Self::CpuLimit
            | Self::Healthcheck
            | Self::Image
            | Self::ImageFrom
            | Self::MaxRetries
            | Self::MemLimit
            | Self::Placement
            | Self::PreDeployCommand
            | Self::PrivateDns
            | Self::RegistryCredential
            | Self::Replicas
            | Self::RestartPolicy
            | Self::StartCommand
            | Self::Template
            | Self::UpdateOrder
            | Self::Update
            | Self::StopSignal
            | Self::StopGracePeriod
            | Self::PreDeployTimeout
            | Self::SnapshotBeforeStart
            | Self::ReplaceEntrypoint
            | Self::After
            | Self::Git(_) => None,
        }
    }

    pub(crate) const fn field(self) -> &'static str {
        self.spec().field
    }

    pub(crate) const fn apply(self) -> Apply {
        self.spec().apply
    }

    /// The value `unset` restores for `service`; `null` when the Setting has none.
    pub(crate) fn default(self, service: Option<&ServiceName>) -> Value {
        (self.spec().default)(service)
    }

    pub(crate) fn expected(self) -> Value {
        (self.spec().expected)()
    }

    pub(crate) fn examples(self) -> Value {
        (self.spec().examples)()
    }

    /// Whether this Setting means anything for a Service with `config`'s source.
    pub(crate) const fn applies(self, config: &AuthoredServiceConfig) -> bool {
        match self.spec().needs {
            Needs::Any => true,
            Needs::Image => matches!(config.source, ServiceSource::Image { .. }),
            Needs::Built => matches!(
                config.source,
                ServiceSource::Empty { .. } | ServiceSource::Git { .. }
            ),
            Needs::Git => matches!(config.source, ServiceSource::Git { .. }),
            Needs::Sourced => matches!(
                config.source,
                ServiceSource::Git { .. } | ServiceSource::Image { .. }
            ),
            Needs::ImageFrom => matches!(config.source, ServiceSource::ImageFrom { .. }),
        }
    }

    /// Refuse this Setting for `service`, whose source it does not [apply](Self::applies) to.
    pub(crate) fn not_for(self, service: &ServiceName, source: &ServiceSource) -> RpcError {
        let needs = match self.spec().needs {
            Needs::Image => "an image source",
            Needs::ImageFrom => "another Service's image",
            Needs::Sourced => "a repository or image source",
            Needs::Any | Needs::Built | Needs::Git => "a repository source",
        };
        let has = match source {
            ServiceSource::Image { .. } => "runs an image",
            ServiceSource::Git { .. } => "builds a repository",
            ServiceSource::Empty { .. } => "has no source",
            ServiceSource::ImageFrom { .. } => "runs another Service's image",
        };
        self.invalid(&format!("needs {needs}, and {service} {has}"))
    }

    /// Its value for a Service with `config` and Deployment Policy `policy`.
    pub(crate) fn stored_value(self, config: &AuthoredServiceConfig, policy: &Policy) -> Value {
        if let Some(access) = self.spec().access {
            return self.shown((access.read)(config));
        }
        match (self, &config.source) {
            (Self::Git(git), _) => git.value(config),
            (Self::Policy(setting), source) => setting.value(policy, source),
            (Self::Image, ServiceSource::Image { image, .. }) => json!(image),
            (Self::ImageFrom, ServiceSource::ImageFrom { lineage_id, .. }) => json!(lineage_id),
            (Self::RegistryCredential, ServiceSource::Image { credentials, .. }) => {
                self.shown(json!(credentials))
            }
            (
                Self::Image
                | Self::ImageFrom
                | Self::RegistryCredential
                | Self::CpuLimit
                | Self::Healthcheck
                | Self::MaxRetries
                | Self::MemLimit
                | Self::Placement
                | Self::PreDeployCommand
                | Self::PrivateDns
                | Self::Replicas
                | Self::RestartPolicy
                | Self::StartCommand
                | Self::Template
                | Self::UpdateOrder
                | Self::Update
                | Self::StopSignal
                | Self::StopGracePeriod
                | Self::PreDeployTimeout
                | Self::SnapshotBeforeStart
                | Self::ReplaceEntrypoint
                | Self::After,
                _,
            ) => Value::Null,
        }
    }

    pub(crate) fn read(
        self,
        intent: &ployz_core::config::SavedEnvironmentIntent,
        config: &AuthoredServiceConfig,
        policy: &Policy,
    ) -> Value {
        match (self, config.source.image_from()) {
            (Self::ImageFrom, Some(lineage)) => image_from_name(intent, lineage),
            _ => self.stored_value(config, policy),
        }
    }

    /// A change row's value as `get` shows it, never the stored shape.
    pub(crate) fn shown(self, value: Value) -> Value {
        match self {
            Self::Git(git) => git.shown(value),
            // Never the stored credential reference: only whether one is on.
            Self::RegistryCredential => match value.get("type").and_then(Value::as_str) {
                Some("configured") => SecretCell::Set.to_value(),
                _ => Value::Null,
            },
            Self::Healthcheck => match value.get("type").and_then(Value::as_str) {
                Some("http") => {
                    let mut shown = serde_json::Map::new();
                    shown.insert("path".into(), json!(value.get("path")));
                    if let Some(port) = value.get("port") {
                        shown.insert("port".into(), port.clone());
                    }
                    shown.insert("timeoutSeconds".into(), json!(value.get("timeoutSeconds")));
                    Value::Object(shown)
                }
                Some("command") => json!({
                    "command": value.get("command"),
                    "timeoutSeconds": value.get("timeoutSeconds"),
                }),
                _ => Value::Null,
            },
            Self::Image
            | Self::ImageFrom
            | Self::Policy(_)
            | Self::CpuLimit
            | Self::MaxRetries
            | Self::MemLimit
            | Self::Placement
            | Self::PreDeployCommand
            | Self::PrivateDns
            | Self::Replicas
            | Self::RestartPolicy
            | Self::StartCommand
            | Self::Template
            | Self::UpdateOrder
            | Self::Update
            | Self::StopSignal
            | Self::StopGracePeriod
            | Self::PreDeployTimeout
            | Self::SnapshotBeforeStart
            | Self::ReplaceEntrypoint
            | Self::After => value,
        }
    }

    /// Validate `value` against this Setting and write it. Text is accepted for any
    /// type, as `set PATH=VALUE` sends it. A repository needs `trusted` evidence.
    pub(crate) fn set(
        self,
        config: &mut AuthoredServiceConfig,
        value: Value,
        trusted: &Trusted,
    ) -> Result<(), RpcError> {
        if value.is_null() {
            return Err(self.invalid("null never clears a Setting; unset it"));
        }
        let value = if matches!(self, Self::MemLimit) {
            self.mem_limit(value)?
        } else {
            self.coerce(value)
        };
        if let Self::Git(git) = self {
            let source = config.source.clone();
            git.set(config, value, trusted)?;
            if config.source != source {
                config.update = None;
            }
            return Ok(());
        }
        if let Self::Policy(_) = self {
            return Err(self.invalid("the Deployment Policy is not in the config"));
        }
        if self == Self::ImageFrom {
            return Err(
                self.invalid("names a Service, which only an edit of its Environment finds")
            );
        }
        if self == Self::Image {
            // An empty or repository Service takes an image as its source. Build settings mean
            // nothing to an image, so they return to their defaults rather than resurface later.
            let credentials = match &config.source {
                ServiceSource::Image { credentials, .. } => credentials.clone(),
                ServiceSource::Empty { .. }
                | ServiceSource::Git { .. }
                | ServiceSource::ImageFrom { .. } => {
                    config.build = ServiceBuildConfig::default();
                    ServiceImageCredentials::None
                }
            };
            let source = image_source(self.decode(value)?, credentials)?;
            if source != config.source {
                config.update = None;
            }
            config.source = source;
            return Ok(());
        }
        if self == Self::Update {
            let value = match value {
                Value::String(to) => json!({ "to": to.trim() }),
                value @ (Value::Null
                | Value::Bool(_)
                | Value::Number(_)
                | Value::Array(_)
                | Value::Object(_)) => value,
            };
            let update: ServiceUpdate = self.decode(value)?;
            let image = matches!(config.source, ServiceSource::Image { .. });
            let version = |text: &str| match image {
                true => ployz_core::ImageDigest::parse(text).is_ok(),
                false => ployz_core::is_lower_hex(text, 40),
            };
            if !std::iter::once(&update.to)
                .chain(&update.from)
                .all(|text| version(text))
            {
                return Err(self.invalid(match image {
                    true => "expected an image digest, sha256: and 64 hex digits",
                    false => "expected a commit, 40 lowercase hex digits",
                }));
            }
            config.update = Some(update);
            return Ok(());
        }
        if self == Self::Healthcheck {
            let value = self.healthcheck(value, &config.healthcheck)?;
            let value = self.validated(self.name(), value)?;
            return self.store(config, value);
        }
        let value = self.validated(self.name(), value)?;
        if self == Self::StartCommand
            && config.start_command.is_none()
            && config.replace_entrypoint.is_none()
        {
            config.replace_entrypoint = Some(false);
        }
        if let (Self::Replicas, Some(regions)) = (self, &trusted.regions) {
            let replicas: Replicas = self.decode(value.clone())?;
            for region in replicas.regions() {
                region::refuse_unknown(region, regions)?;
            }
        }
        self.store(config, value)
    }

    fn healthcheck(self, value: Value, current: &ServiceHealthcheck) -> Result<Value, RpcError> {
        const EXPECTED: &str = "expected a path, {\"path\", \"port\", \"timeoutSeconds\"} or {\"command\", \"timeoutSeconds\"}";
        let (timeout, current_port) = match current {
            ServiceHealthcheck::Http {
                port,
                timeout_seconds,
                ..
            } => (*timeout_seconds, *port),
            ServiceHealthcheck::Command {
                timeout_seconds, ..
            } => (*timeout_seconds, None),
            ServiceHealthcheck::None => (HEALTHCHECK_TIMEOUT_DEFAULT, None),
        };
        let healthcheck = match value {
            Value::String(path) => ServiceHealthcheck::Http {
                path,
                port: current_port,
                timeout_seconds: timeout,
            },
            Value::Object(mut fields)
                if fields.keys().all(|key| {
                    matches!(key.as_str(), "path" | "port" | "command" | "timeoutSeconds")
                }) =>
            {
                let timeout_seconds = match fields.remove("timeoutSeconds") {
                    None => timeout,
                    Some(given) => serde_json::from_value(self.coerce_number(given))
                        .map_err(|_| self.invalid("timeoutSeconds: expected whole seconds"))?,
                };
                let port = fields
                    .remove("port")
                    .filter(|port| !port.is_null())
                    .map(|port| {
                        serde_json::from_value::<u16>(self.coerce_number(port))
                            .map_err(|_| self.invalid("port: expected a port from 1–65535"))
                    })
                    .transpose()?;
                match (fields.remove("path"), fields.remove("command")) {
                    (Some(Value::String(path)), None) => ServiceHealthcheck::Http {
                        path,
                        port,
                        timeout_seconds,
                    },
                    (None, Some(_)) if port.is_some() => {
                        return Err(self.invalid("port: only an HTTP path check takes a port"));
                    }
                    (None, Some(command @ (Value::String(_) | Value::Array(_)))) => {
                        ServiceHealthcheck::Command {
                            command: serde_json::from_value(command)
                                .map_err(|_| self.invalid(EXPECTED))?,
                            timeout_seconds,
                        }
                    }
                    _ => return Err(self.invalid(EXPECTED)),
                }
            }
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::Array(_)
            | Value::Object(_) => return Err(self.invalid(EXPECTED)),
        };
        Ok(serde_json::to_value(healthcheck).expect("a healthcheck is JSON"))
    }

    /// A memory limit in GB from a number, text spelling one, or a size with a unit,
    /// rounded to whole bytes. A number of bytes is refused with its size, and one under
    /// [`size::MEM_LIMIT_MIN`] as too small to run.
    fn mem_limit(self, value: Value) -> Result<Value, RpcError> {
        let value = match value.as_str().and_then(|text| size::bytes(text.trim())) {
            Some(bytes) => json!(bytes / 1e9),
            None => self.coerce_number(value),
        };
        if value.as_f64().is_some_and(|gb| gb < size::MEM_LIMIT_MIN) {
            return Err(self.invalid(&format!(
                "expected at least {} GB (10 MB): Docker refuses less than 6 MiB",
                size::MEM_LIMIT_MIN
            )));
        }
        if value.is_string() {
            return Err(self.invalid(
                "expected GB from 0.01 to 1024, or a size with a unit such as \"512MiB\" or \"1GiB\"",
            ));
        }
        if let Some((size, text)) = value.as_f64().and_then(size::looks_like_bytes) {
            return Err(error::invalid(
                format!(
                    "{}: {value} is above the most, {MEM_LIMIT_MAX} GB. It looks like bytes: {size} is \"{text}\".",
                    self.name()
                ),
                json!({ "setting": self.name(), "expected": self.expected(), "example": text }),
            ));
        }
        Ok(value)
    }

    /// Whether `value` validates as this Setting's type, as [`Self::set`] checks it, and that
    /// type is a number, a choice, a Service's name or an image: none that holds a secret.
    pub(crate) fn plain(self, value: Value) -> bool {
        let checked = match self {
            Self::MemLimit => self.mem_limit(value),
            Self::CpuLimit | Self::MaxRetries | Self::StopGracePeriod | Self::PreDeployTimeout => {
                Ok(self.coerce_number(value))
            }
            Self::Replicas
            | Self::Placement
            | Self::StopSignal
            | Self::SnapshotBeforeStart
            | Self::After
            | Self::ReplaceEntrypoint => Ok(self.coerce(value)),
            Self::ImageFrom => {
                return value
                    .as_str()
                    .is_some_and(|name| ServiceName::parse(name.trim()).is_ok());
            }
            Self::PrivateDns | Self::RestartPolicy | Self::UpdateOrder | Self::Image => Ok(value),
            Self::Healthcheck
            | Self::PreDeployCommand
            | Self::RegistryCredential
            | Self::StartCommand
            | Self::Template
            | Self::Update
            | Self::Git(_)
            | Self::Policy(_) => return false,
        };
        let Ok(value) = checked else {
            return false;
        };
        let field = if self == Self::Image {
            "imageReference"
        } else {
            self.name()
        };
        let of_its_kind = match (self, &value) {
            (Self::PrivateDns, Value::String(name)) => ServiceName::parse(name.as_str()).is_ok(),
            // A count for each region: the regions by name, each count a number.
            (Self::Replicas, Value::Object(counts)) => counts.iter().all(|(region, count)| {
                crate::region::RegionName::parse(region.as_str()).is_ok() && count.is_number()
            }),
            (Self::Replicas | Self::SnapshotBeforeStart | Self::After, Value::Array(_))
            | (Self::ReplaceEntrypoint, Value::Bool(_))
            | (Self::Placement, Value::Object(_)) => true,
            (
                Self::RestartPolicy | Self::UpdateOrder | Self::StopSignal | Self::Image,
                Value::String(_),
            )
            | (
                Self::CpuLimit
                | Self::MaxRetries
                | Self::MemLimit
                | Self::Replicas
                | Self::StopGracePeriod
                | Self::PreDeployTimeout,
                Value::Number(_),
            ) => true,
            _ => false,
        };
        of_its_kind && self.validated(field, value).is_ok()
    }

    /// Return this Setting to its [`default`](Self::default).
    pub(crate) fn unset(self, config: &mut AuthoredServiceConfig) -> Result<(), RpcError> {
        if let Self::Git(git) = self {
            return git.unset(config);
        }
        if let Self::Policy(_) = self {
            return Err(self.invalid("the Deployment Policy is not in the config"));
        }
        match (self, &mut config.source) {
            // Disconnected, the Service is empty until it gets a source again.
            (Self::Image, ServiceSource::Image { .. })
            | (Self::ImageFrom, ServiceSource::ImageFrom { .. }) => {
                config.source = ServiceSource::empty();
                config.update = None;
                Ok(())
            }
            (Self::RegistryCredential, ServiceSource::Image { credentials, .. }) => {
                *credentials = ServiceImageCredentials::None;
                Ok(())
            }
            // A Setting the source does not have is already unset.
            (Self::Image | Self::ImageFrom | Self::RegistryCredential, _) => Ok(()),
            (Self::Healthcheck, _) => {
                config.healthcheck = ServiceHealthcheck::None;
                Ok(())
            }
            _ => self.store(config, self.default(None)),
        }
    }

    fn store(self, config: &mut AuthoredServiceConfig, value: Value) -> Result<(), RpcError> {
        let access = self
            .spec()
            .access
            .ok_or_else(|| self.invalid("is not one config field"))?;
        (access.restore)(config, value).map_err(|error| self.invalid(&error.to_string()))
    }

    /// Text that spells a number becomes the number, for numeric Settings, and text
    /// that spells an object becomes the object, for object Settings.
    pub(crate) fn coerce(self, value: Value) -> Value {
        if self == Self::Replicas {
            return self.coerce_replicas(value);
        }
        if self == Self::StopSignal {
            return Self::signal_name(value);
        }
        if matches!(self, Self::SnapshotBeforeStart | Self::After) {
            return Self::service_names(value);
        }
        if matches!(self, Self::StartCommand | Self::PreDeployCommand) {
            return Self::json_array_as_args(value);
        }
        if self == Self::ReplaceEntrypoint {
            return match value.as_str().map(str::trim) {
                Some("true") => Value::Bool(true),
                Some("false") => Value::Bool(false),
                _ => value,
            };
        }
        match self.expected().get("type").and_then(Value::as_str) {
            Some("integer" | "number") => self.coerce_number(value),
            Some("object") => Self::coerce_object(value),
            _ => value,
        }
    }

    fn coerce_replicas(self, value: Value) -> Value {
        match value.as_str().map(serde_json::from_str::<Value>) {
            Some(Ok(rows @ Value::Array(_))) => rows,
            _ => Self::coerce_object(self.coerce_number(value)),
        }
    }

    fn service_names(value: Value) -> Value {
        match value.as_str() {
            Some(text) if text.trim_start().starts_with('[') => {
                serde_json::from_str(text).unwrap_or(value)
            }
            Some(text) => Value::Array(
                text.split(',')
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(|name| Value::String(name.to_owned()))
                    .collect(),
            ),
            None => value,
        }
    }

    fn json_array_as_args(value: Value) -> Value {
        match value.as_str().map(serde_json::from_str::<Vec<String>>) {
            Some(Ok(args)) => json!(args),
            _ => value,
        }
    }

    /// A signal however it is spelled, `term` or `sigterm`, as its name, `SIGTERM`.
    fn signal_name(value: Value) -> Value {
        match value.as_str().map(|text| text.trim().to_ascii_uppercase()) {
            Some(name) if name.starts_with("SIG") => Value::String(name),
            Some(name) => Value::String(format!("SIG{name}")),
            None => value,
        }
    }

    fn coerce_object(value: Value) -> Value {
        match value.as_str().map(serde_json::from_str::<Value>) {
            Some(Ok(object @ Value::Object(_))) => object,
            _ => value,
        }
    }

    /// Text that spells a number, as the number.
    fn coerce_number(self, value: Value) -> Value {
        match value.as_str() {
            Some(number) => number
                .trim()
                .parse::<serde_json::Number>()
                .map_or(value, Value::Number),
            None => value,
        }
    }

    /// Validate through core's field rules, reporting this Setting's path, never the value.
    fn validated(self, field: &str, value: Value) -> Result<Value, RpcError> {
        parse_service_setting(json!({ "field": field, "value": value }))
            .map_err(|error| self.invalid(&error.message))
    }

    pub(crate) fn decode<T: serde::de::DeserializeOwned>(
        self,
        value: Value,
    ) -> Result<T, RpcError> {
        ployz_core::decode::decode(&value).map_err(|error| self.invalid(&error.to_string()))
    }

    /// A refused value: what this Setting expects and an example, never the value sent.
    pub(crate) fn invalid(self, message: &str) -> RpcError {
        let message = if [".", "["]
            .iter()
            .any(|joint| message.starts_with(&format!("{}{joint}", self.name())))
            || message.starts_with(&format!("{}: ", self.name()))
        {
            message.to_owned()
        } else {
            format!("{}: {message}", self.name())
        };
        error::invalid(
            message,
            json!({
                "setting": self.name(),
                "expected": self.expected(),
                "example": self.examples().get(0),
            }),
        )
    }

    /// The Setting named `name`, or why none is: the closest name, with what it
    /// expects and an example, and every name there is.
    pub(crate) fn parse(name: &str) -> Result<Self, RpcError> {
        Self::ALL
            .into_iter()
            .find(|setting| setting.name() == name)
            .ok_or_else(|| {
                // `env` and `mounts` hold keyed children, so they are suggested too.
                let names = Self::ALL
                    .map(Self::name)
                    .into_iter()
                    .chain(["env", "mounts", "domains"]);
                let first = name.split('.').next().unwrap_or(name);
                let closest = error::did_you_mean(first, names.clone());
                let mut details = serde_json::Map::new();
                if let Some(setting) = Self::ALL
                    .into_iter()
                    .find(|setting| Some(setting.name()) == closest)
                {
                    details.insert("expected".into(), setting.expected());
                    if let Some(example) = setting.examples().get(0) {
                        details.insert("example".into(), example.clone());
                    }
                }
                let mut details = Value::Object(details);
                let hints: Vec<_> = closest
                    .map(|closest| Hint::Closest(closest.into()))
                    .into_iter()
                    .chain([Hint::valid(names)])
                    .collect();
                Hint::into_details(&hints, &mut details);
                error::invalid("Unknown Service Setting", details)
            })
    }
}

pub(crate) fn set_image_from(
    environment: &mut crate::scope::Environment,
    service: &ServiceName,
    value: &Value,
) -> Result<bool, RpcError> {
    let setting = ServiceSetting::ImageFrom;
    let from = value
        .as_str()
        .and_then(|name| ServiceName::parse(name.trim()).ok())
        .ok_or_else(|| setting.invalid("expected a Service's name"))?;
    if from == *service {
        return Err(setting.invalid(&format!("{service} can't run its own image")));
    }
    let lineage_id = environment.service(&from)?.lineage_id.clone();
    let config = &mut environment.service_mut(service)?.config;
    let refusal = match &config.source {
        ServiceSource::Git { repository, .. } => Some(format!(
            "{service} already builds {repository}. Unset {service}.repository first"
        )),
        ServiceSource::Image { image, .. } => Some(format!(
            "{service} already runs {image}. Unset {service}.image first"
        )),
        ServiceSource::Empty { .. } | ServiceSource::ImageFrom { .. } => None,
    };
    if let Some(refusal) = refusal {
        return Err(setting.invalid(&refusal));
    }
    let source = ServiceSource::ImageFrom {
        version: 1,
        lineage_id,
    };
    if config.source == source {
        return Ok(false);
    }
    config.source = source;
    config.build = ServiceBuildConfig::default();
    Ok(true)
}

pub(crate) fn image_from_name(
    intent: &ployz_core::config::SavedEnvironmentIntent,
    lineage: &str,
) -> Value {
    intent
        .services
        .iter()
        .find(|service| service.lineage_id == lineage)
        .map_or(Value::Null, |service| json!(service.slug))
}

/// Whether `value` is text that names no HTTP path and spells no object.
pub(crate) fn is_healthcheck_text(value: &Value) -> bool {
    matches!(ServiceSetting::Healthcheck.coerce(value.clone()), Value::String(text) if !text.starts_with('/'))
}

/// Healthcheck text that is not a path: a command or a timeout takes an object.
pub(crate) fn healthcheck_text(service: &ServiceName, summary: &EnvironmentSummary) -> RpcError {
    let setting = ServiceSetting::Healthcheck;
    error::invalid(
        format!(
            "{}: text sets an HTTP path like /health; a command takes an object like {{\"command\":\"pg_isready\",\"timeoutSeconds\":60}}, and an HTTP check's timeout one like {{\"path\":\"/health\",\"timeoutSeconds\":60}}",
            setting.name()
        ),
        FollowUp::PatchHealthcheck {
            service: service.to_string(),
            place: Place::of(summary),
        }
        .within(json!({
            "setting": setting.name(),
            "expected": setting.expected(),
            "example": setting.examples().get(0),
        })),
    )
}

/// A core change row's value at `field` as reads show it: never a secret, a
/// credential or a repository ID. A variable shows its text, `{"secret": true}`, or
/// `{"secret": false}` for a secret still without a value.
pub(crate) fn shown(field: &str, value: Value) -> Value {
    if field.starts_with("env.") || field.starts_with("variables.") {
        return match value.get("kind").and_then(Value::as_str) {
            Some("secret") => {
                SecretCell::from(value.get("valued") != Some(&json!(false))).to_value()
            }
            Some(_) => value.get("value").cloned().unwrap_or_default(),
            None => value,
        };
    }
    // The source: never its repository's ID or authority, nor its stored version.
    if field == "source" {
        let mut value = value;
        if let Some(fields) = value.as_object_mut() {
            for hidden in ["repositoryId", "access", "version"] {
                fields.remove(hidden);
            }
        }
        return value;
    }
    ServiceSetting::of_field(field).map_or(value.clone(), |setting| setting.shown(value))
}

/// An image Service's source, checked by core's field rules.
pub(crate) fn image_source(
    image: String,
    credentials: ServiceImageCredentials,
) -> Result<ServiceSource, RpcError> {
    let setting = ServiceSetting::Image;
    // Checked where an image is written, not where Saved State is read, so an Environment holding one from
    // before this check still opens.
    setting.validated("imageReference", json!(image))?;
    let source = ServiceSource::Image {
        version: 1,
        image,
        credentials,
    };
    let source = serde_json::to_value(source).expect("a Service source is JSON");
    setting.decode(setting.validated("source", source)?)
}
