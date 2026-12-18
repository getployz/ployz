//! `ployz mcp`: the agent tools over stdio. Each call steps the registry's plan,
//! answering its reads and its one write from the Config Store and Ployz Cloud.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::{ArgMatches, Command};
use futures_util::future::join_all;
use ployz_agent_tools as tools;
use ployz_agent_tools::{
    Ask, CommandRun, HeldOn, INSTRUCTIONS, Place, Reread, State, Step, StoreAt, ToolResult, Write,
};
use ployz_core::{RpcError, RpcErrorCode};
use ployz_store::{Actor, Admit, Command as StoreCommand, ConfigStore, OrganizationId};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, CancelTaskParams,
    CancelledNotification, CancelledNotificationParam, ContentBlock, ElicitRequest,
    ElicitRequestParams, ElicitResult, ElicitationAction, GetTaskParams, GetTaskResult, Icon,
    Implementation, InitializeRequestParams, InitializeResult, InputRequest, InputRequiredResult,
    InputResponses, JsonObject, ListToolsResult, PaginatedRequestParams, ProtocolVersion,
    RequestId, RequestStateCodec, SealOptions, ServerCapabilities, ServerConfig, ServerRequest,
    Tool, ToolAnnotations, UpdateTaskParams,
};
use rmcp::service::{
    ElicitationMode, PeerRequestOptions, RequestContext, RxJsonRpcMessage, TxJsonRpcMessage,
};
use rmcp::transport::Transport;
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, ServiceExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{Error, leaf_matches, store};
use crate::agent_call::{self, Started};
use crate::cloud;
use crate::cloud::account::{CloudCall, Credential, StoreCallError, StoreClient};
use crate::cloud::http::CALL_DEADLINE;
use crate::cloud::login::{CredentialStore, LoginError};
use crate::coded::Coded;
use crate::failure::Failure;
use crate::published::{self, Published, PublishedCommand, Setup};

mod gated;
mod proposal;
mod sign;
mod tasks;

use gated::{Raced, past, raced, writes_unknown};

pub(super) fn command(command: Command) -> Command {
    command.about("Serve the agent tools to a coding agent as MCP tools over stdio")
}

/// Where the agent's published commands come from: the Cloud its agent login acts in.
fn publishing_setup(config: &std::path::Path) -> Setup {
    let setup = Setup::beside(config, crate::cloud::origin::CloudOrigin::named_by_env());
    match CredentialStore::beside(config).agent_login() {
        Ok(Some(login)) => setup.in_cloud(&login.cloud),
        _ => setup,
    }
}

/// Each call reads the link, like each CLI command, so `ployz link` takes effect on the
/// next call. A Cloud link must be in the Organization the call's credential acts in.
fn located(config: PathBuf) -> Locate {
    Box::new(move |store| {
        let scope = match &store {
            StoreAt::Local => super::link::scope_from_env(&config)?,
            StoreAt::Cloud { organization } => {
                crate::scope::Scope::from_env()?.linked_in(&config, organization.as_str())?
            }
        };
        let at = scope.at();
        Ok(Place {
            project: at.project,
            environment: at.environment,
            store,
        })
    })
}

const AGENT_LOGIN_BANNER: &str =
    "ployz mcp: tools run as this computer's agent login, never its Device key.";

const OWN_LOGIN_BANNER: &str = "ployz mcp: tools run as you, counted as an agent. Deploys sign with this computer's Device key where Agent deploys allows, and ask you first where it doesn't.";

pub(super) fn serve(root: &ArgMatches, out: crate::ui::Raw) -> Result<crate::ui::Done, Error> {
    let config = super::config_path(leaf_matches(root))?;
    let local = if store::local_mode() {
        store::backend_at(&config)?
    } else {
        None
    };
    let local = match local {
        Some(store::Backend::Local(store, who)) => Some(Local { store, who }),
        _ => None,
    };
    if local.is_none() {
        crate::ui::note(match crate::agent_login::acting() {
            true => AGENT_LOGIN_BANNER,
            false => OWN_LOGIN_BANNER,
        });
    }
    // Only Cloud runs a published command, so a local Store lists none.
    let setup = local.is_none().then(|| publishing_setup(&config));
    let place = located(config.clone());
    let report = agent_call::mcp::Reporter::on(reporting_as(config.clone()));
    let server = Server {
        report: report.clone(),
        ..Server::new(
            Account {
                config,
                organization: Acting::default(),
            },
            local,
            place,
        )
    };
    let runtime = super::runtime()?;
    let server = match setup {
        Some(setup) => runtime.block_on(server.publishing(setup)),
        None => server,
    };
    let served = runtime.block_on(async {
        let mut terminate = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let closed = CancellationToken::new();
        #[expect(
            clippy::disallowed_methods,
            reason = "the JSON-RPC stream to the MCP client, which reads it as written"
        )]
        let stdout = crate::ui::async_stdout(closed.clone());
        let serving = async {
            server
                .serve(Lines::new(tokio::io::stdin(), stdout))
                .await
                .map_err(Failure::command)?
                .waiting()
                .await
                .map_err(Failure::command)?;
            Ok::<_, Error>(())
        };
        tokio::select! {
            // A write to a closed stdout fails the serve itself before `closed` is polled.
            quit = serving => if !closed.is_cancelled() { quit? },
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = hangup.recv() => {}
            () = closed.cancelled() => {}
        }
        report.flush().await;
        Ok(())
    });
    // A thread may still be blocked reading stdin; exit without waiting for it.
    runtime.shutdown_background();
    served.map(|()| out.end())
}

