//! Where a command that reaches a Cluster goes: the credential read once, the order its
//! routes are tried in, and why no Server could carry it.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use clap::ArgMatches;
use ployz_core::{Hint, Machine, RpcErrorCode, op};
use serde_json::json;

use super::Error;
use crate::cloud;
use crate::{
    cloud::account::{Credential, StoreCallError},
    cloud::login::{CredentialStore, LoginError},
    cluster::{Call, Peer, Routes},
    connect::{Client, ClusterDemand, ConnectError, Connector, Unproven},
    context::{Connection, ConnectionSource, ContextError, SelectedConnections},
    failure::ConnectFailure,
};

/// Reach the Cluster for a live operation. `--connect` or `--context` win. Otherwise, signed in
/// to Cloud or holding `PLOYZ_KEY`, it dials through this credential's own Server Access;
/// signed out, through the current context or the local daemon.
pub(crate) async fn connect(matches: &ArgMatches, context: Option<&str>) -> Result<Client, Error> {
    connect_or_none(matches, context)
        .await?
        .ok_or_else(no_servers)
}

/// [`connect`] for a command that acts through its entry alone, as a join's approval does:
/// signed in, Cloud hands over one Server to enter by rather than every Server.
pub(crate) async fn connect_entry(
    matches: &ArgMatches,
    context: Option<&str>,
) -> Result<Client, Error> {
    let credential = match access(matches, context).await? {
        Access::Cloud(credential) => credential,
        Access::Direct { signed_out } => return direct_client(matches, context, signed_out).await,
    };
    let access = cloud::account::entry_access(&credential, false).await?;
    let dialed = match dial(matches, access).await {
        Err(error) if cleared_holder(&error) => {
            dial(
                matches,
                cloud::account::entry_access(&credential, true).await?,
            )
            .await?
        }
        dialed => dialed?,
    };
    dialed.ok_or_else(no_servers)
}

/// [`connect`] for what needs Full scope: exec, tunnels and the Device roster. The
/// `--connect`, `--context` or current context, or the local daemon, goes first, so over SSH
/// on a Server that approves the first Device; signed in, Cloud's Server Access follows.
/// Only a Device slot grants Full, so with a Device key every Management Capability
/// connection dials as the Device. Cloud picks the routes of its Server Access, so on a
/// computer that signs, whatever each one leads to proves it holds the Cluster's Sealing Key,
/// the pinned one where there is a pin, before anything it says is used. Several `--connect`
/// reach each Server over its own, as [`connect_each`] says.
pub(super) async fn connect_full(
    matches: &ArgMatches,
    context: Option<&str>,
) -> Result<Client, Error> {
    let config = super::config_path(matches)?;
    let key = crate::device::key::path(&config);
    let direct: Vec<&str> = crate::cli::connection(matches).into_iter().collect();
    if let [_, _, ..] = direct[..] {
        let connections = direct
            .iter()
            .map(|direct| direct.parse())
            .collect::<Result<Vec<Connection>, _>>()
            .map_err(ConnectError::from)?;
        let connector = crate::cli::connector(matches);
        return connect_each(connections, connector).await;
    }
    let direct = direct.first().copied();
    let access = access(matches, context).await?;
    let local = match crate::connect::resolve_connections(
        &config,
        direct,
        context,
        &ployz_core::MachineLayout::production().socket(),
    ) {
        Ok(mut selected) => {
            selected.connections = as_device(selected.connections, &key)?;
            enter_chosen(
                selected,
                &config,
                direct.is_some(),
                crate::cli::connector(matches),
            )
            .await
        }
        Err(error) => Err(error),
    };
    let Access::Cloud(credential) = access else {
        let signed_out = matches!(access, Access::Direct { signed_out: true });
        let mut client =
            local.map_err(|error| signed_out_unless_configured(error.into(), signed_out))?;
        crate::recovery_copy::offer(None, &mut client, &config).await;
        return Ok(client);
    };
    if let Ok(mut client) = local {
        crate::recovery_copy::offer(Some(&credential), &mut client, &config).await;
        return Ok(client);
    }
    let mut access = cloud::account::server_access(&credential, false).await?;
    access.connections = as_device(access.connections, &key)?;
    access.connections = annotated(std::mem::take(&mut access.connections), &access);
    let signs = crate::device::key::load(&key)?.is_some();
    let demand = if signs {
        let pin = crate::device::pin::pin_for(&config, &credential).await?;
        Some(ClusterDemand::Proves(pin.map(|pin| pin.public_key)))
    } else {
        None
    };
    let mut client = dial_demanding(matches, access, demand)
        .await
        .map_err(|error| match attempted(&error) {
            Some(ConnectError::ClientRefused) if signs => {
                error.hint(Hint::Next("ployz login".into()))
            }
            Some(ConnectError::ClusterUnproven { why, .. }) => unproven(*why, error),
            _ => error,
        })?
        .ok_or_else(no_servers)?;
    crate::recovery_copy::offer(Some(&credential), &mut client, &config).await;
    Ok(client)
}

