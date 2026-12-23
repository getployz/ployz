//! What Ployz Cloud answers about Servers: the shapes a host returns for each
//! [`CloudQuery`](super::CloudQuery) and for an [`Act`](super::Act). Plans decode
//! these and never see a Machine directly.

use std::collections::BTreeSet;
use std::net::IpAddr;

use ployz_core::metrics::MarkerKind;
use ployz_core::{
    BuildConcurrency, MachineId, MachineStorageObservation, Namespace, Region, ServiceName,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::step::{AttemptId, Freshness, ServerName, ServerRef, Timestamp};
use ployz_core::scrub::excerpt::LogText;
use ployz_core::{DeploymentLogId, VolumeName};

/// The answer to `CloudQuery::Servers`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ServersAnswer {
    pub servers: Vec<ServerReport>,
    pub seen: Freshness,
    /// The regions the Servers are in, by their `region` label. Left out by an
    /// answerer that doesn't read labels, and of an answer narrowed to one Server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub regions: Option<BTreeSet<Region>>,
    /// The region a new Environment starts in, by the Engine's one rule for the Cluster's
    /// first Server. Left out when no region is pinned, by an answerer that doesn't read
    /// labels, and of an answer narrowed to one Server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_environment_region: Option<Region>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub adding: Option<Vec<AddingServer>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct AddingServer {
    /// Its enrollment, for `ployz server add --wait`.
    pub enrollment: String,
    /// The name it asked to join with, once it got that far.
    pub name: Option<String>,
    pub since: Timestamp,
    pub step: AddingStep,
    pub failure: Option<SetupFailure>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AddingStep {
    Installing,
    Joining,
    #[serde(other)]
    Unrecognized,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct SetupFailure {
    pub at: Timestamp,
    pub step: SetupStep,
    #[serde(default)]
    pub headline: Option<String>,
    pub error: String,
    pub blockers: Vec<SetupBlocker>,
    pub fix: Option<SetupFix>,
    #[serde(default)]
    pub fix_note: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SetupStep {
    Install,
    Enroll,
    Storage,
    Join,
    #[serde(other)]
    Unrecognized,
}

impl SetupStep {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Enroll => "enroll",
            Self::Storage => "storage",
            Self::Join => "join",
            Self::Unrecognized => "setup",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SetupFix {
    ReplaceDocker,
    #[serde(other)]
    Unrecognized,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct SetupBlocker {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub summary: Option<String>,
}

impl SetupFailure {
    #[must_use]
    pub const fn fix_flag(&self) -> Option<&'static str> {
        match self.fix {
            Some(SetupFix::ReplaceDocker) => Some("--replace-docker"),
            Some(SetupFix::Unrecognized) | None => None,
        }
    }
}

/// One Server as it last reported.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ServerReport {
    pub machine: MachineId,
    pub name: ServerName,
    pub state: ServerState,
    /// The Ployz release it runs.
    pub release: Option<String>,
    /// A newer release on its channel, if any.
    pub upgrade: Option<String>,
    pub draining: bool,
    /// Its `region` label's value, as the Server holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<String>,
    /// Every Namespace it runs containers or holds volumes for.
    pub namespaces: Vec<Namespace>,
    /// The capabilities its daemon advertises. Absent from an older answerer, and for a
    /// Server seen without them, as through a relay, so absence claims nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub capabilities: Option<BTreeSet<String>>,
    /// Absent from an older Server or answerer, which claims nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub health: Option<ployz_core::MachineHealth>,
    /// Absent from an older Server or answerer, which claims nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub memory_total_bytes: Option<u64>,
    /// Absent from an older Server or answerer, and before its first reading, which
    /// claims nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host_posture: Option<ployz_core::HostPosture>,
    pub settings: ServerSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ServerSettings {
    pub accepts_builds: bool,
    pub accepts_services: bool,
    pub accepts_ingress: bool,
    pub build_concurrency: BuildConcurrency,
    pub build_concurrency_automatic: bool,
    pub pool: Option<String>,
    #[ts(type = "string | null")]
    pub public_ip: Option<IpAddr>,
    /// What it can hold Volumes on; None when it couldn't tell.
    pub storage: Option<MachineStorageObservation>,
}

impl ServerReport {
    #[must_use]
    pub fn reference(&self) -> ServerRef {
        ServerRef {
            machine: self.machine,
            name: self.name.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ServerState {
    Online,
    Offline,
    Removing,
}

/// The answer to `CloudQuery::Containers`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ContainersAnswer {
    pub containers: Vec<ContainerReport>,
    /// The Servers asked; `seen.unanswered` names those that did not answer.
    pub servers: Vec<ServerName>,
    pub seen: Freshness,
}

/// One container of a Service, by the runtime name its containers carry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ContainerReport {
    pub server: ServerName,
    pub service: ServiceName,
    pub state: ContainerState,
    pub exit_code: Option<i64>,
    /// On an `exited` container: its Server stopped it on request, so `exit_code` is
    /// no crash. A field beside `exited`, not a state, so a reader from before it
    /// still decodes the answer and reads the exit code as it always did.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub stopped: bool,
    /// On a `running` container: it gets no requests, as after a restart that didn't
    /// finish. Starting the Service puts it back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub unrouted: bool,
    pub health: Option<Health>,
    /// Absent when the Server does not report it.
    pub restarts: Option<u32>,
    /// When a running container started, on its Server's clock. Absent when it isn't
    /// running, when the Server does not report it, and from a Cloud from before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    pub image: String,
    pub deployment: Option<DeploymentLogId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ContainerState {
    Created,
    Running,
    Restarting,
    Paused,
    Exited,
    Dead,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Starting,
    Healthy,
    Unhealthy,
}

/// The answer to `CloudQuery::Logs`: each Server's lines, already scrubbed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct LogsAnswer {
    pub servers: Vec<ServerLog>,
    pub seen: Freshness,
    /// Why each unanswered Server did not answer, and which Containers' lines each
    /// Server withheld because Ployz couldn't check their variables for secret values.
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ServerLog {
    pub server: ServerName,
    pub text: LogText,
}

/// The answer to `CloudQuery::StoredLogs`: stored lines, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct StoredLogsAnswer {
    pub lines: Vec<StoredLine>,
    pub older: OlderLines,
}

/// What Cloud holds past the oldest line it answered with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OlderLines {
    None,
    Matching,
    Unsearched { cursor: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct StoredLine {
    pub at: Timestamp,
    /// The Server's name, or its ID when Cloud no longer knows the name.
    pub server: String,
    pub service: ServiceName,
    pub text: String,
    /// Where a read that goes on past this line starts.
    pub cursor: String,
}

/// The answer to `CloudQuery::Metrics`: what `ployz metrics` prints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MetricsAnswer {
    pub since: Timestamp,
    pub until: Timestamp,
    /// Empty when no Server reported a reading in the range.
    pub metrics: Vec<MetricRow>,
    pub oom_kills: u32,
    pub exits: u32,
    /// The newest OOM kills and exits, newest first.
    pub events: Vec<MetricEvent>,
    /// Spans with no readings, and why a Server did not answer.
    pub notes: Vec<String>,
    pub seen: Freshness,
    /// For a Server: each Service with a recent reading there, in the Namespaces the
    /// credential may read. Absent for a Service, and from a Cloud from before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub services: Option<Vec<ServiceUse>>,
    /// For a Service asked `by_server`: each Server's own rows. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub by_server: Option<Vec<ServerMetricRows>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ServerMetricRows {
    pub server: ServerName,
    pub metrics: Vec<MetricRow>,
}

/// What one Service's containers on a Server use now, together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceUse {
    pub namespace: Namespace,
    /// Absent when the Config Store names no Environment for `namespace`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<NamespaceOwner>,
    pub service: ServiceName,
    /// vCPUs in use. Absent when there is no recent reading.
    pub cpu: Option<f64>,
    /// Bytes in use. Absent when there is no recent reading.
    pub memory: Option<f64>,
}

/// The Project and Environment that own a Namespace.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct NamespaceOwner {
    pub project: ployz_core::ProjectName,
    pub environment: ployz_core::EnvironmentName,
}

/// One metric over the range. A metric with no reading has none of the three.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MetricRow {
    pub metric: String,
    /// Absent when there is no recent reading.
    pub now: Option<String>,
    pub avg: Option<String>,
    pub peak: Option<String>,
    /// The same readings as numbers, for scripts. Absent with `avg`, and from a Cloud from
    /// before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub raw: Option<MetricNumbers>,
}

/// A [`MetricRow`]'s readings as numbers in one unit, unrounded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MetricNumbers {
    pub unit: MetricUnit,
    /// Absent when there is no recent reading.
    pub now: Option<f64>,
    /// The limit `now` is read against, such as a Service's memory limit. Absent when it has none.
    pub limit: Option<f64>,
    pub avg: f64,
    pub peak: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MetricUnit {
    /// vCPUs in use: 1.5 is one and a half cores.
    Cores,
    /// A fraction of the whole: 0.25 is a quarter.
    Share,
    Bytes,
    BytesPerSecond,
}

/// Something Docker did to a Service container.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct MetricEvent {
    pub at: Timestamp,
    pub server: ServerName,
    pub namespace: Namespace,
    pub service: ServiceName,
    pub deployment: Option<DeploymentLogId>,
    #[serde(flatten)]
    #[ts(flatten)]
    pub kind: MarkerKind,
}

/// The answer to `CloudQuery::Events`: Activity, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct EventsAnswer {
    pub events: Vec<ActivityEvent>,
    /// The `before` that reads the rows older than these. Absent on the last page.
    pub next: Option<String>,
}