/// Newline-delimited JSON-RPC over a byte stream. Unlike rmcp's own stdio transport, a
/// line that is not JSON gets the Parse error JSON-RPC 2.0 requires instead of silence.
struct Lines<R, W: AsyncWrite> {
    read: BufReader<R>,
    line: Vec<u8>,
    write: AsyncRwTransport<RoleServer, tokio::io::Empty, W>,
}

impl<R: AsyncRead, W: AsyncWrite + Send + Unpin + 'static> Lines<R, W> {
    fn new(read: R, write: W) -> Self {
        Self {
            read: BufReader::new(read),
            line: Vec::new(),
            write: AsyncRwTransport::new(tokio::io::empty(), write),
        }
    }
}

impl<R, W> Transport<RoleServer> for Lines<R, W>
where
    R: AsyncRead + Send + Unpin,
    W: AsyncWrite + Send + Unpin + 'static,
{
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleServer>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.write.send(item)
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleServer>> {
        loop {
            // A cancelled read leaves its partial line in `self.line` for the next call.
            if self.read.read_until(b'\n', &mut self.line).await.ok()? == 0 {
                return None;
            }
            let line = self.line.trim_ascii();
            let line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
            if line.is_empty() {
                self.line.clear();
                continue;
            }
            let parsed = serde_json::from_slice::<Value>(line);
            self.line.clear();
            let (error, id) = match parsed {
                Err(_) => (McpError::parse_error("Parse error", None), None),
                Ok(value) => {
                    let notification = value.get("method").is_some() && value.get("id").is_none();
                    let id = value
                        .get("id")
                        .and_then(|id| serde_json::from_value(id.clone()).ok());
                    match serde_json::from_value(value) {
                        Ok(message) => return Some(message),
                        // A notification is never answered, even one this server doesn't know.
                        Err(_) if notification => continue,
                        Err(_) => (McpError::invalid_request("Invalid request", None), id),
                    }
                }
            };
            self.write
                .send(TxJsonRpcMessage::<RoleServer>::error(error, id))
                .await
                .ok()?;
        }
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.write.close().await
    }
}

/// The hidden in-process Config Store `PLOYZ_STORE` serves instead of Cloud's.
struct Local {
    store: Arc<ConfigStore>,
    who: Actor,
}

/// The Cloud a call reaches: its credential and the Organization that credential acts in.
struct Cloud {
    credential: Credential,
    organization: OrganizationId,
    run_refusal: Option<Box<RpcError>>,
}

/// Where one call's Config Store is. Only Cloud answers Cloud asks and runs Acts.
enum Backend<'a> {
    Local(&'a ConfigStore, &'a Actor),
    Cloud(Cloud),
}

impl Backend<'_> {
    fn client(&self) -> StoreClient<'_> {
        match self {
            Self::Local(store, who) => StoreClient::Local(store, who),
            Self::Cloud(cloud) => StoreClient::Cloud(&cloud.credential),
        }
    }

    /// The Store the registry's tools address for this call.
    fn at(&self) -> StoreAt {
        match self {
            Self::Local(..) => StoreAt::Local,
            Self::Cloud(cloud) => StoreAt::Cloud {
                organization: cloud.organization.clone(),
            },
        }
    }

    async fn asks(&self, asks: &[Ask], templates: Templates) -> Vec<Result<Value, RpcError>> {
        join_all(asks.iter().map(|each| self.ask(each, templates))).await
    }

    async fn ask(&self, ask: &Ask, templates: Templates) -> Result<Value, RpcError> {
        match (self, ask) {
            (_, Ask::Store(query)) => called(self.client().read_json(query).await),
            (Self::Local(..), Ask::Cloud(_)) => Err(cloud_only()),
            (Self::Cloud(cloud), Ask::Cloud(query)) => called(
                cloud::account::agent_call(&cloud.credential, &CloudCall::Ask(query.clone())).await,
            ),
            (Self::Local(..), Ask::Command(_)) => Err(cloud_only()),
            (Self::Cloud(cloud), Ask::Command(run)) => called(cloud.run(run).await),
            (_, Ask::Catalog(query)) => catalog(query, templates).await,
        }
    }

    async fn write(&self, write: &Write) -> Result<Value, RpcError> {
        match (self, write) {
            (_, Write::Store(command)) => written(self.client().write_json(command).await),
            (Self::Local(..), Write::Act(_)) => Err(cloud_only()),
            (Self::Cloud(cloud), Write::Act(act)) => written(
                cloud::account::agent_call(&cloud.credential, &CloudCall::Act(act.clone())).await,
            ),
            (Self::Local(..), Write::Command(_)) => Err(cloud_only()),
            (Self::Cloud(cloud), Write::Command(run)) => written(cloud.run(run).await),
        }
    }
}