/// A client entering by `selected`, the connections the person chose, held as the routes to
/// their Servers. With this computer's Device key it also routes to every Server the entry
/// lists, dialled as the Device when a call first goes to it, and a context also enters by the
/// Servers it remembers: after its own SSH connections, or among its own Management ones.
///
/// # Errors
/// Fails when no connection answers.
pub(super) async fn enter_chosen(
    mut selected: SelectedConnections,
    config: &Path,
    single: bool,
    connector: Arc<dyn Connector>,
) -> Result<Client, ConnectError> {
    let device = match crate::device::key::load(&crate::device::key::path(config)) {
        Ok(device) => device,
        Err(error) => {
            crate::ui::warn(format!(
                "Only the chosen Servers are reachable: this computer's device key can't be read ({error})."
            ));
            None
        }
    };
    let context = match &selected.source {
        ConnectionSource::Context(name) => Some(name.clone()),
        ConnectionSource::Direct | ConnectionSource::LocalSocket | ConnectionSource::Cloud => None,
    };
    let chosen = Routes::chosen(selected.connections.clone(), single);
    let own = selected.connections.clone();
    let remembered = context
        .as_deref()
        .map(|context| of_this_cluster(&selected.connections, remembered(config, context)))
        .unwrap_or_default();
    if let Some(device) = device {
        let others: Vec<Connection> = remembered
            .iter()
            .filter(|peer| !selected.connections.iter().any(|own| names(own, peer)))
            .map(|peer| peer.connection(device))
            .collect();
        selected.connections.extend(others);
    }
    let mut client = crate::connect::connect_selected_with(selected, connector)
        .await?
        .with_routes(chosen.clone());
    let Some(device) = device else {
        return Ok(client);
    };
    let peers = match client.machines().await {
        Ok(listed) => {
            let still_listed = listed.iter().map(|observed| observed.machine.id).collect();
            let peers = kept(Peer::listed(&listed), &still_listed, &remembered, &own);
            if let Some(context) = &context
                && peers != remembered
            {
                remember(config, context, &peers);
            }
            peers
        }
        Err(_) => remembered,
    };
    let chosen = Routes::chosen(
        naming_entry(own, client.connection(), client.entry_machine()),
        single,
    );
    Ok(client.with_routes(chosen.from_directory(&peers, device)))
}

/// `connections`, with the one the client entered by given the Machine ID the entry
/// confirmed when it names none, as a `--connect ssh://…` entry doesn't. Directory
/// discovery then keeps the entry on the route the person chose instead of adding a listed one.
fn naming_entry(
    connections: Vec<Connection>,
    entered: &Connection,
    entry: Option<ployz_core::MachineId>,
) -> Vec<Connection> {
    let Some(entry) = entry else {
        return connections;
    };
    connections
        .into_iter()
        .map(|connection| {
            if connection.machine_id().is_none() && connection.transport() == entered.transport() {
                connection.with_machine_id(entry)
            } else {
                connection
            }
        })
        .collect()
}

/// The Servers to remember after a listing: those it names with an identity, then each
/// remembered one it still names without one, as it names an entry it can't reach, and each
/// remembered one the context's own connections name. One listing never forgets the Server
/// the context enters by, so the next command can still fail over.
fn kept(
    mut fresh: Vec<Peer>,
    still_listed: &std::collections::BTreeSet<ployz_core::MachineId>,
    remembered: &[Peer],
    own: &[Connection],
) -> Vec<Peer> {
    for peer in remembered {
        let held = still_listed.contains(&peer.machine_id)
            || own.iter().any(|connection| names(connection, peer));
        if held
            && !fresh
                .iter()
                .any(|known| known.machine_id == peer.machine_id)
        {
            fresh.push(peer.clone());
        }
    }
    fresh.sort_by_key(|peer| peer.machine_id);
    fresh
}

/// `remembered`, or none when no connection names one of them: a context that now reaches
/// another Cluster must not fall back into the old one.
fn of_this_cluster(connections: &[Connection], remembered: Vec<Peer>) -> Vec<Peer> {
    let named = remembered
        .iter()
        .any(|peer| connections.iter().any(|own| names(own, peer)));
    if named { remembered } else { Vec::new() }
}

