//! The step machine's vocabulary: what a tool asks for, what it writes, and the
//! keys that make a retried write land once.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ployz_core::{
    BuildConcurrencyUpdate, LogLevel, MachineId, MachineLogService, MachineName, Namespace,
    RpcError, ServiceName,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;
use uuid::Uuid;

use super::LineCap;
use super::machine::Stop;
use super::published::CommandRun;
use super::refusal::{Refusal, ToolResult};
use ployz_store::{
    Command, DeploymentId, EnvironmentId, EnvironmentRef, Query, VolumeId, VolumeName,
};
use ployz_store::{GithubFileQuery, GithubTreeQuery};

/// A Server's name. Machine names stand in until Servers get their own.
pub type ServerName = MachineName;

/// One ask's answer as it crosses a process boundary, in the order the asks came.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Value(Value),
    Error(RpcError),
}

impl From<Answer> for Result<Value, RpcError> {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Value(value) => Ok(value),
            Answer::Error(error) => Err(error),
        }
    }
}

/// What a tool needs next, or what it answered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    /// Answer every ask, in order, then resume.
    Read { asks: Vec<Ask> },
    /// Run the one write, then resume with its answer.
    Write { write: Box<Write> },
    /// Sleep `ms`, answer every ask in `then`, then resume.
    Wait { ms: u32, then: Vec<Ask> },
    /// The answer; the call is over, so don't resume.
    Done { result: ToolResult },
}

/// The one right to write in a call. Only [`WriteSlot::spend`] builds a
/// [`Step::Write`], and a call holds one slot.
#[derive(Debug)]
pub struct WriteSlot(());

impl WriteSlot {
    pub(crate) fn new() -> Self {
        Self(())
    }

    /// The write step, spending the slot.
    pub(crate) fn spend(self, write: Write) -> Step {
        Step::Write {
            write: Box::new(write),
        }
    }
}

/// One read a step needs answered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "at", content = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// A Config Store query.
    Store(Query),
    /// A question only Cloud answers.
    Cloud(CloudQuery),
    /// A published command that changes nothing.
    Command(CommandRun),
    /// The online template catalog, which the host reads.
    Catalog(CatalogQuery),
}

/// A read of the online template catalog: its index, or one template's latest spec.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "query", rename_all = "snake_case", deny_unknown_fields)]
pub enum CatalogQuery {
    /// The templates there are: a `TemplateIndex`.
    Index,
    /// Template `id`'s latest version, as `variant` or its default variant: a `TemplateSpec`.
    Template {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        variant: Option<String>,
    },
}

/// The one write a call may make.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "at", content = "write", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "one write per tool call, matched by its Store command in place"
)]
pub enum Write {
    /// A Config Store command.
    Store(Command),
    /// An operation Cloud runs on Servers.
    Act(Act),
    Command(CommandRun),
}

/// A question Cloud answers from GitHub or from its Servers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "query", rename_all = "snake_case", deny_unknown_fields)]
pub enum CloudQuery {
    GithubTree(GithubTreeQuery),
    GithubFile(GithubFileQuery),
    GithubConnection {
        #[serde(default)]
        workflows: bool,
    },
    GithubBranches {
        repository: String,
    },
    /// A branch's newest commits, the repository's default branch when none is named.
    GithubCommits {
        repository: String,
        branch: Option<String>,
    },
    Servers {
        only: Option<ServerName>,
    },
    Containers {
        namespace: Namespace,
        service: Option<ServiceName>,
    },
    Logs(LogsQuery),
    StoredLogs(StoredLogsQuery),
    ServerLogs(ServerLogsQuery),
    Metrics(MetricsQuery),
    Copies {
        namespace: Namespace,
        volume: Option<VolumeName>,
    },
    /// One deployed Volume's snapshots on the Server that writes it, newest first.
    Snapshots {
        namespace: Namespace,
        volume: VolumeName,
    },
    Backups {
        namespace: Namespace,
        volume: VolumeName,
    },
    Operations(OperationsQuery),
    Events(EventsQuery),
    /// What the Organization's rules decide for this agent's deploy to `environment`, one
    /// that `destroys` something or not.
    DeployDecision {
        environment: EnvironmentRef,
        destroys: bool,
    },
}

