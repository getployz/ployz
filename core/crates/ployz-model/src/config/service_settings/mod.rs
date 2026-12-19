//! The Settings a Service exposes, addressed as `SERVICE.SETTING`: each one's name,
//! label, description, default and allowed values. The Settings reference page is
//! generated from it.

use serde_json::{Value, json};

use crate::config::{
    BRANCH_MAX, COMMAND_MAX, CPU_LIMIT_MAX, DOCKERFILE_PATH_MAX, HEALTHCHECK_PATH_MAX,
    HEALTHCHECK_TIMEOUT_DEFAULT, HEALTHCHECK_TIMEOUT_MAX, IMAGE_MAX, MAX_RETRIES_MAX,
    MEM_LIMIT_MAX, PRE_DEPLOY_TIMEOUT_DEFAULT, PRE_DEPLOY_TIMEOUT_MAX, REPLICAS_MAX,
    REPOSITORY_MAX, RESTART_POLICIES, STOP_GRACE_PERIOD_DEFAULT, STOP_GRACE_PERIOD_MAX,
    STOP_SIGNALS, ServiceRestartPolicy, UPDATE_ORDERS, default_max_retries, default_replicas,
};
use crate::{MachineId, ServiceName};

#[cfg(test)]
mod reference;

/// The least GB `memLimit` takes: Docker refuses a limit under 6 MiB.
const MEM_LIMIT_MIN: f64 = 0.01;
/// A size with its unit, as `memLimit` takes one.
const MEM_LIMIT_PATTERN: &str = "^[0-9]+(\\.[0-9]+)?\\s?(MB|GB|TB|MiB|GiB|TiB)$";
/// The most patterns `watchPaths` holds.
const WATCH_PATHS: usize = 50;

/// Whether a change waits for a Deploy or takes effect at once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Apply {
    /// Saved in Working State; running Services see it after the next Deploy.
    Staged,
    /// Takes effect as soon as it is written.
    Immediate,
}

/// The sources a Setting means anything for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Needs {
    Any,
    Image,
    /// Anything built: a repository, or uploads to a Service without a source.
    Built,
    Git,
    Sourced,
    ImageFrom,
}

/// What one Setting is.
#[derive(Clone, Copy)]
pub struct Spec {
    pub name: &'static str,
    /// The dashboard's field label.
    pub label: &'static str,
    pub description: &'static str,
    pub apply: Apply,
    pub needs: Needs,
    /// What unsetting it restores for the Service named, if one is; `null` for none.
    pub default: fn(Option<&ServiceName>) -> Value,
    /// The name of what an unset value does when Ployz picks it, `Auto`; none when
    /// unset means nothing.
    pub unset: Option<&'static str>,
    /// The JSON Schema of a value: its type and allowed values or bounds.
    pub expected: fn() -> Value,
    /// One to three values it accepts.
    pub examples: fn() -> Value,
}

/// A command's schema.
fn command_line() -> Value {
    json!({ "type": "string", "pattern": "^[^\\u0000]*$", "minLength": 1, "maxLength": COMMAND_MAX })
}

fn command() -> Value {
    json!({
        "anyOf": [
            command_line(),
            { "type": "array", "items": { "type": "string" }, "minItems": 1 },
        ],
    })
}

/// One Setting of one Service. Names are the dashboard's field names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServiceSetting {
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
    /// A Git-backed Service's Deployment Policy.
    Policy(PolicySetting),
}