fn names(connection: &Connection, peer: &Peer) -> bool {
    connection.machine_id() == Some(&peer.machine_id)
        || matches!(
            connection.transport(),
            crate::context::Transport::Management(capability) if *capability.machine() == peer.identity
        )
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Remembered {
    #[serde(default)]
    contexts: BTreeMap<String, Vec<Peer>>,
}

fn remembered_path(config: &Path) -> PathBuf {
    crate::config_dir::ConfigDir::new(config).peers()
}

fn read_remembered(config: &Path) -> Remembered {
    std::fs::read(remembered_path(config))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn remembered(config: &Path, context: &str) -> Vec<Peer> {
    read_remembered(config)
        .contexts
        .remove(context)
        .unwrap_or_default()
}

/// A failed write only loses the fallback, so it is dropped: the command has already entered.
fn remember(config: &Path, context: &str, peers: &[Peer]) {
    use ployz_core::private_fs::{Durability, Replace, TempName, replace_file};
    let mut file = read_remembered(config);
    file.contexts.insert(context.to_owned(), peers.to_vec());
    let Ok(bytes) = serde_json::to_vec(&file) else {
        return;
    };
    let _ = replace_file(
        &remembered_path(config),
        &bytes,
        Replace {
            mode: 0o600,
            durability: Durability::File,
            temp: TempName::Unique,
        },
    );
}

/// A client entering by the first of `connections` that holds each one as the route the
/// person chose to the Server answering on it. Each Server names itself over its own
/// connection, so no route is labelled from Cloud's or another Server's word.
///
/// # Errors
/// Fails when a connection doesn't answer, or two reach the same Server.
pub(super) async fn connect_each(
    connections: Vec<Connection>,
    connector: Arc<dyn Connector>,
) -> Result<Client, Error> {
    let dialed = futures_util::future::try_join_all(connections.into_iter().map(|connection| {
        let connector = Arc::clone(&connector);
        async move {
            let selected = SelectedConnections {
                source: ConnectionSource::Direct,
                connections: vec![connection.clone()],
            };
            let dial = async {
                let client = crate::connect::connect_selected_with(selected, connector).await?;
                let machine = client.entry_id().await?;
                Ok::<_, ConnectError>((client, machine))
            };
            let (client, machine) = dial.await.map_err(|error| {
                Error::from(error).context(format!("No Server answered at {}.", connection.shown()))
            })?;
            Ok::<_, Error>((client, connection.with_machine_id(machine)))
        }
    }))
    .await?;
    let mut routes: Vec<Connection> = Vec::new();
    for (_, connection) in &dialed {
        if let Some(twice) = routes
            .iter()
            .find(|route| route.machine_id() == connection.machine_id())
        {
            return Err(Error::usage(format!(
                "{} and {} reach the same Server. Give each Server's connection once.",
                twice.shown(),
                connection.shown()
            )));
        }
        routes.push(connection.clone());
    }
    let (client, _) = dialed.into_iter().next().ok_or_else(no_servers)?;
    Ok(client.with_routes(Routes::chosen(routes, false)))
}

/// How the last connection `error` reports failed.
fn attempted(error: &Error) -> Option<&ConnectError> {
    let error = error.connect_error()?;
    if let ConnectError::AllFailed {
        last: Some(last), ..
    } = error
    {
        return Some(last);
    }
    Some(error)
}

/// `error`, for a Server on Cloud's route that didn't prove it is in this computer's Cluster.
fn unproven(why: Unproven, error: Error) -> Error {
    let error = error.context(
        "Ployz Cloud's route didn't lead to a Server that proves it's yours, so nothing was \
         signed. To skip that route, add --connect with a Server's SSH address.",
    );
    match why {
        Unproven::OtherKey => error.hint(Hint::Next(crate::sealing_pin::PIN_COMMAND.to_owned())),
        Unproven::NoKey
        | Unproven::TooOld
        | Unproven::Unopened
        | Unproven::NamedAnother
        | Unproven::Transport => error,
    }
}

/// `connections`, each Management Capability one dialing as the Device whose key is at `key`
/// when there is one. SSH and the local socket never read the key.
fn as_device(
    connections: Vec<Connection>,
    key: &std::path::Path,
) -> Result<Vec<Connection>, crate::device::key::KeyError> {
    let management = |connection: &Connection| {
        matches!(
            connection.transport(),
            crate::context::Transport::Management(_)
        )
    };
    if !connections.iter().any(management) {
        return Ok(connections);
    }
    Ok(match crate::device::key::load(key)? {
        Some(secret) => connections
            .into_iter()
            .map(|connection| connection.with_device(secret))
            .collect(),
        None => connections,
    })
}

/// Signed out with no context or local daemon: the fix is signing in, not a config file.
fn signed_out_unless_configured(error: Error, signed_out: bool) -> Error {
    let no_config = matches!(error.context_error(), Some(ContextError::NoConfig));
    if signed_out && no_config {
        LoginError::SignedOut.into()
    } else {
        error
    }
}

/// The credential, read once: what a route is chosen by.
enum Login {
    SignedIn(Credential),
    SignedOut,
    Broken(LoginError),
}

async fn login(matches: &ArgMatches) -> Result<Login, Error> {
    let store = CredentialStore::beside(&super::config_path(matches)?);
    Ok(match cloud::account::from_env(&store).await {
        Ok(credential) => Login::SignedIn(credential),
        Err(LoginError::SignedOut) => Login::SignedOut,
        Err(error) => Login::Broken(error),
    })
}

/// How a command enters the Cluster. `--connect` or `--context` name a Cluster to dial and
/// no credential is read. Otherwise a credential Cloud accepts dials through its Server
/// Access, and signed out the command dials directly. A login that is broken stops every
/// route, since no route can tell whether it was meant to be used.
pub(super) enum Access {
    Cloud(Credential),
    Direct { signed_out: bool },
}

pub(super) async fn access(matches: &ArgMatches, context: Option<&str>) -> Result<Access, Error> {
    if crate::cli::connection(matches).is_some() || context.is_some() {
        return Ok(Access::Direct { signed_out: false });
    }
    match login(matches).await? {
        Login::SignedIn(credential) => Ok(Access::Cloud(credential)),
        Login::SignedOut => Ok(Access::Direct { signed_out: true }),
        Login::Broken(error) => Err(error.into()),
    }
}

pub(super) async fn cloud_sign_in(
    matches: &ArgMatches,
    context: Option<&str>,
) -> Option<Credential> {
    match access(matches, context).await {
        Ok(Access::Cloud(credential)) => Some(credential),
        Ok(Access::Direct { .. }) | Err(_) => None,
    }
}

/// [`connect`], or `None` when Cloud says this Organization has no Servers yet.
pub(super) async fn connect_or_none(
    matches: &ArgMatches,
    context: Option<&str>,
) -> Result<Option<Client>, Error> {
    match access(matches, context).await? {
        Access::Cloud(credential) => {
            let access = cloud::account::server_access(&credential, false).await?;
            let mut dialed = match dial(matches, access).await {
                Err(error) if cleared_holder(&error) => {
                    let access = cloud::account::server_access(&credential, true).await?;
                    dial(matches, access).await?
                }
                dialed => dialed?,
            };
            if let Some(client) = dialed.as_mut() {
                let config = super::config_path(matches)?;
                crate::recovery_copy::offer(Some(&credential), client, &config).await;
            }
            Ok(dialed)
        }
        Access::Direct { signed_out } => {
            let mut client = direct_client(matches, context, signed_out).await?;
            crate::recovery_copy::offer(None, &mut client, &super::config_path(matches)?).await;
            Ok(Some(client))
        }
    }
}

/// The client for `--connect`, `--context`, the current context or the local daemon.
async fn direct_client(
    matches: &ArgMatches,
    context: Option<&str>,
    signed_out: bool,
) -> Result<Client, Error> {
    super::connect_context(matches, context)
        .await
        .map_err(|error| signed_out_unless_configured(error, signed_out))
}

/// [`connect_full`], entered through a Server other than `leaving` while another one is
/// listed, so the entry can carry the removal. The client keeps every connection, the
/// leaving Server's too, so a Leave still dials it directly. Also returns the entry and
/// whether `leaving` had to be avoided.
pub(super) async fn connect_full_avoiding(
    matches: &ArgMatches,
    context: Option<&str>,
    leaving: Option<&Machine>,
) -> Result<(Client, ployz_core::MachineId, bool), Error> {
    let mut client = connect_full(matches, context).await?;
    let entry = client
        .call::<op::DescribeContract>(ployz_core::DescribeContractRequest {}, Call::read())
        .await?
        .machine_id;
    let Some(leaving) = leaving.filter(|leaving| leaving.id == entry) else {
        return Ok((client, entry, false));
    };
    let routes = client.routes().spread();
    let selected = SelectedConnections {
        source: client.connection_source().clone(),
        connections: routes
            .connections()
            .iter()
            .filter(|connection| connection.machine_id().is_some_and(|id| *id != leaving.id))
            .cloned()
            .collect(),
    };
    let demand = client.cluster_demand();
    let (client, entry) = enter_avoiding(matches, selected, demand, Some(routes), leaving).await?;
    Ok((client, entry, true))
}

/// Enter through `selected`, which leaves `leaving` out, keeping `routes` when given: the
/// client and its entry, or a conflict when no other Server answers as the entry.
async fn enter_avoiding(
    matches: &ArgMatches,
    selected: SelectedConnections,
    demand: Option<ClusterDemand>,
    routes: Option<Routes>,
    leaving: &Machine,
) -> Result<(Client, ployz_core::MachineId), Error> {
    let via = selected.source.clone();
    if !selected.connections.is_empty() {
        let mut client =
            crate::connect::connect_demanding(selected, crate::cli::connector(matches), demand)
                .await?;
        if let Some(routes) = routes {
            client = client.with_routes(routes);
        }
        let entry = client
            .call::<op::DescribeContract>(ployz_core::DescribeContractRequest {}, Call::read())
            .await?
            .machine_id;
        if entry != leaving.id {
            return Ok((client, entry));
        }
    }
    Err(Error::conflict(format!(
        "Server {} is the only Server reachable through {via}, so it cannot carry its own removal. \
         Connect through another Server, then retry. No changes made.",
        leaving.name
    )))
}

/// The credential Cloud runs a Server operation under: signed in, with neither `--connect`
/// nor `--context` naming a Cluster to dial, the same rule [`connect`] follows.
pub(super) fn cloud_runs(
    runtime: &tokio::runtime::Runtime,
    matches: &ArgMatches,
) -> Result<Option<Credential>, Error> {
    if names_cluster(matches) {
        return Ok(None);
    }
    signed_in(runtime, matches)
}

/// Whether `--connect` or `--context` names a Cluster to dial.
pub(super) fn names_cluster(matches: &ArgMatches) -> bool {
    crate::cli::connection(matches).is_some() || matches.get_one::<String>("context").is_some()
}

/// The signed-in Cloud credential, or `None` when signed out. Nothing on the command line
/// or in the environment vetoes it.
pub(super) fn signed_in(
    runtime: &tokio::runtime::Runtime,
    matches: &ArgMatches,
) -> Result<Option<Credential>, Error> {
    match runtime.block_on(login(matches))? {
        Login::SignedIn(credential) => Ok(Some(credential)),
        Login::SignedOut => Ok(None),
        Login::Broken(error) => Err(error.into()),
    }
}

/// Whether [`signed_in`] would find something to act with, read from the agent login,
/// `PLOYZ_KEY` and the stored sign-in alone: it never asks Cloud or writes, so a pending
/// code counts as signed out.
pub(super) fn signed_in_locally(matches: &ArgMatches) -> bool {
    crate::cloud::account::acts_with_token()
        || super::config_path(matches).is_ok_and(|config| {
            matches!(CredentialStore::beside(&config).organization(), Ok(Some(_)))
        })
}

/// How a read reaches what it reads.
pub(super) enum Reach {
    /// Through the Servers themselves.
    Dial(Client),
    /// Through Cloud: this credential may read, but Cloud refused it Server access.
    Ask(Credential),
}

/// Reach the Cluster for a read Cloud can also answer, the way [`connect_or_none`] does,
/// except that a credential Cloud refuses Server access, such as a Read only or Deploy
/// token, comes back to ask Cloud instead.
pub(super) async fn reach(
    matches: &ArgMatches,
    context: Option<&str>,
) -> Result<Option<Reach>, Error> {
    reach_or_silent(matches, context)
        .await
        .map_err(|unreached| unreached.error)
}

/// Why [`reach_or_silent`] reached no Server.
pub(super) struct Unreached {
    pub(super) error: Error,
}

impl From<Error> for Unreached {
    fn from(error: Error) -> Self {
        Self { error }
    }
}

/// [`reach`], with the failure that reached no Server.
pub(super) async fn reach_or_silent(
    matches: &ArgMatches,
    context: Option<&str>,
) -> Result<Option<Reach>, Unreached> {
    let signed_out = match access(matches, context).await? {
        Access::Cloud(credential) => {
            let access = match cloud::account::server_access(&credential, false).await {
                Ok(access) => access,
                Err(StoreCallError::Refused(error))
                    if error.code.as_str() == ployz_core::FORBIDDEN_CODE =>
                {
                    return Ok(Some(Reach::Ask(credential)));
                }
                Err(error) => return Err(Error::from(error).into()),
            };
            let dialed = match dial(matches, access).await {
                Err(error) if cleared_holder(&error) => {
                    match cloud::account::server_access(&credential, true).await {
                        Ok(access) => dial(matches, access).await,
                        Err(error) => Err(error.into()),
                    }
                }
                dialed => dialed,
            };
            return match dialed {
                Ok(client) => Ok(client.map(Reach::Dial)),
                Err(error) => Err(error.into()),
            };
        }
        Access::Direct { signed_out } => signed_out,
    };
    match direct_client(matches, context, signed_out).await {
        Ok(client) => Ok(Some(Reach::Dial(client))),
        Err(error) => Err(error.into()),
    }
}

/// What a forget reaches.
pub(super) enum Reached {
    Client(Client),
    /// Through Cloud, whose Servers all failed to answer.
    Unanswered(Credential),
}

/// Reach the Cluster the way [`connect`] does, except that through Cloud a Cluster none of
/// whose Servers answers comes back with the credential, for Cloud to act alone.
pub(super) async fn connect_or_unanswered(
    matches: &ArgMatches,
    context: Option<&str>,
) -> Result<Reached, Error> {
    match access(matches, context).await? {
        Access::Cloud(credential) => {
            let access = cloud::account::server_access(&credential, false).await?;
            let answered = match answering(matches, access).await {
                Err(error) if cleared_holder(&error) => {
                    let access = cloud::account::server_access(&credential, true).await?;
                    answering(matches, access).await?
                }
                answered => answered?,
            };
            Ok(match answered {
                Some(client) => Reached::Client(client),
                None => Reached::Unanswered(credential),
            })
        }
        Access::Direct { signed_out } => direct_client(matches, context, signed_out)
            .await
            .map(Reached::Client),
    }
}

/// Dial through Cloud's Server Access; `None` when Cloud knows Servers and none answers.
async fn answering(
    matches: &ArgMatches,
    mut access: cloud::account::ServerAccess,
) -> Result<Option<Client>, Error> {
    if access.connections.is_empty() {
        return match (access.unreachable.is_empty(), access.refused.is_empty()) {
            (true, true) => Err(no_servers()),
            (false, true) => Ok(None),
            (_, false) => Err(no_server_access(access, Vec::new(), None)),
        };
    }
    let held = held_servers(&access.connections);
    let refused = access.refused.is_empty();
    let connections = annotated(std::mem::take(&mut access.connections), &access);
    match dial_connections(matches, connections, None).await {
        Ok(client) => Ok(Some(client)),
        Err(ConnectError::AllFailed { reached: false, .. }) if refused => Ok(None),
        Err(error @ ConnectError::AllFailed { reached: false, .. }) => {
            Err(no_server_access(access, held, Some(error)))
        }
        Err(error) => Err(error.into()),
    }
}

/// Every Server [`connect`] could enter by, in its order: Cloud's Server Access when
/// signed in, else the `--connect`, `--context` or local daemon connections.
pub(super) async fn entries(
    matches: &ArgMatches,
    context: Option<&str>,
) -> Result<SelectedConnections, Error> {
    let direct = crate::cli::connection(matches);
    let signed_out = match access(matches, context).await? {
        Access::Cloud(credential) => {
            let mut access = cloud::account::server_access(&credential, false).await?;
            if access.connections.is_empty() {
                return Err(
                    if access.unreachable.is_empty() && access.refused.is_empty() {
                        no_servers()
                    } else {
                        no_server_access(access, Vec::new(), None)
                    },
                );
            }
            return Ok(SelectedConnections {
                source: ConnectionSource::Cloud,
                connections: annotated(std::mem::take(&mut access.connections), &access),
            });
        }
        Access::Direct { signed_out } => signed_out,
    };
    crate::connect::resolve_connections(
        &super::config_path(matches)?,
        direct,
        context,
        &ployz_core::MachineLayout::production().socket(),
    )
    .map_err(|error| signed_out_unless_configured(error.into(), signed_out))
}

/// Cloud's dial into this Organization's Servers, holding each connection it handed over as
/// the route to its Server, or `None` when it has none.
async fn dial(
    matches: &ArgMatches,
    access: cloud::account::ServerAccess,
) -> Result<Option<Client>, Error> {
    dial_demanding(matches, access, None).await
}

/// [`dial`], keeping only Servers that meet `demand`.
async fn dial_demanding(
    matches: &ArgMatches,
    mut access: cloud::account::ServerAccess,
    demand: Option<ClusterDemand>,
) -> Result<Option<Client>, Error> {
    if access.connections.is_empty() {
        if access.unreachable.is_empty() && access.refused.is_empty() {
            return Ok(None);
        }
        return Err(no_server_access(access, Vec::new(), None));
    }
    let held = held_servers(&access.connections);
    let connections = annotated(std::mem::take(&mut access.connections), &access);
    match dial_connections(matches, connections, demand).await {
        Ok(client) => Ok(Some(client)),
        Err(error @ ConnectError::AllFailed { reached: false, .. })
            if !held.is_empty() || !access.unreachable.is_empty() || !access.refused.is_empty() =>
        {
            Err(no_server_access(access, held, Some(error)))
        }
        Err(error) => Err(error.into()),
    }
}

/// A dial whose Server says the key Cloud handed over was cleared, as a Clear that lands
/// after a later Set leaves it. Cloud hands a stored key over untried, so the caller asks
/// once more with [`check_holders`](cloud::account::server_access) for a new one.
fn cleared_holder(error: &Error) -> bool {
    matches!(attempted(error), Some(ConnectError::ClientCleared))
}

/// The Servers Cloud handed connections for, held without probing them.
fn held_servers(connections: &[crate::context::Connection]) -> Vec<ployz_core::MachineId> {
    connections
        .iter()
        .filter_map(|connection| connection.machine_id().copied())
        .collect()
}

fn annotated(
    connections: Vec<crate::context::Connection>,
    access: &cloud::account::ServerAccess,
) -> Vec<crate::context::Connection> {
    connections
        .into_iter()
        .map(|connection| {
            let Some(id) = connection.machine_id().copied() else {
                return connection;
            };
            let connection = match access.names.get(&id) {
                Some(name) => connection.with_name(name.clone()),
                None => connection,
            };
            match access.address_hints.get(&id) {
                Some(hints) => connection.with_address_hints(hints.clone()),
                None => connection,
            }
        })
        .collect()
}

async fn dial_connections(
    matches: &ArgMatches,
    connections: Vec<crate::context::Connection>,
    demand: Option<ClusterDemand>,
) -> Result<Client, ConnectError> {
    let selected = SelectedConnections {
        source: ConnectionSource::Cloud,
        connections,
    };
    let routes = Routes::from_cloud(selected.connections.clone(), false);
    let connector = crate::cli::connector(matches);
    Ok(
        crate::connect::connect_demanding(selected, connector, demand)
            .await?
            .with_routes(routes),
    )
}

pub(super) fn no_servers() -> Error {
    Error::conflict("this Organization has no Servers")
        .hint(Hint::Next("ployz server add".into()))
        .with_connect_failure(ConnectFailure::NoServers)
}

/// No Server of `access` gave this command access: the `unanswered` ones it held a
/// connection to and those Cloud couldn't reach didn't answer, and Cloud says why each
/// refused one couldn't. Only with no refusal does it read as [`no_reachable_server`].
fn no_server_access(
    access: cloud::account::ServerAccess,
    mut unanswered: Vec<ployz_core::MachineId>,
    cause: Option<ConnectError>,
) -> Error {
    unanswered.extend(access.unreachable);
    if access.refused.is_empty() {
        return no_reachable_server(unanswered, &access.names, cause);
    }
    let name = |id: &ployz_core::MachineId| {
        access
            .names
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    };
    let message = match (access.refused.as_slice(), unanswered.as_slice()) {
        ([one], []) => format!(
            "Server {} couldn't give this command access: {}",
            name(&one.machine_id),
            one.message
        ),
        (refused, unanswered) => {
            let mut why = refused
                .iter()
                .map(|server| format!("{} said \"{}\"", name(&server.machine_id), server.message))
                .collect::<Vec<_>>();
            why.extend(
                unanswered
                    .iter()
                    .map(|id| format!("{} isn't answering", name(id))),
            );
            format!(
                "No Server could give this command access: {}.",
                why.join("; ")
            )
        }
    };
    let refused = access
        .refused
        .iter()
        .map(|server| json!({ "machine_id": server.machine_id, "message": server.message }))
        .collect::<Vec<_>>();
    Error::detailed_caused(
        RpcErrorCode::Unavailable,
        message,
        json!({ "refused": refused, "unreachable": unanswered }),
        cause,
    )
    .with_connect_failure(ConnectFailure::Refused)
}

/// None of `unreachable` answered, each named where Cloud holds its name; `cause` says how
/// the last attempt failed.
fn no_reachable_server(
    unreachable: Vec<ployz_core::MachineId>,
    names: &BTreeMap<ployz_core::MachineId, String>,
    cause: Option<ConnectError>,
) -> Error {
    let shown = unreachable
        .iter()
        .map(|id| names.get(id).cloned().unwrap_or_else(|| id.to_string()))
        .collect::<Vec<_>>();
    let message = match shown.as_slice() {
        // This CLI's own connection to it failed: Cloud reached it to hand that over.
        [one] if let Some(cause) = &cause => crate::connect::not_answering(one, relayed(cause)),
        [one] => format!(
            "Server {one} isn't answering. If it just joined or restarted, try again in a moment."
        ),
        _ => format!(
            "None of your Servers is answering: {}. If one just joined or restarted, try again in a moment.",
            super::joined(&shown)
        ),
    };
    let relayed = cause.as_ref().is_none_or(relayed);
    Error::detailed_caused(
        RpcErrorCode::Unavailable,
        message,
        json!({ "unreachable": unreachable, "servers": shown }),
        cause,
    )
    .with_connect_failure(ConnectFailure::Unanswered {
        servers: shown,
        relayed,
    })
}

/// Whether `error` is a connection whose last try went through Ployz Cloud's relay.
fn relayed(error: &ConnectError) -> bool {
    matches!(error, ConnectError::AllFailed { relayed: true, .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `error` is Servers Cloud knows that didn't answer, and none that refused.
    fn servers_unanswered(error: &Error) -> bool {
        matches!(
            error.connect_failure(),
            Some(ConnectFailure::Unanswered { .. })
        )
    }
    use crate::handlers::leaf_matches;

    fn config_in(dir: &std::path::Path) -> ArgMatches {
        let config = dir.join("config.json");
        crate::cli::command()
            .try_get_matches_from([
                "ployz",
                "--ployz-config",
                config.to_str().unwrap(),
                "server",
                "ls",
            ])
            .unwrap()
    }

    #[tokio::test]
    async fn a_command_enters_by_its_credential_unless_it_names_a_cluster() {
        let dir = tempfile::tempdir().unwrap();
        let matches = config_in(dir.path());
        let leaf = leaf_matches(&matches);
        assert!(matches!(
            access(leaf, None).await,
            Ok(Access::Direct { signed_out: true })
        ));

        std::fs::write(dir.path().join("cloud.json"), "not a sign-in").unwrap();
        assert!(
            access(leaf, None).await.is_err(),
            "a broken login is not signed out"
        );
        assert!(connect_full(leaf, None).await.is_err());
        assert!(connect_or_none(leaf, None).await.is_err());
        assert!(entries(leaf, None).await.is_err());
        assert!(reach_or_silent(leaf, None).await.is_err());
        assert!(matches!(
            access(leaf, Some("prod")).await,
            Ok(Access::Direct { signed_out: false })
        ));
    }

    #[test]
    fn why_no_server_carried_a_command_is_a_value_not_a_sentence() {
        let none = no_servers();
        assert_eq!(none.connect_failure(), Some(&ConnectFailure::NoServers));
        assert!(!servers_unanswered(&none));
        assert_eq!(none.report().message, "this Organization has no Servers");
        assert_eq!(
            Error::conflict("this Organization has no Servers").connect_failure(),
            None
        );
    }

    #[tokio::test]
    async fn cloud_access_dials_nothing_without_servers_and_names_unreachable_ones() {
        let matches = crate::cli::command()
            .try_get_matches_from(["ployz", "server", "ls"])
            .unwrap();
        let access = |unreachable| cloud::account::ServerAccess {
            connections: Vec::new(),
            unreachable,
            refused: Vec::new(),
            names: [(
                ployz_core::MachineId::parse("b".repeat(32)).unwrap(),
                "box-node-7".to_owned(),
            )]
            .into(),
            address_hints: BTreeMap::new(),
        };
        let dialed = dial(leaf_matches(&matches), access(Vec::new())).await;
        assert!(dialed.unwrap().is_none());

        let offline = ployz_core::MachineId::parse("b".repeat(32)).unwrap();
        let Err(error) = dial(leaf_matches(&matches), access(vec![offline])).await else {
            panic!("dialed without a Server");
        };
        let error = error.report();
        assert_eq!(error.code, RpcErrorCode::Unavailable);
        assert_eq!(
            error.message,
            "Server box-node-7 isn't answering. If it just joined or restarted, try again in a moment."
        );
        assert_eq!(
            error.details.get("unreachable"),
            Some(&json!(["b".repeat(32)]))
        );
    }

    #[tokio::test]
    async fn held_connections_that_reach_no_server_name_the_unreachable_servers() {
        let matches = crate::cli::command()
            .try_get_matches_from(["ployz", "server", "ls"])
            .unwrap();
        let (held, gone) = ("a".repeat(32), "b".repeat(32));
        let access = cloud::account::ServerAccess {
            connections: serde_json::from_value(json!([
                { "machine_id": held, "unix": "/nonexistent/ployz-test/daemon.sock" }
            ]))
            .unwrap(),
            unreachable: vec![ployz_core::MachineId::parse(gone.clone()).unwrap()],
            refused: Vec::new(),
            names: [(
                ployz_core::MachineId::parse(held.clone()).unwrap(),
                "web-1".to_owned(),
            )]
            .into(),
            address_hints: BTreeMap::new(),
        };
        let Err(error) = dial(leaf_matches(&matches), access).await else {
            panic!("dialed a Server that is not there");
        };
        assert!(
            !error.causes().is_empty(),
            "the connect error stays the cause"
        );
        let error = error.report();
        assert_eq!(error.code, RpcErrorCode::Unavailable);
        assert_eq!(
            error.message,
            format!(
                "None of your Servers is answering: web-1, {gone}. If one just joined or restarted, try again in a moment."
            )
        );
        assert_eq!(error.details.get("unreachable"), Some(&json!([held, gone])));
    }

    #[tokio::test]
    async fn a_cluster_whose_servers_all_fail_to_answer_comes_back_unanswered() {
        let matches = crate::cli::command()
            .try_get_matches_from(["ployz", "server", "forget", "web-1"])
            .unwrap();
        let matches = leaf_matches(&matches);
        let unprovisioned = cloud::account::ServerAccess {
            connections: Vec::new(),
            unreachable: vec![ployz_core::MachineId::parse("b".repeat(32)).unwrap()],
            refused: Vec::new(),
            names: BTreeMap::new(),
            address_hints: BTreeMap::new(),
        };
        assert!(answering(matches, unprovisioned).await.unwrap().is_none());

        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let held: cloud::account::ServerAccess = serde_json::from_value(json!({
            "connections": [{ "machine_id": "a".repeat(32), "tcp": closed.to_string() }],
            "unreachable": [],
        }))
        .unwrap();
        assert!(answering(matches, held).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_server_that_refused_cloud_is_not_one_that_did_not_answer() {
        let matches = crate::cli::command()
            .try_get_matches_from(["ployz", "server", "forget", "web-1"])
            .unwrap();
        let matches = leaf_matches(&matches);
        let (refusing, gone) = ("a".repeat(32), "b".repeat(32));
        let access = |unreachable: &[&String]| -> cloud::account::ServerAccess {
            serde_json::from_value(json!({
                "connections": [],
                "unreachable": unreachable,
                "refused": [{ "machine_id": refusing, "message": "Cluster store is not available" }],
                "names": { refusing.clone(): "web-1" },
            }))
            .unwrap()
        };

        let Err(error) = dial(matches, access(&[])).await else {
            panic!("dialed a Server that refused");
        };
        let report = error.report();
        assert_eq!(
            report.message,
            "Server web-1 couldn't give this command access: Cluster store is not available"
        );
        assert!(!servers_unanswered(&error), "{report:?}");
        let Err(error) = answering(matches, access(&[])).await else {
            panic!("a Server that refused is not unanswered");
        };
        assert!(!servers_unanswered(&error));

        let Err(error) = dial(matches, access(&[&gone])).await else {
            panic!("dialed a Server that refused");
        };
        let report = error.report();
        assert_eq!(
            report.message,
            format!(
                "No Server could give this command access: web-1 said \"Cluster store is not available\"; {gone} isn't answering."
            )
        );
        assert_eq!(report.details.get("unreachable"), Some(&json!([gone])));
        assert!(!servers_unanswered(&error), "{report:?}");
    }

    #[test]
    fn full_scope_dials_management_connections_as_the_device() {
        use std::os::unix::fs::PermissionsExt;

        use crate::context::Transport;
        use ployz_core::{ManagementCapability, ManagementIdentity};

        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("device.key");
        let operator = ManagementCapability::new(ManagementIdentity::from_bytes([1; 32]), [2; 32]);
        let ssh: Connection = "root@node-a".parse().unwrap();
        let context = vec![
            Connection::management(operator.to_secret_string()).unwrap(),
            ssh.clone(),
        ];
        let dialed = |connections| {
            let dialed = as_device(connections, &key).unwrap();
            let [management, other] = dialed.as_slice() else {
                panic!("the context's two connections");
            };
            let Transport::Management(capability) = management.transport() else {
                panic!("the context's first connection is a Management Capability");
            };
            assert_eq!(other, &ssh);
            capability.to_secret_string()
        };

        assert_eq!(dialed(context.clone()), operator.to_secret_string());
        std::fs::write(&key, [3; 32]).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            dialed(context.clone()),
            ManagementCapability::new(*operator.machine(), [3; 32]).to_secret_string()
        );

        std::fs::write(&key, b"broken").unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(as_device(vec![ssh.clone()], &key).unwrap(), [ssh]);
        assert!(as_device(context, &key).is_err());
    }

    #[test]
    fn directory_discovery_remembers_each_contexts_servers_without_a_secret() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.yaml");
        let written = r#"{"contexts":{"prod":[{"machine_id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","name":"machine-b","identity":"0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b","addresses":["203.0.113.2"],"later":true}]},"later":1}"#;
        std::fs::write(remembered_path(&config), written).unwrap();

        let prod = remembered(&config, "prod");

        assert_eq!(
            prod,
            [Peer {
                machine_id: ployz_core::MachineId::parse("b".repeat(32)).unwrap(),
                name: ployz_core::MachineName::parse("machine-b").unwrap(),
                identity: ployz_core::ManagementIdentity::from_bytes([0x0b; 32]),
                addresses: vec!["203.0.113.2".parse().unwrap()],
            }],
            "a file a later release wrote, with fields this one doesn't know, still reads"
        );
        remember(&config, "staging", &prod);
        assert_eq!(remembered(&config, "prod"), prod);
        assert_eq!(remembered(&config, "staging"), prod);
        assert!(remembered(&config, "dev").is_empty());
        let device = [9; 32];
        let on_disk = std::fs::read(remembered_path(&config)).unwrap();
        assert!(
            !on_disk.windows(32).any(|window| window == device),
            "the file holds no key"
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(remembered_path(&config))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }

    #[test]
    fn directory_discovery_keeps_an_entry_a_failover_listing_names_without_an_identity() {
        let peer = |hex: char| Peer {
            machine_id: ployz_core::MachineId::parse(hex.to_string().repeat(32)).unwrap(),
            name: ployz_core::MachineName::parse(format!("machine-{hex}")).unwrap(),
            identity: ployz_core::ManagementIdentity::from_bytes([hex as u8; 32]),
            addresses: vec!["203.0.113.1".parse().unwrap()],
        };
        let own = [
            Connection::ssh(crate::context::SshDestination::parse("root@a").unwrap())
                .with_machine_id(peer('a').machine_id),
        ];
        let remembered = [peer('a'), peer('b'), peer('c'), peer('d')];
        // b answered the failover; the entry a is down, listed with no identity; d left.
        let still_listed = [peer('a'), peer('b'), peer('c')]
            .map(|peer| peer.machine_id)
            .into_iter()
            .collect();

        let after = kept(vec![peer('b'), peer('c')], &still_listed, &remembered, &own);

        assert_eq!(after, [peer('a'), peer('b'), peer('c')]);
        assert_eq!(
            of_this_cluster(&own, after.clone()),
            after,
            "the next command must still fail over"
        );
        let gone = std::collections::BTreeSet::new();
        assert_eq!(
            kept(Vec::new(), &gone, &remembered, &own),
            [peer('a')],
            "the Server the context enters by is never forgotten"
        );
    }

    #[test]
    fn directory_discovery_reaches_a_connect_entry_on_its_chosen_route_not_a_listed_one() {
        let peer = |hex: char| Peer {
            machine_id: ployz_core::MachineId::parse(hex.to_string().repeat(32)).unwrap(),
            name: ployz_core::MachineName::parse(format!("machine-{hex}")).unwrap(),
            identity: ployz_core::ManagementIdentity::from_bytes([hex as u8; 32]),
            addresses: Vec::new(),
        };
        let typed = Connection::ssh(crate::context::SshDestination::parse("root@a").unwrap());

        let routes = Routes::chosen(
            naming_entry(vec![typed.clone()], &typed, Some(peer('a').machine_id)),
            true,
        )
        .from_directory(&[peer('a'), peer('b')], [9; 32]);

        let entry = routes
            .connections()
            .iter()
            .find(|route| route.machine_id() == Some(&peer('a').machine_id));
        assert_eq!(
            entry.map(Connection::transport),
            Some(typed.transport()),
            "the entry's listed Management route replaced the SSH one the person typed"
        );
        assert_eq!(
            routes
                .connections()
                .iter()
                .filter(|route| route.machine_id() == Some(&peer('a').machine_id))
                .count(),
            1
        );
        assert!(
            routes
                .connections()
                .iter()
                .any(|route| route.machine_id() == Some(&peer('b').machine_id))
        );
    }

    #[test]
    fn directory_discovery_falls_back_only_within_the_cluster_a_context_still_names() {
        let peer = |hex: char| Peer {
            machine_id: ployz_core::MachineId::parse(hex.to_string().repeat(32)).unwrap(),
            name: ployz_core::MachineName::parse(format!("machine-{hex}")).unwrap(),
            identity: ployz_core::ManagementIdentity::from_bytes([hex as u8; 32]),
            addresses: Vec::new(),
        };
        let remembered = vec![peer('a'), peer('b'), peer('c')];
        let ssh = || Connection::ssh(crate::context::SshDestination::parse("root@host").unwrap());
        let kept = |connections: &[Connection]| {
            of_this_cluster(connections, remembered.clone())
                .into_iter()
                .map(|peer| peer.name.to_string())
                .collect::<Vec<_>>()
        };
        let all = ["machine-a", "machine-b", "machine-c"];

        assert_eq!(kept(&[ssh().with_machine_id(peer('a').machine_id)]), all);
        assert_eq!(
            kept(&[Connection::device_to(peer('b').identity, [9; 32])]),
            all,
            "a Management connection names its Server by identity"
        );
        assert!(
            kept(&[ssh().with_machine_id(peer('d').machine_id)]).is_empty(),
            "a context now naming another Cluster's Server must not enter the old one"
        );
        assert!(kept(&[ssh()]).is_empty());
    }
}