impl Cloud {
    async fn run(&self, run: &CommandRun) -> Result<Value, StoreCallError> {
        if let Some(refusal) = &self.run_refusal {
            return Err(StoreCallError::Refused(*refusal.clone()));
        }
        let carried = crate::cloud::http::Carried::key(run.key.as_str());
        published::run_on(&self.credential, &run.command, run.input.clone(), carried)
            .await
            .map(|ran| ran.output)
    }
}

/// The template catalog's answer, read from this computer whichever Store the call reaches.
/// Opens the template catalog a call reads: `PLOYZ_TEMPLATES_URL`'s, else the default.
type Templates = fn() -> Result<crate::template_catalog::Catalog, RpcError>;

async fn catalog(query: &tools::CatalogQuery, templates: Templates) -> Result<Value, RpcError> {
    let catalog = templates()?;
    let answer = match query {
        tools::CatalogQuery::Index => serde_json::to_value(catalog.index().await?),
        tools::CatalogQuery::Template { id, variant } => {
            serde_json::to_value(catalog.spec(id, variant.as_deref()).await?)
        }
    };
    answer.map_err(|err| RpcError::new(RpcErrorCode::Internal, err.to_string()))
}

fn called(answer: Result<Value, StoreCallError>) -> Result<Value, RpcError> {
    answer.map_err(|error| match error {
        StoreCallError::Refused(error) => error,
        error @ (StoreCallError::Cloud(_) | StoreCallError::Stopped(_)) => {
            Error::from(error).report()
        }
    })
}

/// A write's answer. When Cloud may have taken the write but its reply was lost or
/// unreadable, the refusal says `writes: unknown` so the retry repeats the call's key.
fn written(answer: Result<Value, StoreCallError>) -> Result<Value, RpcError> {
    let unknown = matches!(&answer, Err(StoreCallError::Cloud(error)) if may_have_landed(error));
    called(answer).map_err(|mut error| {
        if unknown {
            error.details = writes_unknown(std::mem::take(&mut error.details));
        }
        error
    })
}

/// A write ployz mcp stopped waiting for after sending it.
fn cut_off(tool: &str, deadline: Duration) -> RpcError {
    RpcError::unavailable(format!(
        "Stopped waiting for `{tool}` after {}; Ployz Cloud may still take what it sent",
        span(deadline)
    ))
    .with_details(writes_unknown(Value::Null))
}

/// Whether Cloud may have acted on a request that failed this way: any call that reached for
/// it, whatever it answered.
fn may_have_landed(error: &LoginError) -> bool {
    error.delivery().is_some()
}

/// The registry refuses Cloud tools on a local Store before asking, so a Cloud step
/// reaching the in-process Store is the registry's mistake.
fn cloud_only() -> RpcError {
    RpcError::new(
        RpcErrorCode::Internal,
        "This needs Ployz Cloud; a local Config Store cannot answer it",
    )
}

/// The Project and Environment a call acts on, read when the call starts.
type Locate = Box<dyn Fn(StoreAt) -> Result<Place, Error> + Send + Sync>;

struct Server {
    account: Account,
    local: Option<Local>,
    place: Locate,
    deadline: Duration,
    session: String,
    keys: fn(&str, &RequestId, &str) -> String,
    templates: Templates,
    /// The Cloud whose published commands are listed, when there is no `local` Store.
    setup: Option<Setup>,
    /// The published commands as last read, replaced when a reply names a newer revision.
    published: Mutex<Option<Published>>,
    /// Revisions whose reread failed, so later calls that name one don't try again.
    unread: Mutex<BTreeSet<String>>,
    /// Held while the published commands are reread, so calls that see a new revision
    /// together read it once.
    rereading: tokio::sync::Mutex<()>,
    /// Reports each call to Cloud; off until `serve` turns it on.
    report: agent_call::mcp::Reporter,
    seal: RequestStateCodec,
    tasks: tasks::Tasks,
}

#[derive(Default)]
struct Account {
    config: PathBuf,
    organization: Acting,
}

/// The Organization the agent login acts in, asked of Ployz Cloud once per token. A new
/// agent login can replace it while the server runs, so the answer is kept with the token
/// it belongs to.
#[derive(Default)]
struct Acting(Mutex<Option<Known>>);

struct Known {
    cloud: String,
    bearer: String,
    organization: OrganizationId,
}

