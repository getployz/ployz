//! One shared view of the replicated Machines table.
//!
//! One task subscribes to Machine changes and re-reads the table when Corrosion
//! reports a change, when the subscription has to be reopened, and on a slow
//! safety interval. Readers borrow the latest snapshot from a watch instead of
//! each querying Corrosion on their own tick.
//!
//! The view is one Entry Machine's observation and can lag a write by the
//! subscription round trip. Decisions that must see the store as it is at the
//! moment they run, such as name checks under the publication guard, read the
//! store directly rather than this view.

use std::{collections::HashMap, ops::Deref, sync::Arc, time::Duration};

use ployz_core::{Machine, MachineId};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{
    ChangeWatch, Debounce, REFRESH_INTERVAL, ReplicatedObservations, ReplicatedStore, Wake,
    WatchPolicy,
};

/// Wait before reopening a failed subscription.
const RETRY_INTERVAL: Duration = Duration::from_secs(1);
/// Quiet window after a change; a join fans several Machine rows out at once.
const DEBOUNCE: Duration = Duration::from_millis(200);
/// Longest a stream of changes can defer a re-read; the quiet window resets, this does not.
const DEBOUNCE_LIMIT: Duration = Duration::from_secs(2);

/// The latest Machines snapshot, or `None` until the first read succeeds.
pub type MachinesSnapshot = Option<Arc<ViewedMachines>>;

/// One read of the Machines table and where each Machine sits in it, indexed once per
/// publication so a lookup by ID reads no other row.
#[derive(Debug, Eq, PartialEq)]
pub struct ViewedMachines {
    read: ReplicatedObservations<Machine, MachineId>,
    positions: HashMap<MachineId, usize>,
}

impl ViewedMachines {
    #[must_use]
    pub fn new(read: ReplicatedObservations<Machine, MachineId>) -> Self {
        let positions = read
            .observations
            .iter()
            .enumerate()
            .map(|(position, machine)| (machine.id, position))
            .collect();
        Self { read, positions }
    }

    #[must_use]
    pub fn get(&self, id: &MachineId) -> Option<&Machine> {
        self.read.observations.get(*self.positions.get(id)?)
    }
}

impl Deref for ViewedMachines {
    type Target = ReplicatedObservations<Machine, MachineId>;

    fn deref(&self) -> &Self::Target {
        &self.read
    }
}

/// Handle to the shared Machines view. Cloning shares the same task.
#[derive(Clone)]
pub struct MachineView {
    latest: watch::Receiver<MachinesSnapshot>,
}

impl MachineView {
    /// Start the view task. It stops when `shutdown` is cancelled.
    #[must_use]
    pub fn start(replicated: ReplicatedStore, shutdown: CancellationToken) -> Self {
        let (publish, latest) = watch::channel(None);
        tokio::spawn(run(replicated, publish, shutdown));
        Self { latest }
    }

    /// The latest snapshot. `None` until Corrosion has answered once.
    #[must_use]
    pub fn current(&self) -> MachinesSnapshot {
        self.latest.borrow().clone()
    }

    /// Every snapshot the view publishes. Closes when the view task stops.
    #[must_use]
    pub fn watch(&self) -> watch::Receiver<MachinesSnapshot> {
        self.latest.clone()
    }

    /// A view frozen at one snapshot; its watch reports closed immediately.
    #[cfg(test)]
    pub(crate) fn fixed(snapshot: MachinesSnapshot) -> Self {
        let (_, latest) = watch::channel(snapshot);
        Self { latest }
    }

    /// A view that holds what the returned sender last sent, `None` until then.
    #[cfg(test)]
    pub(crate) fn fed() -> (watch::Sender<MachinesSnapshot>, Self) {
        let (feed, latest) = watch::channel(None);
        (feed, Self { latest })
    }
}