/// A page of Activity: the crashes, healthcheck changes, Deployments and Servers joining
/// or leaving that Cloud keeps, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct EventsQuery {
    /// Keep only this Environment's rows. Servers belong to no Environment, so it leaves
    /// them out.
    pub namespace: Option<Namespace>,
    /// Keep only this Service's crashes and healthcheck changes, by the runtime name its
    /// containers carry, beside its Environment's Deployments. Needs `namespace`.
    pub service: Option<ServiceName>,
    pub since: Option<Timestamp>,
    /// The `next` of the page before, for the rows older than it.
    pub before: Option<String>,
    /// At most 200.
    pub limit: u8,
}

/// Log lines of one Service's containers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct LogsQuery {
    pub namespace: Namespace,
    pub service: ServiceName,
    pub deployment: Option<DeploymentId>,
    pub server: Option<ServerRef>,
    pub lines: LineCap,
    #[ts(type = "{ secs: number, nanos: number } | null")]
    pub since: Option<Duration>,
    /// Keep only lines at these levels; empty keeps every line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<LogLevel>>")]
    pub levels: Vec<LogLevel>,
}

/// The log lines Cloud stored for an Environment's Services, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct StoredLogsQuery {
    pub namespace: Namespace,
    pub service: Option<ServiceName>,
    pub server: Option<ServerRef>,
    /// Keep only lines holding this text, ignoring case.
    pub search: Option<String>,
    /// Keep only lines at these levels; empty keeps every line.
    pub levels: Vec<LogLevel>,
    pub since: Option<Moment>,
    pub before: Option<Moment>,
    pub cursor: Option<String>,
    pub lines: LineCap,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Moment {
    MinutesAgo { minutes: u32 },
    At { at: Timestamp },
}

/// Log lines a Server's own process wrote: the Ployz daemon or Docker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ServerLogsQuery {
    pub process: MachineLogService,
    pub server: Option<ServerRef>,
    pub lines: LineCap,
    #[ts(type = "{ secs: number, nanos: number } | null")]
    pub since: Option<Duration>,
}

/// CPU, memory, network and disk of one Service or Server, and what Docker did
/// to the Service's containers, from `since` until the Servers are read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct MetricsQuery {
    pub subject: MetricsSubject,
    pub since: MetricsSince,
    /// Keep only this Deployment's OOM kills and exits.
    pub deployment: Option<DeploymentId>,
    /// Where the range ends; None ends it when Cloud reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub until: Option<Moment>,
    /// For a Service, also each Server's own readings.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub by_server: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MetricsSubject {
    /// `service` is the runtime name its containers carry.
    Service {
        namespace: Namespace,
        service: ServiceName,
    },
    Server {
        server: ServerRef,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MetricsSince {
    MinutesAgo { minutes: u32 },
    At { at: Timestamp },
}

/// Recent operations on one subject.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct OperationsQuery {
    pub subject: Subject,
    pub attempt: Option<AttemptId>,
    pub limit: u8,
}

/// What an operation ran on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Subject {
    Server {
        machine: MachineId,
    },
    Service {
        environment: EnvironmentId,
        service: ServiceName,
    },
    Volume {
        volume: VolumeId,
    },
    Leftover {
        namespace: Namespace,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "action", content = "value")]
pub enum LabelChange {
    Set(String),
    Clear,
}

/// A Server by ID, with the name it had when the call read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ServerRef {
    pub machine: MachineId,
    pub name: ServerName,
}

/// An operation Cloud runs once per attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Act {
    pub attempt: AttemptId,
    pub digest: BodyDigest,
    pub action: Action,
    /// The approval a refusal named, once the member said yes to what the act
    /// destroys. Cloud runs the act only while its plan still has that digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approved: Option<String>,
}