impl Acting {
    #[cfg(test)]
    fn known(cloud: &str, bearer: &str, organization: OrganizationId) -> Self {
        Self(Mutex::new(Some(Known {
            cloud: cloud.to_owned(),
            bearer: bearer.to_owned(),
            organization,
        })))
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<Known>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn of(&self, credential: &Credential) -> Option<OrganizationId> {
        self.held()
            .as_ref()
            .filter(|known| {
                known.cloud == credential.cloud() && known.bearer == credential.bearer()
            })
            .map(|known| known.organization.clone())
    }

    fn learn(&self, credential: &Credential, organization: OrganizationId) {
        *self.held() = Some(Known {
            cloud: credential.cloud().to_owned(),
            bearer: credential.bearer().to_owned(),
            organization,
        });
    }
}

impl Server {
    fn new(account: Account, local: Option<Local>, place: Locate) -> Self {
        Self {
            account,
            local,
            place,
            deadline: CALL_DEADLINE,
            session: uuid::Uuid::new_v4().to_string(),
            keys: call_key,
            templates: crate::template_catalog::Catalog::from_env,
            setup: None,
            published: Mutex::new(None),
            unread: Mutex::new(BTreeSet::new()),
            rereading: tokio::sync::Mutex::new(()),
            report: agent_call::mcp::Reporter::off(),
            seal: RequestStateCodec::new_unchecked(sealing_key()),
            tasks: tasks::Tasks::default(),
        }
    }

    /// List `setup`'s published commands: fetched now within the refresh budget, else
    /// as last cached, else none.
    async fn publishing(mut self, setup: Setup) -> Self {
        let published = self.refreshed(&setup).await.or_else(|| setup.cached());
        self.setup = Some(setup);
        self.published = Mutex::new(published);
        self
    }

