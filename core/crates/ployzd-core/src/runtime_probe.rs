//! The owner feed probes the daemon and the private service path independently.
//! A missed round immediately loses positive evidence. Repeated misses name the
//! peer unanswered, without inferring that it left the Cluster.

use std::{collections::BTreeMap, future::Future, net::Ipv4Addr, time::Duration};

use ployz_core::{DescribeContractRequest, MachineId, MachineRpcClient, ManagementAddress, op};
use tokio::{sync::watch, time::Instant};
use tonic::transport::{Channel, Endpoint};

/// How often each peer's daemon is asked.
pub(crate) const PROBE_INTERVAL: Duration = Duration::from_secs(5);
/// How often each peer's service path is echoed. A round of unanswered echoes ends within
/// a second, so a cut path is named within two.
pub(crate) const PATH_INTERVAL: Duration = Duration::from_secs(1);
/// How long one probe waits for an answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Probes in a row a peer must miss before it is named.
const MISSES: u32 = 2;
/// How long a round spreads its probes' starts over, so a large Cluster's probes don't
/// leave at once. Every probe still runs beside the others, so a round of silent peers
/// ends within this plus one probe timeout.
const STAGGER: Duration = Duration::from_millis(250);
/// How long the dialer keeps a channel no probe asks for, as when its peer left the list.
const CHANNEL_IDLE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub(crate) struct Peer {
    pub id: MachineId,
    pub management: ManagementAddress,
    pub gateway: Ipv4Addr,
}

impl From<&ployz_core::Machine> for Peer {
    fn from(machine: &ployz_core::Machine) -> Self {
        Self {
            id: machine.id,
            management: machine.management_address(),
            gateway: machine.subnet.gateway().0,
        }
    }
}

/// Each probed peer's address and its run of counted misses.
#[derive(Default)]
pub(crate) struct Misses(BTreeMap<MachineId, Run>);

struct Run {
    address: ManagementAddress,
    misses: u32,
    counted: Option<Instant>,
}

/// What the probes heard of the peers: those that answered, and those named for their
/// misses. A peer in neither is not known either way yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Heard {
    pub answered: Vec<MachineId>,
    pub unanswered: Vec<MachineId>,
    /// Replies and timeouts on the assigned service subnets. No entry means unknown.
    pub service_paths: BTreeMap<MachineId, bool>,
}

impl Misses {
    /// Only the latest round can prove a reply. Closely spaced misses count
    /// once, so a topology change cannot hurry a peer into the unanswered set.
    pub(crate) fn round(
        &mut self,
        replies: &[(MachineId, ManagementAddress, bool)],
        at: Instant,
        interval: Duration,
    ) -> Heard {
        self.0.retain(|machine, run| {
            replies
                .iter()
                .any(|(probed, address, _)| probed == machine && *address == run.address)
        });
        for (machine, address, answered) in replies {
            let run = self.0.entry(*machine).or_insert(Run {
                address: *address,
                misses: 0,
                counted: None,
            });
            if *answered {
                run.misses = 0;
                run.counted = None;
            } else if run
                .counted
                .is_none_or(|counted| at.saturating_duration_since(counted) >= interval)
            {
                run.misses = run.misses.saturating_add(1);
                run.counted = Some(at);
            }
        }
        let answered: Vec<_> = replies
            .iter()
            .filter_map(|(id, _, ok)| ok.then_some(*id))
            .collect();
        Heard {
            service_paths: BTreeMap::new(),
            answered,
            unanswered: self
                .0
                .iter()
                .filter_map(|(id, run)| (run.misses >= MISSES).then_some(*id))
                .collect(),
        }
    }
}

/// Probe the peers `peers` names, publishing what the probes heard on `heard`: their
/// daemons every `interval`, and their service paths every `path_interval` in a loop of
/// its own, so a cut path leaves DNS and ingress without waiting for a daemon round.
/// Runs until dropped.
pub(crate) async fn probe_peers<P, F>(
    peers: watch::Receiver<Vec<Peer>>,
    heard: watch::Sender<Heard>,
    interval: Duration,
    path_interval: Duration,
    answers: P,
    paths: impl AsyncFn(Vec<(MachineId, Ipv4Addr)>) -> Vec<(MachineId, bool)>,
) where
    P: Fn(ManagementAddress) -> F,
    F: Future<Output = bool>,
{
    tokio::join!(
        probe_daemons(peers.clone(), &heard, interval, answers),
        probe_paths(peers, &heard, path_interval, paths),
    );
}

