//! Which peers' daemons answer, for runtime changes.
//!
//! Corrosion runs in its own container, so a stopped daemon leaves gossip Up and its
//! rows as they last were. While a runtime changes stream is open, the entry asks each peer it would call
//! a cheap read; a peer that misses `MISSES` probes in a row, an interval apart, is named
//! unanswered until it answers again, and one that answered is named answered until then.
//! A peer not yet probed is neither. One prober serves every open stream, since they share
//! one producer.

use std::{collections::BTreeMap, future::Future, time::Duration};

use ployz_core::{DescribeContractRequest, MachineId, MachineRpcClient, ManagementAddress, op};
use tokio::{sync::watch, time::Instant};
use tonic::transport::{Channel, Endpoint};

/// How often each peer is asked.
pub(crate) const PROBE_INTERVAL: Duration = Duration::from_secs(5);
/// How long one probe waits for an answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Probes in a row a peer must miss before it is named.
const MISSES: u32 = 2;
/// How long a new prober waits before its first round, so a stream that closes as soon
/// as it has its snapshot asks no peer.
const FIRST_ROUND_DELAY: Duration = Duration::from_millis(500);
/// How long a round spreads its probes' starts over, so a large Cluster's probes don't
/// leave at once. Every probe still runs beside the others, so a round of silent peers
/// ends within this plus one probe timeout.
const STAGGER: Duration = Duration::from_millis(250);
/// How long the dialer keeps a channel no probe asks for, as when its peer left the list.
const CHANNEL_IDLE: Duration = Duration::from_secs(60);

/// Each probed peer's address and its run of counted misses.
#[derive(Default)]
pub(crate) struct Misses(BTreeMap<MachineId, Run>);

struct Run {
    address: ManagementAddress,
    misses: u32,
    counted: Option<Instant>,
    /// It answered a probe at `address`.
    answered: bool,
}

/// What the probes heard of the peers: those that answered, and those named for their
/// misses. A peer in neither is not known either way yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Heard {
    pub answered: Vec<MachineId>,
    pub unanswered: Vec<MachineId>,
}

impl Misses {
    /// Record one round of `replies`, each a peer, the address probed and whether it
    /// answered, made at `at`. Returns what the probes heard: the peers that have now missed
    /// `MISSES` probes in a row are unanswered, and the others that answered at least once
    /// are answered, a single miss since included. A miss counts only once `interval` has
    /// passed since that peer's last counted one, so a round brought forward by a new peer
    /// list can't hurry a name. A peer not in `replies`, or probed at a new address, starts
    /// again from zero.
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
                answered: false,
            });
            if *answered {
                run.misses = 0;
                run.counted = None;
                run.answered = true;
            } else if run
                .counted
                .is_none_or(|counted| at.saturating_duration_since(counted) >= interval)
            {
                run.misses = run.misses.saturating_add(1);
                run.counted = Some(at);
            }
        }
        let mut heard = Heard::default();
        for (machine, run) in &self.0 {
            if run.misses >= MISSES {
                heard.unanswered.push(*machine);
            } else if run.answered {
                heard.answered.push(*machine);
            }
        }
        heard
    }
}

/// Probe the peers `peers` names every `PROBE_INTERVAL`, publishing what the probes heard
/// on `heard` whenever it changes. Runs until dropped.
pub(crate) async fn probe_peers<P, F>(
    mut peers: watch::Receiver<Vec<(MachineId, ManagementAddress)>>,
    heard: watch::Sender<Heard>,
    interval: Duration,
    answers: P,
) where
    P: Fn(ManagementAddress) -> F,
    F: Future<Output = bool>,
{
    let mut misses = Misses::default();
    tokio::time::sleep(FIRST_ROUND_DELAY).await;
    let mut ticks = tokio::time::interval(interval);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // A new peer list is probed at once, so a stream's first answer needn't wait a tick.
        let at = tokio::select! {
            at = ticks.tick() => at,
            Ok(()) = peers.changed() => {
                let at = Instant::now();
                ticks.reset();
                at
            }
        };
        let round = peers.borrow_and_update().clone();
        let peers_in_round = u32::try_from(round.len()).unwrap_or(u32::MAX);
        let replies = futures_util::future::join_all(round.iter().zip(0_u32..).map(
            |((machine, address), place)| {
                let start = STAGGER * place / peers_in_round;
                let reply = answers(*address);
                async move {
                    tokio::time::sleep(start).await;
                    (*machine, *address, reply.await)
                }
            },
        ))
        .await;
        let now = misses.round(&replies, at, interval);
        heard.send_if_modified(|current| {
            let changed = *current != now;
            if changed {
                *current = now;
            }
            changed
        });
    }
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