    async fn refreshed(&self, setup: &Setup) -> Option<Published> {
        let credential = async { self.credential().await.ok() };
        setup.refresh(credential).await.ok()
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<Published>> {
        self.published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn tools(&self) -> Vec<Tool> {
        let mut tools: Vec<Tool> = tools::catalog(&self.commands())
            .into_iter()
            .map(tool)
            .collect();
        tools.push(agent_call::mcp::feedback_tool());
        if self.local.is_none() {
            tools.push(proposal::tool());
        }
        tools
    }

    fn knows(&self, tool: &str) -> bool {
        tools::facts(tool).is_some()
            || (tool == proposal::APPROVALS && self.local.is_none())
            || self.commands().iter().any(|command| command.name == tool)
    }

    fn commands(&self) -> Vec<tools::PublishedCommand> {
        let held = self.held();
        let commands = held.iter().flat_map(|published| &published.commands);
        commands
            .filter(|command| command.agents)
            .map(PublishedCommand::tool)
            .collect()
    }

    /// Reread the published commands when `revision` is not the one held, and tell the
    /// host the list changed. A revision the reread failed or did not reach is tried once.
    async fn follow(&self, revision: Option<String>, context: &RequestContext<RoleServer>) {
        let (Some(revision), Some(setup)) = (revision, &self.setup) else {
            return;
        };
        let unread = || {
            self.unread
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let settled = || {
            self.held()
                .as_ref()
                .is_some_and(|published| published.revision == revision)
                || unread().contains(&revision)
        };
        if settled() {
            return;
        }
        let _rereading = self.rereading.lock().await;
        if settled() {
            return;
        }
        let Some(refreshed) = self.refreshed(setup).await else {
            unread().insert(revision);
            return;
        };
        if refreshed.revision != revision {
            unread().insert(revision);
        }
        *self.held() = Some(refreshed);
        let _ = context.peer.notify_tool_list_changed().await;
    }

    /// Cloud no longer has the command: drop it here and from the cache, and tell the host.
    async fn forget(&self, name: &str, context: &RequestContext<RoleServer>) {
        if let Some(published) = self.held().as_mut() {
            published.commands.retain(|command| command.name != name);
        }
        if let Some(setup) = &self.setup {
            setup.evict(name);
        }
        let _ = context.peer.notify_tool_list_changed().await;
    }

    async fn backend(&self) -> Result<Backend<'_>, String> {
        let Some(Local { store, who }) = &self.local else {
            let credential = self.credential().await?;
            let organization = self.organization(&credential).await?;
            let run_refusal = (self.setup.as_ref())
                .and_then(|setup| setup.acts_with(&credential).err())
                .map(|error| Box::new(RpcError::new(error.code(), error.to_string())));
            return Ok(Backend::Cloud(Cloud {
                credential,
                organization,
                run_refusal,
            }));
        };
        // The in-process Store sweeps as each call starts, as each CLI command does.
        store::sweep(store, who)
            .map(|()| Backend::Local(store, who))
            .map_err(|error| Error::from(StoreCallError::Refused(error)).to_string())
    }

    async fn task_backend(&self) -> Result<Backend<'_>, McpError> {
        self.backend()
            .await
            .map_err(|text| McpError::internal_error(text, None))
    }

    async fn credential(&self) -> Result<Credential, String> {
        acting_as(&self.account.config)
            .await
            .map_err(|error| Error::from(error).to_string())
    }

    /// The Organization a new call acts in. A device can switch Organizations
    /// between calls; an Organization Token cannot.
    async fn organization(&self, credential: &Credential) -> Result<OrganizationId, String> {
        if let Some(organization) = self.account.organization.of(credential) {
            return Ok(organization);
        }
        let organization = cloud::account::acting_in(credential)
            .await
            .map_err(|error| Error::from(error).to_string())?;
        let organization = OrganizationId::parse(organization.id).map_err(|error| error.message)?;
        if let Credential::Token { .. } = credential {
            self.account
                .organization
                .learn(credential, organization.clone());
        }
        Ok(organization)
    }

    async fn move_links_after_project_rename(&self, call: &Call<'_>, write: &Write) {
        let Write::Store(ployz_store::Command::RenameProject(rename)) = write else {
            return;
        };
        let acting = match call.backend.at() {
            StoreAt::Local => store::LOCAL_ORGANIZATION.to_owned(),
            StoreAt::Cloud { organization } => organization.as_str().to_owned(),
        };
        let moved = super::link::rename_project(
            &self.account.config,
            Some(&acting),
            &rename.project,
            &rename.name,
        );
        if let Err(error) = moved {
            crate::ui::note(format_args!(
                "Renamed Project {} to {}, but this device's links still name {0}: {error}",
                rename.project, rename.name
            ));
        }
    }
}

async fn acting_as(config: &std::path::Path) -> Result<Credential, LoginError> {
    let store = CredentialStore::beside(config);
    match cloud::account::agent(&store).await {
        Err(LoginError::NoAgentLogin) if !crate::agent_login::acting() => {
            cloud::account::from_env(&store).await
        }
        agent => agent,
    }
}

/// MCP forbids reusing a request ID within a session, so the session and the ID name
/// one request: a replay of it keeps its key, and a restarted `ployz mcp` never reuses one.
fn call_key(session: &str, id: &RequestId, _tool: &str) -> String {
    format!("{session}:{}", json!(id))
}

fn tool(def: tools::ToolDef) -> Tool {
    let mut input = object(def.input_schema);
    agent_call::mcp::with_intent(&mut input);
    let mut tool = Tool::new(def.name, def.description, Arc::new(input))
        .with_title(def.title)
        .annotate(
            ToolAnnotations::new()
                .read_only(def.read_only)
                .destructive(def.destructive)
                .idempotent(def.idempotent)
                .open_world(def.open_world),
        );
    tool.output_schema = Some(Arc::new(object(def.output_schema)));
    tool
}

fn object(schema: Value) -> JsonObject {
    if let Value::Object(object) = schema {
        object
    } else {
        JsonObject::new()
    }
}

/// The server as a host's server list or a directory names it to people.
fn identity() -> Implementation {
    Implementation::new("ployz", env!("CARGO_PKG_VERSION"))
        .with_title(tools::TITLE)
        .with_description(tools::DESCRIPTION)
        .with_website_url("https://ployz.dev")
        .with_icons(vec![
            Icon::new("https://ployz.dev/assets/logo-mark.svg")
                .with_mime_type("image/svg+xml")
                .with_sizes(vec!["any".to_owned()]),
        ])
}

/// The credential a report goes out with, found afresh each time since a new agent login
/// can replace it while the server runs. Never goes to Cloud for it.
fn reporting_as(config: PathBuf) -> agent_call::mcp::Resolve {
    Arc::new(move || {
        let config = config.clone();
        Box::pin(async move { acting_as(&config).await.ok() })
    })
}

/// The registry's guidance, then how long a call may run. Claude Code cuts a server's
/// instructions past 2 KB.
fn instructions(deadline: Duration) -> String {
    format!(
        "{INSTRUCTIONS} A call still running after {} is stopped; its error names the tool \
         that shows what it left running.",
        span(deadline)
    )
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_tasks()
                .build(),
        )
        .with_server_info(identity())
        .with_instructions(instructions(self.deadline))
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, McpError> {
        let started = Started::now();
        context.peer.set_peer_info(request.clone());
        let result = self.negotiate_initialize(&request);
        self.report.initialized(started, &request.client_info);
        result
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let started = Started::now();
        let tools = self.tools();
        let names = tools.iter().map(|tool| tool.name.to_string()).collect();
        self.report
            .listed(started, names, agent_call::mcp::client_of(&context));
        Ok(ListToolsResult::with_all_items(tools))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools().into_iter().find(|tool| tool.name == name)
    }

    async fn get_task(
        &self,
        request: GetTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, McpError> {
        tasks::require(&context)?;
        let backend = self.task_backend().await?;
        self.tasks.get(&context, &backend, &request.task_id).await
    }

    async fn update_task(
        &self,
        request: UpdateTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        tasks::require(&context)?;
        let backend = self.task_backend().await?;
        (self.tasks)
            .update(&backend, &request.task_id, &request.input_responses)
            .await
    }

    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        tasks::require(&context)?;
        let backend = self.task_backend().await?;
        self.tasks.cancel(&backend, &request.task_id).await
    }

