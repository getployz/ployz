use std::{collections::BTreeMap, path::Path, pin::Pin, sync::Arc, time::Duration};

use futures_util::{StreamExt, stream::FuturesUnordered};
use ployz_core::{MachineLayout, Retry, RpcError};
use tokio::time::{Instant, Sleep};

use crate::context::{Connection, ConnectionSource, SelectedConnections, Transport};

pub use crate::cluster::{
    Budgeted, Call, Carried, Client, Deadline, MachineImagesObservation, Once, Pacing, Repeat,
    Replays, Wait, Waiting, WaitsFor, WhileAnswering, connect_one, patience, replay,
};
pub use crate::transport::*;

/// A failure, and whether no Machine sent it: the dial failed, or the call went out and
/// no status came back. A Machine's own refusal is `unanswered: false`, and so is a call
/// whose dial failed before it went out, since no Machine got it.
#[derive(Debug)]
pub struct CallError {
    pub error: RpcError,
    pub unanswered: bool,
    /// This client's dial failed before the call went out.
    pub target_unreached: bool,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for CallError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

impl From<ConnectError> for CallError {
    fn from(error: ConnectError) -> Self {
        Self {
            unanswered: (error.unreached() || error.unreplied()) && !error.target_unreached(),
            target_unreached: error.target_unreached(),
            error: error.into(),
        }
    }
}

impl From<RpcError> for CallError {
    fn from(error: RpcError) -> Self {
        Self {
            error,
            unanswered: false,
            target_unreached: false,
        }
    }
}

impl From<CallError> for RpcError {
    fn from(failure: CallError) -> Self {
        failure.error
    }
}

/// Select the first confirmed connection before any operation is dispatched.
///
/// # Errors
/// Returns connection/identity failures; an empty connection list is invalid.
pub async fn connect_connections(
    connections: Vec<Connection>,
    connector: Arc<dyn Connector>,
) -> Result<Client, RpcError> {
    Ok(connect_expecting(connections, connector, None).await?)
}

/// [`connect_connections`], keeping whether a Machine refused or none answered, and only
/// an entry in `expect`'s Cluster when it names one.
///
/// # Errors
/// As [`connect_connections`]; when every entry belongs to another Cluster, the last one's
/// [`ConnectError::ClusterMismatch`].
pub async fn connect_expecting(
    connections: Vec<Connection>,
    connector: Arc<dyn Connector>,
    expect: Option<ClusterExpectation>,
) -> Result<Client, CallError> {
    if connections.is_empty() {
        return Err(RpcError::invalid_argument("connections must not be empty").into());
    }
    let named = connections.clone();
    let selected = SelectedConnections {
        source: ConnectionSource::Direct,
        connections,
    };
    let client = match expect {
        Some(expect) => connect_selected_expecting(selected, connector, expect).await?,
        None => connect_selected_with(selected, connector).await?,
    }
    .naming_ssh(&named);
    Ok(client)
}

/// [`connect_selected_with`], keeping only an entry in `expect`'s Cluster.
///
/// # Errors
///
/// As [`connect_selected_with`]; a candidate in another Cluster fails as
/// [`ConnectError::ClusterMismatch`] and the race moves on.
pub async fn connect_selected_expecting(
    selected: SelectedConnections,
    connector: Arc<dyn Connector>,
    expect: ClusterExpectation,
) -> Result<Client, ConnectError> {
    connect_demanding(selected, connector, Some(ClusterDemand::Reports(expect))).await
}

/// [`connect_selected_with`], keeping only an entry that meets `demand`, which every other
/// Server the client dials must meet too.
///
/// # Errors
///
/// As [`connect_selected_with`]; a candidate that doesn't meet it fails and the race moves on.
pub async fn connect_demanding(
    selected: SelectedConnections,
    connector: Arc<dyn Connector>,
    demand: Option<ClusterDemand>,
) -> Result<Client, ConnectError> {
    connect_selected(selected, connector, true, demand.as_ref()).await
}

/// Walk every connection and keep the first whose daemon answers. Each connection
/// starts when the one before it fails or stays silent for its [`entry_stagger`].
///
/// A tunnel or lazy channel is not enough. Confirmation is one-shot so a down
/// daemon cannot stall the walk or consume unary retries.
///
/// # Errors
///
/// Returns [`ConnectError::SshClientMissing`] when the local ssh client cannot
/// be spawned, only SSH connections remain and no earlier daemon answered. Returns
/// [`ConnectError::AllFailed`] after every connection is tried.
pub async fn connect_selected_with(
    selected: SelectedConnections,
    connector: Arc<dyn Connector>,
) -> Result<Client, ConnectError> {
    connect_selected(selected, connector, true, None).await
}

/// [`connect_selected_with`] without the race: each connection starts only once the one
/// before it fails, for a caller that acts on the entry itself and so must reach the
/// first one that answers, however slowly.
///
/// # Errors
///
/// As [`connect_selected_with`].
pub async fn connect_selected_in_order(
    selected: SelectedConnections,
    connector: Arc<dyn Connector>,
) -> Result<Client, ConnectError> {
    connect_selected(selected, connector, false, None).await
}

async fn connect_selected(
    mut selected: SelectedConnections,
    connector: Arc<dyn Connector>,
    race: bool,
    demand: Option<&ClusterDemand>,
) -> Result<Client, ConnectError> {
    if race {
        spread_remote_tiers(&mut selected.connections);
    }
    let mut failures = BTreeMap::new();
    {
        let (source, connector) = (&selected.source, &connector);
        let mut queued = selected.connections.iter().enumerate();
        let mut dialing = FuturesUnordered::new();
        let stagger = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(stagger);
        // Dials the next connection, if any, and says whether more are queued.
        let mut dial_next = |dialing: &mut FuturesUnordered<_>, stagger: Pin<&mut Sleep>| {
            if let Some((index, connection)) = queued.next() {
                let beside = !dialing.is_empty();
                stagger.reset(Instant::now() + entry_stagger(connection.transport()));
                dialing.push(async move {
                    let outcome = connect_one(connection, source, connector, beside, demand).await;
                    (index, connection, outcome)
                });
            }
            queued.len() > 0
        };
        let mut more = dial_next(&mut dialing, stagger.as_mut());
        while !dialing.is_empty() {
            tokio::select! {
                Some((index, connection, outcome)) = dialing.next() => {
                    let error = match outcome {
                        Ok(mut client) => {
                            if let Some(check) = client.cluster_check_mut() {
                                check.foreign = failures
                                    .values()
                                    .filter_map(|(_, error)| {
                                        if let ConnectError::ClusterMismatch { machine_id } = error {
                                            Some(*machine_id)
                                        } else {
                                            None
                                        }
                                    })
                                    .collect();
                            }
                            return Ok(client);
                        }
                        Err(error) => error,
                    };
                    failures.insert(index, (connection, error));
                    more = dial_next(&mut dialing, stagger.as_mut());
                }
                () = &mut stagger, if race && more => {
                    more = dial_next(&mut dialing, stagger.as_mut());
                }
            }
        }
    }
    let mut last_error: Option<ConnectError> = None;
    let mut server = None;
    let mut relayed = false;
    let mut retry = Retry::Never;
    let mut reached = false;
    for (index, (connection, error)) in failures {
        if matches!(error, ConnectError::SshClientMissing)
            && !reached
            && selected
                .connections
                .iter()
                .skip(index + 1)
                .all(|next| matches!(next.transport(), Transport::Ssh { .. }))
        {
            return Err(error);
        }
        if error.retry() != Retry::Never {
            retry = Retry::AfterRestart;
        }
        reached |= !error.unreached();
        // A Server that needs an upgrade is the one failure the user can act on, so it
        // outlasts the failures after it (#3763).
        if error.needs_upgrade() || !last_error.as_ref().is_some_and(ConnectError::needs_upgrade) {
            last_error = Some(error);
            server = connection.server();
            relayed = matches!(connection.transport(), Transport::Management(_));
        }
    }
    Err(ConnectError::AllFailed {
        selection: selected.source,
        attempts: selected.connections.len(),
        server,
        relayed,
        retry,
        reached,
        last: last_error.map(Box::new),
    })
}

fn spread_remote_tiers(connections: &mut [Connection]) {
    let mut seed = None;
    for tier in connections.chunk_by_mut(|left, right| {
        std::mem::discriminant(left.transport()) == std::mem::discriminant(right.transport())
    }) {
        if tier.len() > 1
            && tier.first().is_some_and(|connection| {
                matches!(connection.transport(), Transport::Management(_))
            })
        {
            let state = seed.get_or_insert_with(|| uuid::Uuid::new_v4().as_u128() as u64);
            shuffle(tier, state);
        }
    }
}

fn shuffle<T>(values: &mut [T], state: &mut u64) {
    for upper in (1..values.len()).rev() {
        *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        values.swap(upper, (z as usize) % (upper + 1));
    }
}

/// Select a management connection under [`DEFAULT_SSH_TIMEOUT`].
///
/// # Errors
///
/// Returns configuration or connection errors when no selected entry is reachable.
pub async fn connect(
    config_path: &Path,
    direct: Option<&str>,
    context_override: Option<&str>,
) -> Result<Client, ConnectError> {
    connect_with_ssh_timeout(config_path, direct, context_override, DEFAULT_SSH_TIMEOUT).await
}

/// Select a management connection with the supplied SSH setup budget.
///
/// # Errors
///
/// Returns configuration or connection errors when no selected entry is reachable.
pub async fn connect_with_ssh_timeout(
    config_path: &Path,
    direct: Option<&str>,
    context_override: Option<&str>,
    ssh_timeout: Duration,
) -> Result<Client, ConnectError> {
    let selected = resolve_connections(
        config_path,
        direct,
        context_override,
        &MachineLayout::production().socket(),
    )?;
    connect_selected_with(
        selected,
        Arc::new(SystemConnector::default().with_ssh_timeout(ssh_timeout)),
    )
    .await
}

#[cfg(any(test, feature = "test-support"))]
#[path = "connect/test_support.rs"]
pub mod test_support;
