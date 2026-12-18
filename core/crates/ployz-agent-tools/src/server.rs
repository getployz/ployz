//! Tools on Servers: show them, read their own logs, set their policy, drain, upgrade, clean a
//! leftover, remove or forget one.

use std::collections::BTreeMap;

use ployz_core::{BuildConcurrency, BuildConcurrencyUpdate, Namespace, RpcErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::ToolId;
use super::act::{Run, latest, operate, operations, resolve, roster, server_show, servers};
use super::cloud::{
    AddingServer, ContainersAnswer, MetricRow, MetricsAnswer, Operation, OperationsAnswer,
    RunState, ServerReport, ServerState, ServersAnswer, UnknownEnd,
};
use super::input::tool_input;
use super::machine::{Cx, Effect, Reach, Stop, Tool, store};
use super::refusal::{Call, Refusal};
use super::step::{
    AcceptedLoss, Action, Ask, CloudQuery, Gate, LabelChange, MetricsQuery, MetricsSince,
    MetricsSubject, RequestKey, ServerName, Subject,
};
use ployz_store::catalog::NODE_NAME;
use ployz_store::did_you_mean;
use ployz_store::followup::FollowUp;
use ployz_store::{NamespacesQuery, NamespacesView, OwnedNamespace, RegionMove, Seat};

const BUILDS: &str = "^(auto|[0-9]+)$";
const SETTABLE: [&str; 6] = [
    "accepts_builds",
    "accepts_services",
    "accepts_ingress",
    "build_concurrency",
    "region",
    "pool",
];

/// How many of a Server's runs `server_show` reads to find its newest Drain under later ones,
/// from a Cloud that doesn't name it.
const RUNS_READ: u8 = 20;

/// How a Drain ended, once it says: it drained the Server, or `failed_drain.outcome` names why
/// it didn't.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum DrainVerdict {
    Drained,
    Failed,
    Lost,
    Interrupted,
}

/// A Drain with no verdict yet or ever (accepted, running, superseded, or unknown with no end
/// Cloud names) has none.
const fn drain_verdict(operation: &Operation) -> Option<DrainVerdict> {
    match (operation.state, operation.end) {
        (RunState::Done, _) => Some(DrainVerdict::Drained),
        (RunState::Failed, _) => Some(DrainVerdict::Failed),
        (RunState::Unknown, Some(UnknownEnd::Lost)) => Some(DrainVerdict::Lost),
        (RunState::Unknown, Some(UnknownEnd::Interrupted)) => Some(DrainVerdict::Interrupted),
        (RunState::Accepted | RunState::Running | RunState::Superseded, _)
        | (RunState::Unknown, None) => None,
    }
}

/// The Server's newest Drain with a verdict, as Cloud names it, else as `page` lists it, when it
/// drained nothing and a later run took `latest`, with its `outcome`. A Drain with no verdict
/// neither clears nor replaces an older one.
fn failed_drain(page: &OperationsAnswer) -> Option<Value> {
    let (drain, verdict) = match &page.settled_drain {
        Some(drain) => (drain, drain_verdict(drain)?),
        None => page
            .operations
            .iter()
            .filter(|operation| operation.run.starts_with("drain "))
            .find_map(|operation| drain_verdict(operation).map(|verdict| (operation, verdict)))?,
    };
    let shown_as_latest = page
        .operations
        .first()
        .is_some_and(|latest| latest.attempt == drain.attempt);
    match verdict {
        DrainVerdict::Drained => None,
        DrainVerdict::Failed | DrainVerdict::Lost | DrainVerdict::Interrupted => (!shown_as_latest)
            .then(|| {
                let mut shown = latest(drain);
                if let Some(fields) = shown.as_object_mut() {
                    fields.insert("outcome".to_owned(), json!(verdict));
                }
                shown
            }),
    }
}