    /// Every call says why it was made, and is reported once it ends.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let started = Started::now();
        let client = agent_call::mcp::client_of(&context);
        if request.name == agent_call::mcp::FEEDBACK_TOOL {
            return self.report.feedback(started, request.arguments, client);
        }
        let mut request = request;
        let tool = request.name.to_string();
        let known = self.knows(&tool);
        let (intent, arguments) = match agent_call::mcp::take_intent(request.arguments.take()) {
            Ok(taken) => taken,
            Err(refusal) => {
                let result = Err(refusal);
                self.report
                    .called(started, &tool, None, known, &result, client);
                return result;
            }
        };
        request.arguments = arguments;
        let result = self.call(request, &context).await;
        self.report
            .called(started, &tool, Some(intent), known, &result, client);
        result
    }
}

impl Server {
    async fn call(
        &self,
        request: CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        if !self.knows(&request.name) {
            let unknown = format!("no tool named {}", request.name);
            return Err(McpError::invalid_params(unknown, None));
        }
        let result = self.run(request, context).await;
        let revision =
            (self.setup.as_ref()).and_then(|setup| cloud::http::revision_seen(&setup.cloud));
        self.follow(revision, context).await;
        result
    }

    async fn run(
        &self,
        request: CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let tool: &str = &request.name;
        let input = Value::Object(request.arguments.unwrap_or_default());
        let backend = match self.backend().await {
            Ok(backend) => backend,
            Err(text) => return Ok(refused(text).into()),
        };
        if tool == proposal::APPROVALS {
            let Backend::Cloud(cloud) = &backend else {
                return Ok(refused(cloud_only().message).into());
            };
            let until = tasks::deadline(context, self.deadline);
            let status = proposal::status(&cloud.credential, input);
            return Ok(match raced(context, until, status).await? {
                Raced::Ran(Ok(value)) => CallToolResult::structured(value),
                Raced::Ran(Err(text)) => refused(text),
                Raced::Overdue => refused(overdue(tool, self.deadline)),
            }
            .into());
        }
        let opens = Opens::of(context);
        if let (Opens::OnRetry, Backend::Cloud(cloud), Some(state)) =
            (&opens, &backend, &request.request_state)
            && let Ok(waiting) = self
                .seal
                .open_json_with::<Waiting>(state, &state_binding(&cloud.credential, tool, &input))
        {
            let declined = declined(request.input_responses.as_ref());
            return Ok(self
                .answer_retry(&waiting, declined, &cloud.credential, tool, &input)
                .await);
        }
        let accepted = match (&backend, &request.request_state) {
            (Backend::Cloud(cloud), Some(state)) => self
                .seal
                .open_json_with::<sign::Asked>(
                    state,
                    &state_binding(&cloud.credential, tool, &input),
                )
                .ok(),
            _ => None,
        };
        let accepted = match (accepted, answered(request.input_responses.as_ref(), SIGN)) {
            (Some(_), Some(false)) => {
                return Ok(refused(DECLINED.to_owned()).into());
            }
            (Some(asked), Some(true)) => Some(asked.form),
            _ => None,
        };
        let place = match (self.place)(backend.at()) {
            Ok(place) => place,
            Err(error) => return Ok(refused(error.to_string()).into()),
        };
        let key = (self.keys)(&self.session, &context.id, tool);
        let (step, state) = tools::start(tool, input.clone(), &place, &key, &self.commands());
        let until = tasks::deadline(context, self.deadline);
        let call = Call {
            tool,
            backend: &backend,
            until,
            form: sign::Form::of(context, accepted),
        };
        let settled = self.settle(&call, step, state);
        let Settled { result, wrote } = match raced(context, until, settled).await? {
            Raced::Ran(Ok(settled)) => settled,
            Raced::Ran(Err(form)) => {
                let Backend::Cloud(cloud) = &backend else {
                    return Ok(refused(cloud_only().message).into());
                };
                return Ok(self.ask_to_sign(&cloud.credential, tool, &input, form));
            }
            Raced::Overdue => return Ok(refused(overdue(tool, self.deadline)).into()),
        };
        if let ToolResult::Refused(refusal) = &result
            && refusal.code.as_str() == published::UNKNOWN_COMMAND
        {
            self.forget(tool, context).await;
        }
        if let Some(task) = self
            .tasks
            .started_task(context, &backend, tool, wrote.as_ref(), &result)
            .await
        {
            return Ok(task.into());
        }
        let Backend::Cloud(cloud) = &backend else {
            return Ok(rendered(result).into());
        };
        if let ToolResult::Refused(refusal) = &result
            && let Some(id) = refusal.details.get("proposal_id").and_then(Value::as_str)
            && let Raced::Ran(Ok(shown)) =
                raced(context, until, proposal::followed(&cloud.credential, id, 0)).await?
            && shown.decided
        {
            return Ok(CallToolResult::structured(shown.value).into());
        }
        let ToolResult::Held(held) = &result else {
            return Ok(rendered(result).into());
        };
        let HeldOn::Proposal { proposal_id, url } = &held.on else {
            return Ok(rendered(result).into());
        };
        let Ok(page) = url::Url::parse(url) else {
            return Ok(rendered(result).into());
        };
        let waiting = Waiting {
            proposal_id: proposal_id.clone(),
            url: url.clone(),
        };
        match opens {
            Opens::Never => Ok(rendered(result).into()),
            Opens::OnRetry => Ok(self.ask(&waiting, &cloud.credential, tool, &input, result)),
            Opens::Inline => {
                let page = ElicitRequest::new(ElicitRequestParams::UrlElicitationParams {
                    meta: None,
                    message: approve(tool),
                    url: page.into(),
                    elicitation_id: proposal_id.clone(),
                });
                let options = until.map_or_else(PeerRequestOptions::no_options, |until| {
                    PeerRequestOptions::with_timeout(
                        until.saturating_duration_since(Instant::now()),
                    )
                });
                let sent = context
                    .peer
                    .send_cancellable_request(ServerRequest::ElicitRequest(page), options)
                    .await;
                if let Ok(handle) = sent {
                    let (id, peer) = (handle.id.clone(), handle.peer.clone());
                    tokio::select! {
                        biased;
                        _ = handle.await_response() => {}
                        () = context.ct.cancelled() => {
                            let _ = peer.send_notification(cancelled(id).into()).await;
                            return Err(McpError::internal_error("the call was cancelled", None));
                        }
                    }
                }
                let read = proposal::followed(&cloud.credential, proposal_id, 0);
                Ok(match raced(context, until, read).await? {
                    Raced::Ran(Ok(shown)) if shown.decided => {
                        CallToolResult::structured(shown.value)
                    }
                    Raced::Ran(_) | Raced::Overdue => rendered(result),
                }
                .into())
            }
        }
    }