/// What an [`Act`] does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Service {
        environment: EnvironmentId,
        service: ServiceName,
        only: Option<ServerRef>,
        verb: ServiceVerb,
    },
    Drain {
        server: ServerRef,
    },
    Upgrade {
        server: ServerRef,
    },
    /// Every Server behind the Release Channel, one at a time, as the dashboard's Upgrade.
    UpgradeBehind,
    SetServer {
        server: ServerRef,
        accepts_builds: Option<bool>,
        accepts_services: Option<bool>,
        accepts_ingress: Option<bool>,
        build_concurrency: BuildConcurrencyUpdate,
        /// Absent keeps the Server's region.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        region: Option<LabelChange>,
        /// Absent keeps the Server's pool.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pool: Option<LabelChange>,
    },
    Clean {
        leftover: Namespace,
        loss: Option<AcceptedLoss>,
    },
    RemoveServer {
        server: ServerRef,
        loss: Option<AcceptedLoss>,
    },
    ForgetServer {
        server: ServerRef,
    },
    Volume {
        volume: VolumeId,
        run: VolumeRun,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ServiceVerb {
    Restart,
    Start,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "run", rename_all = "snake_case", deny_unknown_fields)]
pub enum VolumeRun {
    Mirror {
        to: ServerRef,
    },
    Sync {
        full: bool,
    },
    Move {
        to: ServerRef,
    },
    Release {
        loss: Option<AcceptedLoss>,
    },
    RemoveMirror {
        loss: Option<AcceptedLoss>,
    },
    Restore {
        from: ServerRef,
    },
    /// Set a deployed Volume's size limit on every Server that holds a copy.
    Resize {
        maximum_bytes: ployz_core::ProvisionedVolumeMaximumBytes,
    },
    /// Restore the snapshot named `snapshot` into a new Volume mounted in its place. A
    /// person signs it, so it runs only from their approval.
    Rollback {
        snapshot: String,
    },
    BackUp,
}

/// Volumes whose data a caller accepted losing, bound to the version it read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AcceptedLoss {
    pub volumes: Vec<String>,
    pub version: String,
}

impl AcceptedLoss {
    /// The loss a call accepted: none when it names no Volume.
    ///
    /// # Errors
    /// `invalid_argument` on `version` when Volumes come without one.
    pub(crate) fn from_input(
        volumes: Vec<String>,
        version: Option<String>,
    ) -> Result<Option<Self>, Stop> {
        if volumes.is_empty() {
            return Ok(None);
        }
        let Some(version) = version else {
            return Err(Refusal::invalid(
                "Accepting Volume loss needs the version the refusal named",
                "version",
            )
            .into());
        };
        Ok(Some(Self { volumes, version }))
    }
}

/// Refuse loss accepted without the version a confirmation handed back.
pub(crate) fn version_for_loss(
    accept: &[VolumeName],
    version: Option<&String>,
) -> Result<(), Stop> {
    AcceptedLoss::from_input(
        accept.iter().map(ToString::to_string).collect(),
        version.cloned(),
    )
    .map(drop)
}

/// Who asks a human, if anyone.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    Never,
    Store,
    Cloud,
}

impl Gate {
    /// What a tool that may ask a human ends its description with; the rest say nothing.
    #[must_use]
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::Never => "",
            Self::Store | Self::Cloud => "May need a person.",
        }
    }
}

/// The caller's key for one intended write: the same key lands it once.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RequestKey(String);

impl RequestKey {
    /// The fewest characters a key has.
    pub const MIN: usize = 8;
    /// The most characters a key has.
    pub const MAX: usize = 64;
    /// What a tool's schema says a key looks like: [`Self::MIN`] to
    /// [`Self::MAX`] letters, digits, `_` or `-`. A test holds it to those.
    pub const PATTERN: &'static str = "^[A-Za-z0-9_-]{8,64}$";

