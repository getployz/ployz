//! What this Machine saw of each named peer pull's transfer, for a caller that asks while
//! the pull still runs.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, Weak},
};

use ployz_core::{PeerPullId, PeerPullSent};
use tokio::sync::watch;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Seen {
    Running,
    Sent,
    Ended,
}

/// Each named pull that runs or is asked about, kept only while one of them holds it, so a
/// pull and the call asking about it meet in whichever order they arrive.
#[derive(Default)]
pub(crate) struct Sends {
    pulls: Mutex<HashMap<PeerPullId, Weak<watch::Sender<Seen>>>>,
}

impl Sends {
    fn entry(self: &Arc<Self>, id: PeerPullId) -> Entry {
        let mut pulls = self.pulls.lock().unwrap_or_else(PoisonError::into_inner);
        let seen = pulls.get(&id).and_then(Weak::upgrade).unwrap_or_else(|| {
            let seen = Arc::new(watch::Sender::new(Seen::Running));
            pulls.insert(id, Arc::downgrade(&seen));
            seen
        });
        Entry {
            id,
            seen: Some(seen),
            sends: Arc::clone(self),
        }
    }

    /// The pull named `id`, which reports what it saw until it is dropped.
    pub(crate) fn report(self: &Arc<Self>, id: PeerPullId) -> Report {
        Report(self.entry(id))
    }

    /// What the pull named `id` saw, once it saw its layers sent or ended. A pull that
    /// ended before this asked is never seen, so this waits until its caller leaves.
    pub(crate) async fn sent(self: &Arc<Self>, id: PeerPullId) -> PeerPullSent {
        let entry = self.entry(id);
        let mut seen = entry.seen().subscribe();
        match seen
            .wait_for(|seen| *seen != Seen::Running)
            .await
            .as_deref()
        {
            Ok(Seen::Sent) => PeerPullSent::Sent,
            Ok(Seen::Running | Seen::Ended) | Err(_) => PeerPullSent::Unseen,
        }
    }
}

/// One holder of a named pull's state. Every clone and drop of the state happens under the
/// map's lock, so the last holder to leave removes the pull's row.
struct Entry {
    id: PeerPullId,
    seen: Option<Arc<watch::Sender<Seen>>>,
    sends: Arc<Sends>,
}

impl Entry {
    fn seen(&self) -> &watch::Sender<Seen> {
        self.seen.as_ref().expect("held until drop")
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut pulls = self
            .sends
            .pulls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(seen) = self.seen.take()
            && Arc::strong_count(&seen) == 1
        {
            pulls.remove(&self.id);
        }
    }
}

/// A running named pull. Dropped before [`Report::sent`], it ended unseen.
pub(crate) struct Report(Entry);

impl Report {
    /// Docker reported every layer of the pull received.
    pub(crate) fn sent(&self) {
        self.0.seen().send_replace(Seen::Sent);
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        self.0.seen().send_if_modified(|seen| {
            let running = *seen == Seen::Running;
            if running {
                *seen = Seen::Ended;
            }
            running
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> PeerPullId {
        PeerPullId::random()
    }

    #[tokio::test]
    async fn a_caller_that_asks_before_the_pull_starts_still_hears_it_sent() {
        let sends = Arc::new(Sends::default());
        let pull = id();
        let mut asked = std::pin::pin!(sends.sent(pull));
        assert!(futures_util::poll!(asked.as_mut()).is_pending());
        let report = sends.report(pull);
        assert!(futures_util::poll!(asked.as_mut()).is_pending());
        report.sent();
        assert_eq!(asked.await, PeerPullSent::Sent);
        drop(report);
        assert!(sends.pulls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_pull_that_ends_unseen_answers_the_caller_and_leaves_no_row() {
        let sends = Arc::new(Sends::default());
        let pull = id();
        let report = sends.report(pull);
        let mut asked = std::pin::pin!(sends.sent(pull));
        assert!(futures_util::poll!(asked.as_mut()).is_pending());
        drop(report);
        assert_eq!(asked.await, PeerPullSent::Unseen);
        assert!(sends.pulls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_caller_that_leaves_before_any_pull_leaves_no_row() {
        let sends = Arc::new(Sends::default());
        let mut asked = Box::pin(sends.sent(id()));
        assert!(futures_util::poll!(asked.as_mut()).is_pending());
        drop(asked);
        assert!(sends.pulls.lock().unwrap().is_empty());
    }
}