/// One row of Activity: when, what, and who or where.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct ActivityEvent {
    pub at: Timestamp,
    pub kind: ActivityKind,
    /// A short sentence, such as `Out of memory`.
    pub text: String,
    /// The Server that saw it, or that joined or left.
    pub server: Option<String>,
    /// `project/environment`.
    pub environment: Option<String>,
    pub service: Option<String>,
    /// The Deployment's number in its Environment.
    pub deployment: Option<u64>,
    /// Who started the Deployment, on its start row, when Cloud knows.
    pub actor: Option<String>,
    /// Who staged the changes, when someone other than `actor` or an agent did.
    #[serde(default)]
    pub staged_by: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Crash,
    Health,
    Deployment,
    Server,
}

/// The answer to `CloudQuery::Copies`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct CopiesAnswer {
    pub volumes: Vec<VolumeCopies>,
    pub seen: Freshness,
}

/// Where one Volume's data is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumeCopies {
    pub volume: VolumeName,
    /// The Server with its writable copy.
    pub writer: Option<ServerRef>,
    pub mirror: Option<Mirror>,
    /// Every Mirror the writer's Server keeps, which a move or a failover can land on.
    #[serde(default)]
    pub mirrors: Vec<PlacedMirror>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct PlacedMirror {
    pub server: ServerRef,
    /// As `ployz volume ls` words it: `Live · 6 min old`, `Copying · 40%`.
    pub state: String,
    /// When its newest point was taken; none until it holds a whole copy.
    pub newest_at: Option<Timestamp>,
}

