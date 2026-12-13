//! Each process owns one connection. SQLite increments data_version for a
//! commit by another connection and total_changes for this connection.
use super::{ApiClient, Error, ReplicatedStore};
use std::time::Duration;
use tokio::time::{self, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

pub struct Subscription {
    client: ApiClient,
    last: Option<(u64, i64)>,
    check: time::Interval,
}

impl ReplicatedStore {
    #[must_use]
    pub fn subscribe(&self) -> Subscription {
        let mut check = time::interval(Duration::from_millis(100));
        check.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Subscription {
            client: self.api.clone(),
            last: None,
            check,
        }
    }
}

impl Subscription {
    pub async fn changed(&mut self) -> Result<(), Error> {
        loop {
            self.check.tick().await;
            let stamp = self.client.stamp().await?;
            if self.last.replace(stamp) != Some(stamp) {
                return Ok(());
            }
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Wake {
    Changed,
    Tick,
    Shutdown,
}

pub(crate) struct ChangeWatch {
    store: Subscription,
    refresh: time::Interval,
    shutdown: CancellationToken,
}

impl ChangeWatch {
    pub(crate) fn new(
        store: &ReplicatedStore,
        period: Duration,
        shutdown: CancellationToken,
    ) -> Self {
        let mut refresh = time::interval_at(time::Instant::now() + period, period);
        refresh.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Self {
            store: store.subscribe(),
            refresh,
            shutdown,
        }
    }

    pub(crate) async fn next(&mut self) -> Wake {
        tokio::select! {
            biased;
            () = self.shutdown.cancelled() => Wake::Shutdown,
            _ = self.refresh.tick() => Wake::Tick,
            change = self.store.changed() => match change {
                Ok(()) => Wake::Changed,
                Err(error) => {
                    tracing::warn!(%error, "cannot check local catalog");
                    Wake::Tick
                }
            },
        }
    }
}