    /// A key of 8 to 64 letters, digits, `_` or `-`.
    ///
    /// # Errors
    /// Why anything else is not a key.
    pub fn parse(key: impl Into<String>) -> Result<Self, &'static str> {
        let key = key.into();
        let fits = (Self::MIN..=Self::MAX).contains(&key.len())
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        match fits {
            true => Ok(Self(key)),
            false => Err("A request key is 8 to 64 letters, digits, '_' or '-'"),
        }
    }

    /// The caller's key, else one derived from the transport's call key, so a
    /// replayed call keeps its key.
    #[must_use]
    pub fn effective(given: Option<Self>, call_key: &str) -> Self {
        given.unwrap_or_else(|| {
            let digest = ring::digest::digest(&ring::digest::SHA256, call_key.as_bytes());
            let mut text = URL_SAFE_NO_PAD.encode(digest.as_ref());
            text.truncate(22);
            Self(text)
        })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RequestKey {
    type Error = String;

    fn try_from(key: String) -> Result<Self, String> {
        Self::parse(key).map_err(str::to_owned)
    }
}

impl From<RequestKey> for String {
    fn from(key: RequestKey) -> Self {
        key.0
    }
}

/// One attempt at a write, the same for every retry with the same key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "string")]
pub struct AttemptId(Uuid);

impl AttemptId {
    /// The ID for `tool` under `key`, as Cloud's `uuidFrom` derives it.
    #[must_use]
    pub fn derive(tool: &str, key: &RequestKey) -> Self {
        let seed = format!("{tool}:{}", key.as_str());
        let digest = ring::digest::digest(&ring::digest::SHA256, seed.as_bytes());
        let bytes = digest
            .as_ref()
            .get(..16)
            .and_then(|head| <[u8; 16]>::try_from(head).ok())
            .unwrap_or_default();
        // Version 8 with the RFC 4122 variant: the bits `uuidFrom` sets.
        Self(uuid::Builder::from_custom_bytes(bytes).into_uuid())
    }
}

impl std::fmt::Display for AttemptId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The SHA-256 of a call's canonical input, without its wait, key and approval: a
/// reused key with another body is a conflict.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct BodyDigest([u8; 32]);

impl BodyDigest {
    #[must_use]
    pub fn of(tool: &str, input: &Value) -> Self {
        let mut input = canonical(input);
        if let Value::Object(fields) = &mut input {
            fields.remove("wait_seconds");
            fields.remove("request_key");
            fields.remove("approve");
        }
        let body = format!("{tool}\n{input}");
        let digest = ring::digest::digest(&ring::digest::SHA256, body.as_bytes());
        let mut bytes = [0_u8; 32];
        bytes.copy_from_slice(digest.as_ref());
        Self(bytes)
    }
}

impl TryFrom<String> for BodyDigest {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let bytes = hex::decode(text).map_err(|_| "a hex SHA-256".to_owned())?;
        bytes
            .try_into()
            .map(Self)
            .map_err(|_| "a hex SHA-256".to_owned())
    }
}

impl From<BodyDigest> for String {
    fn from(digest: BodyDigest) -> Self {
        hex::encode(digest.0)
    }
}

/// `value` with every object's keys sorted.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            let mut sorted = fields.iter().collect::<Vec<_>>();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(
                sorted
                    .into_iter()
                    .map(|(key, value)| (key.clone(), canonical(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
    }
}

/// Seconds since the Unix epoch.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct Timestamp(pub i64);

/// How fresh an answer from Servers is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Freshness {
    pub seen_by: Option<ServerName>,
    pub observed_at: Option<Timestamp>,
    pub read_at: Timestamp,
    pub age_seconds: Option<u32>,
    pub from: Source,
    pub unanswered: Vec<ServerName>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Server,
    CloudCache,
}

/// What a human does to unblock a refusal, when no tool can.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "fix", rename_all = "snake_case")]
#[ts(rename = "ToolFix")]
pub enum Fix {
    UseCloud,
    ConnectServers,
    OpenDashboard {
        page: DashboardPage,
    },
    UpdateClient,
    ServerRemove {
        server: ServerName,
    },
    /// A person opens `url` and signs in to claim the agent's Organization.
    Claim {
        url: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DashboardPage {
    Projects,
    Environments,
    Variables,
    Servers,
    Github,
}

#[cfg(test)]
#[path = "step_tests.rs"]
mod tests;