tool_input! {
    pub(crate) struct ServerAdd {
        /// The region it joins, e.g. `syd`. Omit for the default.
        #[serde(default, deserialize_with = "ployz_store::deserialize_optional_key")]
        #[schemars(with = "Option<String>", example = &"syd")]
        region: Option<ployz_core::Region>,
    }
}

impl Tool for ServerAdd {
    const NAME: &'static str = "server_add";
    const STATUS: ToolId = ToolId::ServerShow;
    const TITLE: &'static str = "Add a Server";
    const DESCRIPTION: &'static str = "The command a person runs to add a Server to a region. With no region it joins the default one. Nothing changes until they run it. server_show lists Servers still being added, with how a failed run ended. When it names --replace-docker, the person may rerun the same command with that flag to replace the Server's distro Docker, only if they agree; never run it yourself.";
    const EFFECT: Effect = Effect::Read;
    const REACH: Reach = Reach::Anywhere;

    fn example() -> Value {
        json!({ "region": "syd" })
    }

    fn plan(self, _cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let region = self.region.clone().unwrap_or_default();
        let command = FollowUp::ServerAdd {
            region: self.region,
        }
        .cli();
        Ok(json!({ "command": command, "region": region }))
    }
}

/// Every Namespace the Servers run with the Environment that owns it, if one does.
fn owners(view: &NamespacesView) -> BTreeMap<&Namespace, &OwnedNamespace> {
    view.namespaces
        .iter()
        .map(|owned| (&owned.namespace, owned))
        .collect()
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerShow {
    /// Server name, e.g. `web-1`. Omit for every Server.
    #[serde(default)]
    #[schemars(with = "Option<String>", pattern(NODE_NAME))]
    server: Option<ServerName>,
}

impl Tool for ServerShow {
    const NAME: &'static str = "server_show";
    const STATUS: ToolId = ToolId::ServerShow;
    const TITLE: &'static str = "Show Servers";
    const DESCRIPTION: &'static str = "Show your Servers, or one: state, release and any newer one, settings, host facts, the Environments running there, leftovers no Environment owns and the latest operation, and a failed, lost or interrupted Drain a later operation hides. One named Server also shows each Service's use and its disk. Also Servers still being added and how a failed run ended. Also the Organization's upgrade policy: its Release Channel and whether Servers upgrade on their own.";
    const EFFECT: Effect = Effect::Read;
    const REACH: Reach = Reach::CloudOnly { local_next: None };

    fn example() -> Value {
        json!({ "server": "web-1" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let policy = cx.command(POLICY_SHOW, json!({}));
        let mut answers = cx
            .read(vec![store(&NamespacesQuery {})?, servers(), policy])?
            .into_iter();
        let owned = cx.view::<NamespacesQuery>(answers.next())?;
        let mut answer = match &self.server {
            Some(_) => roster(cx, answers.next())?,
            None => cx.cloud::<ServersAnswer>(answers.next())?,
        };
        let policy = cx.cloud::<Value>(answers.next())?;
        if let Some(name) = &self.server {
            let machine = resolve(&answer, name, "server", false)?.machine;
            answer.servers.retain(|server| server.machine == machine);
        }
        let asks = answer
            .servers
            .iter()
            .map(|server| {
                operations(
                    Subject::Server {
                        machine: server.machine,
                    },
                    RUNS_READ,
                )
            })
            .collect::<Vec<_>>();
        let usage = match (&self.server, answer.servers.first()) {
            (Some(_), Some(server)) => {
                let mut asks = asks;
                asks.push(Ask::Cloud(CloudQuery::Metrics(MetricsQuery {
                    subject: MetricsSubject::Server {
                        server: server.reference(),
                    },
                    since: MetricsSince::MinutesAgo {
                        minutes: USAGE_MINUTES,
                    },
                    deployment: None,
                    until: None,
                    by_server: false,
                })));
                let mut read = cx.read(asks)?;
                let usage = match read.pop() {
                    Some(Ok(answer)) => serde_json::from_value::<MetricsAnswer>(answer)
                        .map_err(|_| "Ployz Cloud answered in an unknown shape".to_owned()),
                    Some(Err(error)) => Err(error.message),
                    None => Err("A read came back short".to_owned()),
                };
                (read, Some(usage))
            }
            _ if asks.is_empty() => (Vec::new(), None),
            _ => (cx.read(asks)?, None),
        };
        let (latest_runs, usage) = usage;
        let owners = owners(&owned);
        let shown = answer
            .servers
            .iter()
            .zip(latest_runs.into_iter().map(Some).chain(std::iter::repeat_with(|| None)))
            .map(|(server, run)| {
                let page = run
                    .map(|run| cx.cloud::<OperationsAnswer>(Some(run)))
                    .transpose()?;
                let (runs, leftovers): (Vec<_>, Vec<_>) = server
                    .namespaces
                    .iter()
                    .partition(|namespace| owners.contains_key(namespace));
                Ok(json!({
                    "server": server.name.as_str(),
                    "state": server.state,
                    "release": server.release,
                    "upgrade": server.upgrade,
                    "draining": server.draining,
                    "runs": runs
                        .iter()
                        .filter_map(|namespace| owners.get(namespace))
                        .map(|owned| format!("{}/{}", owned.project, owned.environment))
                        .collect::<Vec<_>>(),
                    "leftovers": leftovers.iter().map(|namespace| namespace.as_str()).collect::<Vec<_>>(),
                    "latest": page
                        .as_ref()
                        .and_then(|page| page.operations.first())
                        .map(latest),
                    "failed_drain": page.as_ref().and_then(failed_drain),
                    "settings": server.settings,
                    "host": host(server),
                    "region": server.region,
                    "running_here": usage.as_ref().and_then(|usage| usage.as_ref().ok()).map(|usage| &usage.services),
                    "disk": usage.as_ref().and_then(|usage| usage.as_ref().ok()).map(|usage| disk(&usage.metrics)),
                    "usage_unread": usage.as_ref().and_then(|usage| usage.as_ref().err()),
                    "usage_notes": usage.as_ref().and_then(|usage| usage.as_ref().ok()).map(|usage| &usage.notes),
                }))
            })
            .collect::<Result<Vec<_>, Stop>>()?;
        let adding = match self.server {
            Some(_) => Vec::new(),
            None => answer.adding.unwrap_or_default(),
        };
        let next = (answer.servers.is_empty() && adding.is_empty()).then_some(NO_SERVERS_NEXT);
        Ok(json!({
            "servers": shown,
            "adding": adding.iter().map(adding_server).collect::<Vec<_>>(),
            "seen": answer.seen,
            "upgrade_policy": policy,
            "next": next,
        }))
    }
}

const USAGE_MINUTES: u32 = 5;

/// A Server still being added, with how its latest run failed and the command that fixes it,
/// for the person to run.
fn adding_server(adding: &AddingServer) -> Value {
    json!({
        "enrollment": adding.enrollment,
        "name": adding.name,
        "since": adding.since,
        "step": adding.step,
        "failure": adding.failure.as_ref().map(|failure| json!({
            "step": failure.step,
            "error": failure.error,
            "blockers": failure.blockers,
            "at": failure.at,
            "next": match failure.fix_flag() {
                Some(flag) => format!("Ask the person to run the same install command again on the Server with {flag} added, if they agree to replace its Docker. Never run it yourself."),
                None => "Ask the person to fix what it names and run the same install command again on the Server.".to_owned(),
            },
        })),
    })
}

fn host(server: &ServerReport) -> Value {
    let mut host = serde_json::to_value(server.host_posture.clone().unwrap_or_default())
        .unwrap_or_else(|_| json!({}));
    if let (Some(memory), Some(host)) = (server.memory_total_bytes, host.as_object_mut()) {
        host.insert("memory_total_bytes".into(), memory.into());
    }
    host
}

fn disk(metrics: &[MetricRow]) -> Vec<Value> {
    metrics
        .iter()
        .filter(|row| DISK_ROWS.contains(&row.metric.as_str()))
        .map(|row| json!({ "part": row.metric, "now": row.now }))
        .collect()
}

const DISK_ROWS: [&str; 8] = [
    "Disk",
    "Volumes",
    "Mirrors",
    "Images",
    "Build cache",
    "Logs and metrics",
    "System logs",
    "Other",
];

/// What an Organization with no Servers does next; its agent can't add one.
const NO_SERVERS_NEXT: &str = "Add a server from a terminal; staging still works without one.";

/// An act on one Server that answers, by name.
fn on_server(
    cx: &mut Cx<'_>,
    name: &ServerName,
    action: impl FnOnce(super::step::ServerRef) -> Action,
    key: (Option<RequestKey>, Option<String>),
    wait_seconds: u32,
) -> Result<Value, Stop> {
    let mut answers = cx.read(vec![servers()])?.into_iter();
    let answer = roster(cx, answers.next())?;
    let server = resolve(&answer, name, "server", true)?;
    let run = Run {
        at: server.name.as_str().to_owned(),
        action: action(server.reference()),
        subject: Subject::Server {
            machine: server.machine,
        },
        read: server_show(Some(name)),
    };
    operate(cx, run, key, wait_seconds)
}

tool_input! {
    pub(crate) struct ServerDrain {
        /// Server name, e.g. `web-2`. It must be answering.
        #[schemars(with = "String", pattern(NODE_NAME))]
        server: ServerName,
        @wait,
        @key,
        @approve,
    }
}

impl Tool for ServerDrain {
    const NAME: &'static str = "server_drain";
    const STATUS: ToolId = ToolId::ServerShow;
    const TITLE: &'static str = "Drain a Server";
    const DESCRIPTION: &'static str = "Move Services off a Server right away and stop it accepting new ones. A Service with a Volume there stays. A Service that runs on every Server stops running there. Returns the run and what stayed.";
    const GATE: Gate = Gate::Cloud;
    // A second call joins the Drain still running, and after it finds nothing
    // left to move.
    const EFFECT: Effect = Effect::Remove { idempotent: true };
    const REACH: Reach = Reach::CloudOnly { local_next: None };

    fn example() -> Value {
        json!({ "server": "web-2", "wait_seconds": 120 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let drain = |server| Action::Drain { server };
        on_server(
            cx,
            &self.server,
            drain,
            (self.request_key, self.approve),
            self.wait_seconds,
        )
    }
}

tool_input! {
    pub(crate) struct ServerSet {
        /// Server name, e.g. `db-1`. It must be answering. Leave out to change the upgrade policy.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        server: Option<ServerName>,
        /// Whether builds run there. Omit to keep it.
        #[serde(default)]
        accepts_builds: Option<bool>,
        /// Whether Services are placed there. With false, what runs stays until a Drain or the next deploy moves it. Omit to keep it.
        #[serde(default)]
        accepts_services: Option<bool>,
        /// false turns web traffic off there. true fails: a human turns it on from the dashboard or a terminal.
        #[serde(default)]
        accepts_ingress: Option<bool>,
        /// How many builds run there at once: a count from 1 to 255, e.g. `4`, or `auto` to let Ployz choose.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(BUILDS))]
        build_concurrency: Option<String>,
        /// Region, e.g. `fsn`; `""` clears it.
        #[serde(default)]
        region: Option<String>,
        /// Pool, e.g. `boat`; `""` clears it.
        #[serde(default)]
        pool: Option<String>,
        /// The Release Channel every Server of the Organization follows. Leave out server with it.
        #[serde(default)]
        release_channel: Option<ReleaseChannel>,
        /// Whether every Server of the Organization upgrades on its own. Turning it on starts a Rollout over the Servers that are behind. Leave out server with it.
        #[serde(default)]
        automatic_upgrades: Option<bool>,
        /// true once the member accepts the moves a refusal listed.
        #[serde(default)]
        accept_moves: bool,
        @key,
        @approve,
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum ReleaseChannel {
    Stable,
    Beta,
}

const POLICY_SHOW: &str = "server_upgrade_policy_show";
const POLICY_SET: &str = "server_upgrade_policy_set";

impl Tool for ServerSet {
    const NAME: &'static str = "server_set";
    const STATUS: ToolId = ToolId::ServerShow;
    const TITLE: &'static str = "Change a Server or the upgrade policy";
    const DESCRIPTION: &'static str = "Change what a Server accepts right away: builds and how many at once, Services, web traffic, region, pool. A region that moves Services off it is refused first, listing them. Turning web traffic off on the last Server serving your domains asks a human to approve. Without a server, change the Organization's upgrade policy instead: its Release Channel and whether Servers upgrade on their own, at once.";
    const GATE: Gate = Gate::Cloud;
    // The same values set again leave the Server's policy as it is.
    const EFFECT: Effect = Effect::Change { idempotent: true };
    const REACH: Reach = Reach::CloudOnly { local_next: None };

    fn example() -> Value {
        json!({ "server": "db-1", "accepts_ingress": false })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let Some(server) = self.server else {
            if self.release_channel.is_none() && self.automatic_upgrades.is_none() {
                return Err(Refusal::invalid(
                    "Name the server to change, or give release_channel or automatic_upgrades",
                    "server",
                )
                .into());
            }
            if self.accepts_builds.is_some()
                || self.accepts_services.is_some()
                || self.accepts_ingress.is_some()
                || self.build_concurrency.is_some()
                || self.region.is_some()
                || self.pool.is_some()
            {
                return Err(Refusal::invalid(
                    "Those settings are a Server's: name the server",
                    "server",
                )
                .into());
            }
            let mut change = serde_json::Map::new();
            if let Some(channel) = self.release_channel {
                change.insert("channel".into(), json!(channel));
            }
            if let Some(automatic) = self.automatic_upgrades {
                change.insert("automatic".into(), json!(automatic));
            }
            let policy = cx.run_command(POLICY_SET, Value::Object(change))?;
            return Ok(json!({ "upgrade_policy": policy }));
        };
        if self.release_channel.is_some() || self.automatic_upgrades.is_some() {
            return Err(Refusal::invalid(
                "The upgrade policy is the Organization's: leave out server to change it",
                "server",
            )
            .into());
        }
        if self.accepts_ingress == Some(true) {
            return Err(Refusal::invalid(
                format!(
                    "Turn web traffic on from the Server page or the terminal: \
                     `ployz server set {server} --accepts-ingress=true`"
                ),
                "accepts_ingress",
            )
            .into());
        }
        let build_concurrency = match self.build_concurrency.as_deref() {
            None => BuildConcurrencyUpdate::Keep,
            Some("auto") => BuildConcurrencyUpdate::Automatic,
            Some(builds) => BuildConcurrencyUpdate::Set(
                BuildConcurrency::parse(builds)
                    .map_err(|error| Refusal::invalid(error.to_string(), "build_concurrency"))?,
            ),
        };
        let region = match self.region.as_deref().map(str::trim) {
            None => None,
            Some("") => Some(LabelChange::Clear),
            Some(region) => Some(LabelChange::Set(
                ployz_core::Region::parse(region)
                    .map_err(|_| Refusal::invalid(ployz_core::Region::KEY_RULE, "region"))?
                    .to_string(),
            )),
        };
        let pool = match self.pool.as_deref().map(str::trim) {
            None => None,
            Some("") => Some(LabelChange::Clear),
            Some(pool) => Some(LabelChange::Set(
                ployz_core::Pool::parse(pool)
                    .map_err(|error| Refusal::invalid(error.to_string(), "pool"))?
                    .to_string(),
            )),
        };
        if self.accepts_builds.is_none()
            && self.accepts_services.is_none()
            && self.accepts_ingress.is_none()
            && build_concurrency == BuildConcurrencyUpdate::Keep
            && region.is_none()
            && pool.is_none()
        {
            return Err(
                Refusal::new(RpcErrorCode::InvalidArgument, "Set at least one value")
                    .with_valid(SETTABLE)
                    .into(),
            );
        }
        if let Some(to) = region.as_ref().filter(|_| !self.accept_moves) {
            let to = match to {
                LabelChange::Set(key) => ployz_core::Region::labelled(Some(key.as_str())),
                LabelChange::Clear => ployz_core::Region::default(),
            };
            refuse_moves(cx, &server, &to, self.accepts_services)?;
        }
        let set = |server| Action::SetServer {
            server,
            accepts_builds: self.accepts_builds,
            accepts_services: self.accepts_services,
            accepts_ingress: self.accepts_ingress,
            build_concurrency,
            region: region.clone(),
            pool: pool.clone(),
        };
        on_server(cx, &server, set, (self.request_key, self.approve), 0)
    }
}

fn refuse_moves(
    cx: &mut Cx<'_>,
    name: &ServerName,
    to: &ployz_core::Region,
    accepts_services: Option<bool>,
) -> Result<(), Stop> {
    let mut answers = cx
        .read(vec![store(&NamespacesQuery {})?, servers()])?
        .into_iter();
    let owned = cx.view::<NamespacesQuery>(answers.next())?;
    let roster = roster(cx, answers.next())?;
    let server = resolve(&roster, name, "server", true)?;
    let namespaces: Vec<&Namespace> = server
        .namespaces
        .iter()
        .filter(|namespace| {
            owned
                .namespaces
                .iter()
                .any(|each| &each.namespace == *namespace)
        })
        .collect();
    let asks = namespaces
        .iter()
        .map(|namespace| {
            Ask::Cloud(CloudQuery::Containers {
                namespace: (*namespace).clone(),
                service: None,
            })
        })
        .collect::<Vec<_>>();
    let answers = match asks.is_empty() {
        true => Vec::new(),
        false => cx.read(asks)?,
    };
    let mut services = Vec::new();
    let mut unlisted = false;
    for (namespace, answer) in namespaces.into_iter().zip(answers) {
        let containers = cx.cloud::<ContainersAnswer>(Some(answer))?;
        unlisted |= containers.seen.unanswered.contains(&server.name);
        services.extend(
            containers
                .containers
                .into_iter()
                .filter(|container| container.server == server.name)
                .map(|container| (namespace.clone(), container.service)),
        );
    }
    services.sort();
    services.dedup();
    let seats = roster
        .servers
        .iter()
        .map(|each| Seat {
            id: each.machine,
            name: each.name.as_str(),
            region: ployz_core::Region::labelled(each.region.as_deref()),
            takes_services: each.state == ServerState::Online
                && match accepts_services {
                    Some(accepts) if each.machine == server.machine => accepts,
                    _ => !each.draining,
                },
        })
        .collect::<Vec<_>>();
    let planned = RegionMove::plan(
        server.machine,
        to,
        services
            .iter()
            .map(|(namespace, service)| (namespace, service)),
        &owned.namespaces,
        &seats,
    );
    if planned.is_empty() && !unlisted {
        return Ok(());
    }
    let mut retry = cx.call().input.clone();
    if let Value::Object(fields) = &mut retry {
        fields.insert("accept_moves".into(), true.into());
    }
    Err(Refusal::new(
        RpcErrorCode::ConfirmationRequired,
        format!(
            "Moving {name} to region {to} takes Services off it on the next deploy; retry only if the member accepts"
        ),
    )
    .with_detail("leaving", json!(planned.leaving))
    .with_detail("unread", json!(planned.unread))
    .with_detail("unlisted", json!(unlisted))
    .with_retry(Call::new(&cx.call().tool, retry))
    .into())
}

tool_input! {
    pub(crate) struct ServerUpgrade {
        /// Server name, e.g. `web-1`. It must be answering. Omit with `all`.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        server: Option<ServerName>,
        /// true upgrades every Server behind, one at a time.
        #[serde(default)]
        all: bool,
        @wait,
        @key,
        @approve,
    }
}

impl Tool for ServerUpgrade {
    const NAME: &'static str = "server_upgrade";
    const STATUS: ToolId = ToolId::ServerShow;
    const TITLE: &'static str = "Upgrade a Server";
    const DESCRIPTION: &'static str = "Upgrade Ployz on one Server, or with `all` every Server behind, to the newest release on the Organization's Release Channel. Services keep running.";
    // A second call joins the Upgrade still running; a Server already on the
    // release installs and restarts nothing.
    const EFFECT: Effect = Effect::Change { idempotent: true };
    const REACH: Reach = Reach::CloudOnly { local_next: None };
    // The Server resolves the Release Channel at ployz.sh and downloads the release
    // from GitHub, else ployz.sh (ployz-core/src/release_mirror.rs).
    const OPEN_WORLD: bool = true;

    fn example() -> Value {
        json!({ "server": "web-1" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let key = (self.request_key, self.approve);
        match (self.server, self.all) {
            (Some(server), false) => {
                let upgrade = |server| Action::Upgrade { server };
                on_server(cx, &server, upgrade, key, self.wait_seconds)
            }
            (None, true) if self.wait_seconds > 0 => Err(Refusal::invalid(
                "With all, the upgrade runs on after this returns; leave out wait_seconds",
                "wait_seconds",
            )
            .into()),
            (None, true) if key.0.is_some() => Err(Refusal::invalid(
                "With all, a call can't be resent by key; leave out request_key",
                "request_key",
            )
            .into()),
            (None, true) => {
                let read = server_show(None);
                let rollout = cx.act(Action::UpgradeBehind, key.0, key.1, read.clone())?;
                Ok(json!({
                    "run": rollout.run,
                    "state": rollout.state,
                    "reason": rollout.reason,
                    "servers": rollout.servers.iter().map(|leg| leg.server.as_str()).collect::<Vec<_>>(),
                    "next": read,
                }))
            }
            (Some(_), true) | (None, false) => Err(Refusal::invalid(
                "Name one server, or pass all: true for every server behind, not both",
                "server",
            )
            .into()),
        }
    }
}

tool_input! {
    pub(crate) struct ServerClean {
        /// The leftover's name as a Server's leftovers list it, e.g. `shop-old`.
        #[schemars(with = "String")]
        leftover: Namespace,
        @loss,
        @key,
        @approve,
    }
}

impl Tool for ServerClean {
    const NAME: &'static str = "server_clean";
    const STATUS: ToolId = ToolId::ServerShow;
    const TITLE: &'static str = "Clean a leftover";
    const DESCRIPTION: &'static str = "Delete a leftover no Environment owns, right away: its containers on every Server and its volumes with their data. This cannot be undone.";
    const GATE: Gate = Gate::Cloud;
    // Once cleaned, no Server lists the leftover and the same call is refused.
    const EFFECT: Effect = Effect::Remove { idempotent: true };
    const REACH: Reach = Reach::CloudOnly { local_next: None };

    fn example() -> Value {
        json!({ "leftover": "shop-old" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let loss = AcceptedLoss::from_input(self.accept_volume_loss, self.version)?;
        let mut answers = cx
            .read(vec![store(&NamespacesQuery {})?, servers()])?
            .into_iter();
        let owned = cx.view::<NamespacesQuery>(answers.next())?;
        let answer = cx.cloud::<ServersAnswer>(answers.next())?;
        if let Some(owner) = owners(&owned).get(&self.leftover) {
            // Never a removal here: deleting what an Environment owns is its own call.
            return Err(Refusal::conflict(
                "That is no leftover: an Environment owns it; it is not cleaned here",
            )
            .with_next(Call::to(
                ToolId::EnvironmentShow,
                json!({ "project": owner.project, "environment": owner.environment }),
            ))
            .into());
        }
        let owners = owners(&owned);
        let mut leftovers = answer
            .servers
            .iter()
            .flat_map(|server| &server.namespaces)
            .filter(|namespace| !owners.contains_key(namespace))
            .map(Namespace::as_str)
            .collect::<Vec<_>>();
        leftovers.sort_unstable();
        leftovers.dedup();
        if !leftovers.contains(&self.leftover.as_str()) {
            return Err(
                Refusal::not_found("No server lists a leftover by that name")
                    .with_did_you_mean(did_you_mean(
                        self.leftover.as_str(),
                        leftovers.iter().copied(),
                    ))
                    .with_valid(leftovers.iter().copied())
                    .with_next(server_show(None))
                    .into(),
            );
        }
        let run = Run {
            at: self.leftover.as_str().to_owned(),
            subject: Subject::Leftover {
                namespace: self.leftover.clone(),
            },
            action: Action::Clean {
                leftover: self.leftover,
                loss,
            },
            read: server_show(None),
        };
        operate(cx, run, (self.request_key, self.approve), 0)
    }
}

tool_input! {
    pub(crate) struct ServerRemove {
        /// Server name, e.g. `web-3`. It need not be answering.
        #[schemars(with = "String", pattern(NODE_NAME))]
        server: ServerName,
        /// For a gone Server: remove it without naming its Volumes. The yes covers every Volume whose only copy was there, and those are lost. Leave out accept_volume_loss and version with it.
        #[serde(default)]
        forget: bool,
        @loss,
        @key,
        @approve,
    }
}

impl Tool for ServerRemove {
    const NAME: &'static str = "server_remove";
    const STATUS: ToolId = ToolId::ServerShow;
    const TITLE: &'static str = "Remove a Server";
    const DESCRIPTION: &'static str = "Take a Server out of the Organization: another Server forgets it, and nothing is sent to it. Its containers keep running and its disk keeps its data, but Volumes whose only copy was there are lost to the Organization, which cannot be undone. The next deploy places its Services on other Servers, except those whose Volume was there. Removing the last Server lets go of the Cluster instead.";
    const GATE: Gate = Gate::Cloud;
    // Once removed, no Server has the name and the same call is refused.
    const EFFECT: Effect = Effect::Remove { idempotent: true };
    const REACH: Reach = Reach::CloudOnly { local_next: None };

    fn example() -> Value {
        json!({ "server": "web-3" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        if self.forget && (self.version.is_some() || !self.accept_volume_loss.is_empty()) {
            return Err(Refusal::invalid(
                "forget covers every Volume on the Server; leave out accept_volume_loss and version",
                "forget",
            )
            .into());
        }
        let loss = AcceptedLoss::from_input(self.accept_volume_loss, self.version)?;
        let mut answers = cx.read(vec![servers()])?.into_iter();
        let answer = roster(cx, answers.next())?;
        // A server that does not answer is the one most often removed.
        let server = resolve(&answer, &self.server, "server", false)?;
        let action = match self.forget {
            true => Action::ForgetServer {
                server: server.reference(),
            },
            false => Action::RemoveServer {
                server: server.reference(),
                loss,
            },
        };
        let run = Run {
            at: server.name.as_str().to_owned(),
            subject: Subject::Server {
                machine: server.machine,
            },
            action,
            read: server_show(None),
        };
        operate(cx, run, (self.request_key, self.approve), 0)
    }
}