async fn probe_daemons<P, F>(
    mut peers: watch::Receiver<Vec<Peer>>,
    heard: &watch::Sender<Heard>,
    interval: Duration,
    answers: P,
) where
    P: Fn(ManagementAddress) -> F,
    F: Future<Output = bool>,
{
    let mut misses = Misses::default();
    let mut ticks = ticker(interval);
    loop {
        let (at, round) = next_round(&mut ticks, &mut peers).await;
        let peers_in_round = u32::try_from(round.len()).unwrap_or(u32::MAX);
        let replies =
            futures_util::future::join_all(round.iter().zip(0_u32..).map(|(peer, place)| {
                let start = STAGGER * place / peers_in_round;
                let reply = answers(peer.management);
                async move {
                    tokio::time::sleep(start).await;
                    (peer.id, peer.management, reply.await)
                }
            }))
            .await;
        if peers.has_changed().unwrap_or(true) {
            misses = Misses::default();
            continue;
        }
        let now = misses.round(&replies, at, interval);
        heard.send_modify(|heard| {
            heard.answered = now.answered;
            heard.unanswered = now.unanswered;
        });
    }
}

async fn probe_paths(
    mut peers: watch::Receiver<Vec<Peer>>,
    heard: &watch::Sender<Heard>,
    interval: Duration,
    paths: impl AsyncFn(Vec<(MachineId, Ipv4Addr)>) -> Vec<(MachineId, bool)>,
) {
    let mut ticks = ticker(interval);
    loop {
        let (_, round) = next_round(&mut ticks, &mut peers).await;
        let found = paths(round.iter().map(|peer| (peer.id, peer.gateway)).collect()).await;
        if peers.has_changed().unwrap_or(true) {
            continue;
        }
        let found: BTreeMap<_, _> = found.into_iter().collect();
        heard.send_if_modified(|heard| {
            let changed = heard.service_paths != found;
            heard.service_paths = found;
            changed
        });
    }
}

fn ticker(interval: Duration) -> tokio::time::Interval {
    let mut ticks = tokio::time::interval(interval);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticks
}

/// Waits for the next tick, or for a new peer list, which is probed at once so a stream's
/// first answer needn't wait a tick.
async fn next_round(
    ticks: &mut tokio::time::Interval,
    peers: &mut watch::Receiver<Vec<Peer>>,
) -> (Instant, Vec<Peer>) {
    let at = tokio::select! {
        at = ticks.tick() => at,
        Ok(()) = peers.changed() => {
            ticks.reset();
            Instant::now()
        }
    };
    (at, peers.borrow_and_update().clone())
}

/// Dials peers' Machine APIs over the mesh, keeping one lazy channel per address until a
/// probe on it misses or no probe asks for it for [`CHANNEL_IDLE`].
pub(crate) struct Dialer {
    port: u16,
    timeout: Duration,
    channels: std::sync::Mutex<BTreeMap<ManagementAddress, Dialed>>,
}

struct Dialed {
    channel: Channel,
    asked: Instant,
}

impl Dialer {
    pub(crate) fn new(port: u16) -> Self {
        Self::with_timeout(port, PROBE_TIMEOUT)
    }

    fn with_timeout(port: u16, timeout: Duration) -> Self {
        Self {
            port,
            timeout,
            channels: std::sync::Mutex::default(),
        }
    }

    /// Whether the daemon at `address` replies to a `DescribeContract` within the
    /// timeout. Any reply from it counts, a refusal included; only a call that never
    /// reached a daemon, or no reply in time, is a miss.
    pub(crate) async fn answers(&self, address: ManagementAddress) -> bool {
        let Some(channel) = self.channel(address) else {
            return false;
        };
        let Ok(payload) = op::DescribeContract::into_request(DescribeContractRequest {}).encode()
        else {
            return false;
        };
        let call = async {
            match MachineRpcClient::new(channel)
                .describe_contract(payload)
                .await
            {
                Ok(_) => true,
                // A status the daemon sent carries no source; the client's own
                // transport failures (refused, reset, unreachable) do.
                Err(status) if std::error::Error::source(&status).is_none() => true,
                Err(status) => {
                    tracing::debug!(address = %address.0, %status, "runtime probe missed");
                    false
                }
            }
        };
        let answered = tokio::time::timeout(self.timeout, call)
            .await
            .unwrap_or_else(|_| {
                tracing::debug!(address = %address.0, "runtime probe timed out");
                false
            });
        if !answered {
            // A connection that stalled stays stalled behind its retransmits; dial afresh.
            self.forget(address);
        }
        answered
    }

    fn forget(&self, address: ManagementAddress) {
        if let Ok(mut channels) = self.channels.lock() {
            channels.remove(&address);
        }
    }

    fn channel(&self, address: ManagementAddress) -> Option<Channel> {
        let mut channels = self.channels.lock().ok()?;
        let now = Instant::now();
        channels.retain(|_, dialed| now.duration_since(dialed.asked) < CHANNEL_IDLE);
        if let Some(dialed) = channels.get_mut(&address) {
            dialed.asked = now;
            return Some(dialed.channel.clone());
        }
        let channel = Endpoint::from_shared(format!("http://[{}]:{}", address.0, self.port))
            .ok()?
            .connect_timeout(self.timeout)
            .connect_lazy();
        channels.insert(
            address,
            Dialed {
                channel: channel.clone(),
                asked: now,
            },
        );
        Some(channel)
    }
}

#[cfg(test)]
#[path = "runtime_probe_tests.rs"]
mod tests;