impl ServiceSetting {
    /// Every Setting, in the order `get` lists them.
    pub const ALL: [Self; 32] = [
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
    #[must_use]
    pub const fn spec(self) -> Spec {
        match self {
            Self::CpuLimit => Spec {
                name: "cpuLimit",
                label: "CPU limit",
                description: "Most vCPUs each replica may use. It reserves nothing, so leave the Server room. Unset means no limit.",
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
                apply: Apply::Staged,
                needs: Needs::ImageFrom,
                default: |_| Value::Null,
                unset: None,
                expected: || json!({ "type": "string", "pattern": ServiceName::PATTERN, "maxLength": 63 }),
                examples: || json!(["web"]),
            },
            Self::MaxRetries => Spec {
                name: "maxRetries",
                label: "Max retries",
                description: "How often an on-failure restart policy restarts a replica before it stays stopped.",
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
                apply: Apply::Staged,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: Some("No limit"),
                expected: || {
                    json!({
                        "anyOf": [
                            { "type": "number", "minimum": MEM_LIMIT_MIN, "maximum": MEM_LIMIT_MAX },
                            { "type": "string", "pattern": MEM_LIMIT_PATTERN },
                        ],
                    })
                },
                examples: || json!(["1GiB", "512MiB", 0.5]),
            },
            Self::Placement => Spec {
                name: "placement",
                label: "Placement",
                description: "Servers new replicas fill first or skip. Never holds one back.",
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
                apply: Apply::Staged,
                needs: Needs::Any,
                // The Service's current name, so none until a Service is named.
                default: |service| service.map_or(Value::Null, |name| json!(name)),
                unset: None,
                expected: || json!({ "type": "string", "pattern": ServiceName::PATTERN, "maxLength": 63 }),
                examples: || json!(["api", "api-v2"]),
            },
            Self::RegistryCredential => Spec {
                name: "registryCredential",
                label: "Registry credentials",
                description: "The username and secret a private image is pulled with. A new secret replaces the stored one at once; turning credentials on or off is staged, and unset keeps the stored secret for {\"secret\": true} to turn back on. Reads show {\"secret\": true}, and sending that back keeps it.",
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
                examples: || json!([json!({ "secret": true })]),
            },
            Self::Replicas => Spec {
                name: "replicas",
                label: "Replicas",
                description: "How many copies run: a number, counts by region like {\"fsn\":2}, or rows.",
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
                // ponytail: a tag, not runtime config; nothing lowers it, so a Deploy never ships it.
                apply: Apply::Immediate,
                needs: Needs::Any,
                default: |_| Value::Null,
                unset: None,
                expected: || {
                    json!({
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "pattern": ServiceName::PATTERN, "maxLength": 63 },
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
}

/// A Git-backed Service's source and build.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitSetting {
    Repository,
    Branch,
    RootDir,
    BuildMethod,
    DockerfilePath,
    BuildCommand,
}

impl GitSetting {
    /// What this Setting is: one row for each.
    #[must_use]
    pub const fn spec(self) -> Spec {
        match self {
            Self::Repository => Spec {
                name: "repository",
                label: "Repository",
                description: "The GitHub repository the Service builds, as owner/name. Ployz checks the Organization can read it; a change keeps the branch if the new repository has it, else uses its default branch.",
                apply: Apply::Staged,
                needs: Needs::Git,
                default: |_| Value::Null,
                unset: None,
                expected: || {
                    json!({
                        "type": "string",
                        "pattern": "^[A-Za-z0-9-]+/[A-Za-z0-9_.-]+$",
                        "maxLength": REPOSITORY_MAX,
                    })
                },
                examples: || json!(["acme/web"]),
            },
            Self::Branch => Spec {
                name: "branch",
                label: "Branch",
                description: "The branch the Service builds, at first the repository's default. Ployz checks it exists.",
                apply: Apply::Staged,
                needs: Needs::Git,
                default: |_| Value::Null,
                unset: None,
                expected: || json!({ "type": "string", "pattern": "^[^\\u0000]*$", "minLength": 1, "maxLength": BRANCH_MAX }),
                examples: || json!(["main"]),
            },
            Self::RootDir => Spec {
                name: "rootDir",
                label: "Root directory",
                description: "The repository directory the build starts in. Unset means the repository root.",
                apply: Apply::Staged,
                needs: Needs::Git,
                default: |_| Value::Null,
                unset: Some("/"),
                expected: || json!({ "type": "string", "pattern": "^/[A-Za-z0-9/._-]*$" }),
                examples: || json!(["/apps/web"]),
            },
            Self::BuildMethod => Spec {
                name: "buildMethod",
                label: "Build method",
                description: "How the image is built: Railpack detects it, or a Dockerfile.",
                apply: Apply::Staged,
                needs: Needs::Built,
                default: |_| json!("railpack"),
                unset: None,
                expected: || json!({ "type": "string", "enum": ["dockerfile", "railpack"] }),
                examples: || json!(["dockerfile"]),
            },
            Self::DockerfilePath => Spec {
                name: "dockerfilePath",
                label: "Dockerfile path",
                description: "The Dockerfile to build, relative to the root directory. Unset means Dockerfile.",
                apply: Apply::Staged,
                needs: Needs::Built,
                default: |_| Value::Null,
                unset: Some("Dockerfile"),
                expected: || json!({ "type": "string", "pattern": "^[^\\u0000]*$", "minLength": 1, "maxLength": DOCKERFILE_PATH_MAX }),
                examples: || json!(["docker/web.Dockerfile"]),
            },
            Self::BuildCommand => Spec {
                name: "buildCommand",
                label: "Build command",
                description: "Overrides Railpack's build command. Unset keeps detection; Dockerfiles ignore it.",
                apply: Apply::Staged,
                needs: Needs::Built,
                default: |_| Value::Null,
                unset: None,
                expected: command_line,
                examples: || json!(["npm run build"]),
            },
        }
    }
}

/// A Git-backed Service's Deployment Policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PolicySetting {
    AutoDeploy,
    WaitForCi,
    WatchPaths,
    PreferredBuilder,
}

impl PolicySetting {
    /// What this Setting is: one row for each.
    #[must_use]
    pub const fn spec(self) -> Spec {
        match self {
            Self::AutoDeploy => Spec {
                name: "autoDeploy",
                label: "Auto-deploy",
                description: "Deploy on each push to its branch through the GitHub App, or each new image of its tag. Takes effect at once.",
                apply: Apply::Immediate,
                needs: Needs::Sourced,
                default: |_| json!(true),
                unset: None,
                expected: || json!({ "type": "boolean" }),
                examples: || json!([false]),
            },
            Self::WaitForCi => Spec {
                name: "waitForCi",
                label: "Wait for CI",
                description: "Hold an auto-deploy until every GitHub check suite of the commit passes. Takes effect at once.",
                apply: Apply::Immediate,
                needs: Needs::Git,
                default: |_| json!(false),
                unset: None,
                expected: || json!({ "type": "boolean" }),
                examples: || json!([true]),
            },
            Self::WatchPaths => Spec {
                name: "watchPaths",
                label: "Watch paths",
                description: "Gitignore-style patterns of repository paths a push must change to auto-deploy; the last matching pattern wins and ! excludes. Patterns start at the repository root, whatever the root directory. Empty means any change. Takes effect at once.",
                apply: Apply::Immediate,
                needs: Needs::Git,
                default: |_| json!([]),
                unset: None,
                expected: || {
                    json!({
                        "type": "array",
                        "items": { "type": "string", "minLength": 1, "maxLength": 255 },
                        "maxItems": WATCH_PATHS,
                    })
                },
                examples: || json!([["apps/web/**", "!**/*.md"]]),
            },
            Self::PreferredBuilder => Spec {
                name: "preferredBuilder",
                label: "Preferred Builder",
                description: "Who builds this Service first: \"github\" for GitHub Actions, or a Server's Machine ID; then the Organization's Build Order, without it. Unset follows the Build Order. Applies to the next build.",
                apply: Apply::Immediate,
                needs: Needs::Git,
                default: |_| Value::Null,
                unset: Some("Auto"),
                expected: || json!({ "type": "string", "anyOf": [{ "const": "github" }, { "pattern": MachineId::PATTERN }] }),
                examples: || json!(["github"]),
            },
        }
    }
}