    fn ask(
        &self,
        waiting: &Waiting,
        credential: &Credential,
        tool: &str,
        input: &Value,
        fallback: ToolResult,
    ) -> CallToolResponse {
        let bound = state_binding(credential, tool, input);
        let sealed = self.seal.seal_json_with(
            waiting,
            &SealOptions::new().associated_data(&bound).ttl(STATE_TTL),
        );
        let Ok(state) = sealed else {
            return rendered(fallback).into();
        };
        let page = ElicitRequest::new(ElicitRequestParams::UrlElicitationParams {
            meta: None,
            message: approve(tool),
            url: waiting.url.clone(),
            elicitation_id: waiting.proposal_id.clone(),
        });
        let asks = [(APPROVE.to_owned(), InputRequest::Elicitation(page))];
        InputRequiredResult::new(Some(asks.into()), Some(state)).into()
    }

    fn ask_to_sign(
        &self,
        credential: &Credential,
        tool: &str,
        input: &Value,
        form: String,
    ) -> CallToolResponse {
        let bound = state_binding(credential, tool, input);
        let asked = sign::Asked {
            form: sign::named(&form),
        };
        let sealed = self.seal.seal_json_with(
            &asked,
            &SealOptions::new().associated_data(&bound).ttl(STATE_TTL),
        );
        let Ok(state) = sealed else {
            return refused("Couldn't ask you to sign this deploy. Nothing deployed.".to_owned())
                .into();
        };
        let page = ElicitRequest::new(ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: form,
            requested_schema: sign::schema(),
        });
        let asks = [(SIGN.to_owned(), InputRequest::Elicitation(page))];
        InputRequiredResult::new(Some(asks.into()), Some(state)).into()
    }

    async fn answer_retry(
        &self,
        waiting: &Waiting,
        declined: bool,
        credential: &Credential,
        tool: &str,
        input: &Value,
    ) -> CallToolResponse {
        let held = |reread| ToolResult::held_at(&waiting.proposal_id, &waiting.url, reread);
        match proposal::followed(credential, &waiting.proposal_id, 0).await {
            Ok(shown) if shown.decided => CallToolResult::structured(shown.value).into(),
            Ok(_) if !declined => self.ask(waiting, credential, tool, input, held(Reread::Waiting)),
            Ok(_) => rendered(held(Reread::Waiting)).into(),
            Err(_) => rendered(held(Reread::Unread)).into(),
        }
    }
}

const APPROVE: &str = "approve";

const SIGN: &str = "sign";

const DECLINED: &str = "You declined this deploy. Nothing deployed.";

const STATE_TTL: Duration = Duration::from_secs(10 * 60);

enum Opens {
    OnRetry,
    Inline,
    Never,
}