/// The answer to `CloudQuery::Backups`: one Volume's backups in the Cluster's bucket,
/// newest first, or none when no bucket is set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct BackupsAnswer {
    pub bucket: Option<String>,
    pub backups: Vec<BackupEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct BackupEntry {
    pub digest: String,
    #[ts(type = "'hourly' | 'daily' | 'weekly' | 'monthly'")]
    pub tier: String,
    pub taken_at: Timestamp,
    pub kept_until: Timestamp,
}

/// The answer to `CloudQuery::Snapshots`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct SnapshotsAnswer {
    /// The Server that writes the Volume and holds its snapshots.
    pub server: ServerName,
    pub snapshots: Vec<PlacedSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct PlacedSnapshot {
    /// The name a rollback takes.
    pub snapshot: String,
    pub kind: ployz_core::mirror::SnapshotKind,
    pub taken_at: Timestamp,
    #[ts(type = "number")]
    pub used_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Mirror {
    pub server: ServerRef,
    pub synced_at: Option<Timestamp>,
}

/// The answer to `CloudQuery::Operations`, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct OperationsAnswer {
    pub operations: Vec<Operation>,
    /// On a Server's history, its newest Drain with a verdict (done, failed, or `unknown` with
    /// an `end`), however many runs came after it. Absent when it has none, and from a Cloud
    /// from before it, whose answer holds only what `operations` lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub settled_drain: Option<Operation>,
}

/// One requested operation and how it ended so far. An [`Act`](super::Act)
/// answers with its row; the same attempt answers with the same row.
///
/// A refused act carries, in its details: `run` for the run already going,
/// `writes` when the reply was lost, `fix`, and for a release after the
/// handover `move_to`, the server the move hands the Volume to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Operation {
    pub attempt: AttemptId,
    /// What was asked, in words, e.g. `restart web`.
    pub run: String,
    pub state: RunState,
    /// On an `unknown` run, how it ended, when Cloud knows. A field beside
    /// `unknown`, not a state, so a reader from before it still decodes the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub end: Option<UnknownEnd>,
    pub requested_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub reason: Option<String>,
    pub servers: Vec<Leg>,
    /// Services a drain left in place, and why.
    pub kept: Vec<Kept>,
    pub unanswered: Vec<ServerName>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Accepted,
    Running,
    Done,
    Failed,
    Unknown,
    /// A Deploy replaced the container before the step ran.
    Superseded,
}

impl RunState {
    #[must_use]
    pub const fn ended(self) -> bool {
        !matches!(self, Self::Accepted | Self::Running)
    }
}

/// How a run Cloud has no verdict on ended. Either way it may have done anything.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UnknownEnd {
    /// Cloud lost track of the run, or got no answer in time.
    Lost,
    /// The run was cancelled while it worked.
    Interrupted,
}

/// What one Server did for an operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Leg {
    pub server: ServerName,
    pub stopped: Option<Receipt>,
    pub started: Option<Receipt>,
    pub reason: Option<String>,
}

/// Whether a Server confirmed a step. A missing receipt is `unknown`, never `no`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Receipt {
    Yes,
    No,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct Kept {
    pub service: ServiceName,
    pub why: String,
}

/// The answer to `CloudQuery::GithubConnection`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct GithubAnswer {
    /// Whether GitHub is connected.
    #[serde(default)]
    pub connected: bool,
    /// The repositories Ployz may read, as `owner/name`.
    #[serde(default)]
    pub repositories: Vec<String>,
    /// The page that connects more.
    #[serde(default)]
    pub connect_at: Option<String>,
    /// Whether each repository Ployz builds holds the workflow Ployz offers it on its default
    /// branch; none when GitHub couldn't be checked.
    #[serde(default)]
    pub workflows: Option<Vec<GithubWorkflow>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct GithubWorkflow {
    pub repository: String,
    pub workflow: WorkflowReadiness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowReadiness {
    Ready,
    Outdated,
    SetupNeeded,
    NoPermission,
}