async fn run(
    replicated: ReplicatedStore,
    publish: watch::Sender<MachinesSnapshot>,
    shutdown: CancellationToken,
) {
    let (replicated, publish) = (&replicated, &publish);
    let mut changes = ChangeWatch::new(
        "Machine view",
        // Read before subscribing: queries can work while subscriptions cannot, and
        // a fresh subscription may follow missed changes.
        move || async move {
            refresh(replicated, publish).await;
            Ok(vec![replicated.subscribe_machine_changes().await?])
        },
        WatchPolicy {
            debounce: Some(Debounce {
                quiet: DEBOUNCE,
                limit: DEBOUNCE_LIMIT,
                settle_snapshots: false,
            }),
            refresh: REFRESH_INTERVAL,
            retry: RETRY_INTERVAL,
        },
        shutdown,
    );
    // The first wake, like each one after a reopen, reads what arrived between the read
    // above and Corrosion registering the subscription, which is in the drained initial
    // snapshot and not a change.
    while let Wake::Changed | Wake::Tick = changes.next().await {
        refresh(replicated, publish).await;
    }
}

async fn refresh(replicated: &ReplicatedStore, publish: &watch::Sender<MachinesSnapshot>) {
    match replicated.machines().await {
        Ok(snapshot) => {
            publish.send_if_modified(|current| {
                if current
                    .as_ref()
                    .is_some_and(|current| current.read == snapshot)
                {
                    return false;
                }
                *current = Some(Arc::new(ViewedMachines::new(snapshot)));
                true
            });
        }
        Err(error) => eprintln!(
            "failed to read the Machines table for the Machine view: {error}",
            error = ployz_core::error_chain::inline(&error),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ployz_core::{
        AdvertisedEndpoint, Machine, MachineId, MachineName, MachineRuntime, WireGuardPublicKey,
    };
    use tokio_util::sync::CancellationToken;

    use super::MachineView;
    use crate::corrosion::fake_cluster;

    fn machine(name: &str, octet: u8) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::random(),
            name: MachineName::parse(name).unwrap(),
            subnet: format!("10.210.{octet}.0/24").parse().unwrap(),
            public_key: WireGuardPublicKey([octet; 32]),
            public_ip: None,
            advertised_endpoints: vec![AdvertisedEndpoint(
                format!("192.0.2.{octet}:51820").parse().unwrap(),
            )],
            runtime: MachineRuntime::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    #[tokio::test]
    async fn publishes_the_table_on_start_and_after_each_change() {
        let (replicated, server) = fake_cluster::store_with_subscriptions().await;
        let first = machine("first", 1);
        replicated.publish_local_machine(&first).await.unwrap();
        let shutdown = CancellationToken::new();
        let view = MachineView::start(replicated.clone(), shutdown.clone());
        let mut latest = view.watch();

        let initial = tokio::time::timeout(Duration::from_secs(2), async {
            latest.wait_for(Option::is_some).await.unwrap().clone()
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(initial.observations, vec![first.clone()]);

        let second = machine("second", 2);
        replicated.publish_local_machine(&second).await.unwrap();
        let updated = tokio::time::timeout(Duration::from_secs(2), async {
            latest
                .wait_for(|snapshot| {
                    snapshot
                        .as_ref()
                        .is_some_and(|snapshot| snapshot.observations.len() == 2)
                })
                .await
                .unwrap()
                .clone()
        })
        .await
        .unwrap()
        .unwrap();
        assert!(updated.observations.contains(&second));
        assert_eq!(updated.get(&second.id), Some(&second));
        assert_eq!(initial.get(&second.id), None);
        assert_eq!(view.current().unwrap().observations.len(), 2);

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), async {
            while latest.changed().await.is_ok() {}
        })
        .await
        .expect("the view closes its watch on shutdown");
        server.abort();
    }

    #[tokio::test]
    async fn serves_queries_while_subscriptions_are_unavailable() {
        let (replicated, server) = fake_cluster::store().await;
        let only = machine("only", 1);
        replicated.publish_local_machine(&only).await.unwrap();
        let shutdown = CancellationToken::new();
        let view = MachineView::start(replicated, shutdown.clone());
        let mut latest = view.watch();

        let snapshot = tokio::time::timeout(Duration::from_secs(2), async {
            latest.wait_for(Option::is_some).await.unwrap().clone()
        })
        .await
        .expect("a view without subscriptions still reads the table")
        .unwrap();
        assert_eq!(snapshot.observations, vec![only]);

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), async {
            while latest.changed().await.is_ok() {}
        })
        .await
        .expect("the view stops on shutdown");
        server.abort();
    }
}