impl Opens {
    fn of(context: &RequestContext<RoleServer>) -> Self {
        let retries = context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
        let url = context
            .client_capabilities()
            .and_then(|capabilities| capabilities.elicitation)
            .is_some_and(|elicitation| elicitation.url.is_some());
        if retries {
            return if url { Self::OnRetry } else { Self::Never };
        }
        if context
            .peer
            .peer_info()
            .is_some_and(|hello| hello.protocol_version == ProtocolVersion::V_2025_11_25)
            && context
                .peer
                .supported_elicitation_modes()
                .contains(&ElicitationMode::Url)
        {
            Self::Inline
        } else {
            Self::Never
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Waiting {
    proposal_id: String,
    url: String,
}

fn state_binding(credential: &Credential, tool: &str, input: &Value) -> Vec<u8> {
    let digest = hex::encode(Sha256::digest(input.to_string()));
    json!([credential.cloud(), credential.bearer(), tool, digest])
        .to_string()
        .into_bytes()
}

fn sealing_key() -> [u8; RequestStateCodec::MIN_KEY_LENGTH] {
    let mut key = [0; RequestStateCodec::MIN_KEY_LENGTH];
    getrandom::fill(&mut key).expect("the OS hands out random bytes");
    key
}

fn declined(responses: Option<&InputResponses>) -> bool {
    answered(responses, APPROVE) == Some(false)
}

fn answered(responses: Option<&InputResponses>, key: &str) -> Option<bool> {
    responses
        .and_then(|responses| responses.get(key))
        .and_then(|response| serde_json::from_value::<ElicitResult>(response.clone()).ok())
        .map(|answer| answer.action == ElicitationAction::Accept)
}

fn cancelled(id: RequestId) -> CancelledNotification {
    CancelledNotification::new(CancelledNotificationParam::new(
        Some(id),
        Some("the call was cancelled".to_owned()),
    ))
}

fn approve(tool: &str) -> String {
    format!("Approve {tool} in Ployz Cloud. Nothing runs until you do.")
}

struct Settled {
    result: ToolResult,
    wrote: Option<Write>,
}

struct Call<'a> {
    tool: &'a str,
    backend: &'a Backend<'a>,
    until: Option<Instant>,
    form: sign::Form,
}

impl Server {
    async fn settle(
        &self,
        call: &Call<'_>,
        mut step: Step,
        mut state: State,
    ) -> Result<Settled, String> {
        let mut wrote = None;
        loop {
            let answers = match step {
                Step::Done { result } => return Ok(Settled { result, wrote }),
                Step::Read { asks } => call.backend.asks(&asks, self.templates).await,
                Step::Wait { ms, then } => {
                    tokio::time::sleep(Duration::from_millis(ms.into())).await;
                    call.backend.asks(&then, self.templates).await
                }
                Step::Write { write } => {
                    let (write, by) = match self.signed(call, &write).await {
                        sign::Signed::Deploy { deploy, by } => (
                            Write::Store(StoreCommand::Admit(Admit::Deploy(*deploy))),
                            by,
                        ),
                        sign::Signed::Unsigned => (*write, sign::SentBy::Agent),
                        sign::Signed::Refused(refusal) => {
                            (step, state) = tools::resume(state, vec![Err(refusal)]);
                            continue;
                        }
                        sign::Signed::Ask(form) => return Err(form),
                    };
                    let sent = async {
                        match by {
                            sign::SentBy::Person => {
                                cloud::http::as_person(call.backend.write(&write)).await
                            }
                            sign::SentBy::Agent => call.backend.write(&write).await,
                        }
                    };
                    // Stopped once the write is sent, Cloud may still take it: the
                    // refusal says so, and its retry repeats the call's key.
                    let written = tokio::select! {
                        biased;
                        written = sent => written,
                        () = past(call.until) => {
                            Err(cut_off(call.tool, self.deadline))
                        }
                    };
                    if written.is_ok() {
                        self.move_links_after_project_rename(call, &write).await;
                    }
                    wrote = Some(write);
                    (step, state) = tools::resume(state, vec![written]);
                    continue;
                }
            };
            (step, state) = tools::resume(state, answers);
        }
    }

    async fn signed(&self, call: &Call<'_>, write: &Write) -> sign::Signed {
        let (
            Write::Store(StoreCommand::Admit(Admit::Deploy(deploy))),
            Backend::Cloud(Cloud {
                credential: Credential::Device(_),
                ..
            }),
        ) = (write, call.backend)
        else {
            return sign::Signed::Unsigned;
        };
        let config = self.account.config.clone();
        sign::deploy(config, deploy.clone(), call.form.clone(), call.until).await
    }
}

fn rendered(result: ToolResult) -> CallToolResult {
    match result {
        ToolResult::Ok(value) => CallToolResult::structured(value),
        ToolResult::Held(held) => {
            CallToolResult::structured_error(json!(proposal::followed_by(*held)))
        }
        ToolResult::Refused(refusal) => CallToolResult::structured_error(json!(refusal)),
    }
}

fn refused(text: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}

/// A compiled tool names its own status read. A published command is no tool: the word
/// it starts with picks the read.
fn overdue(tool: &str, deadline: Duration) -> String {
    let status = tools::facts(tool).map_or_else(
        || match tool.split('_').next() {
            Some("server") => "server_show",
            Some("volume") => "volume_show",
            Some("service") => "service_show",
            _ => "deployment_show",
        },
        |facts| facts.status.name(),
    );
    format!(
        "ployz mcp stopped `{tool}` after {}. What it started may still be running; check \
         with `{status}`.",
        span(deadline),
    )
}

fn span(deadline: Duration) -> String {
    match deadline.as_secs() {
        secs if secs % 60 == 0 => format!("{} minutes", secs / 60),
        secs => format!("{secs} seconds"),
    }
}

#[cfg(test)]
mod tests;
