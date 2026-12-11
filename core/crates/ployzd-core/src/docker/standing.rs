//! The marks the daemon keeps on a Container while an operation is under way: that it is
//! `stopping`, so the Ingress Proxies stop routing to it, that it is `leaving`, so a
//! peer's inspect reports it, and that Docker is `changing` it, so an inspect answers
//! from how it last stood rather than wait on Docker's lock of it. Lifecycle sets them
//! and observation reads them.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ployz_core::ContainerId;
use tokio::sync::watch;

use super::{inspect::Inspected, list_cache::Invalidator};

#[derive(Clone)]
pub(super) struct Standing {
    stopping: watch::Sender<BTreeMap<ContainerId, usize>>,
    leaving: Arc<std::sync::Mutex<BTreeSet<ContainerId>>>,
    changing: Changes,
    seen: Arc<std::sync::Mutex<BTreeMap<ContainerId, Arc<Inspected>>>>,
    invalidator: Invalidator,
}

type Changes = Arc<std::sync::Mutex<BTreeMap<ContainerId, usize>>>;

impl Standing {
    pub(super) fn new(invalidator: Invalidator) -> Self {
        Self {
            stopping: watch::Sender::new(BTreeMap::new()),
            leaving: Arc::default(),
            changing: Arc::default(),
            seen: Arc::default(),
            invalidator,
        }
    }

    /// Mark `container_id` as changing in Docker until the mark drops. Docker holds its
    /// lock of a Container through a start, stop or remove, which on a slow disk takes
    /// seconds, and an inspect meanwhile waits on it.
    pub(super) fn change(&self, container_id: ContainerId) -> Changing {
        *self
            .changing
            .lock()
            .expect("changing marks lock")
            .entry(container_id)
            .or_default() += 1;
        self.invalidator.bump();
        Changing {
            changing: Arc::clone(&self.changing),
            container_id,
            invalidator: self.invalidator.clone(),
        }
    }

    /// Keep `inspected` as how `container_id` last stood in Docker.
    pub(super) fn saw(&self, container_id: ContainerId, inspected: &Inspected) {
        self.seen
            .lock()
            .expect("seen inspects lock")
            .insert(container_id, Arc::new(inspected.clone()));
    }

    /// How `container_id` last stood, while a Docker change of it is under way.
    pub(super) fn before_change(&self, container_id: &ContainerId) -> Option<Arc<Inspected>> {
        if !self
            .changing
            .lock()
            .expect("changing marks lock")
            .contains_key(container_id)
        {
            return None;
        }
        self.seen
            .lock()
            .expect("seen inspects lock")
            .get(container_id)
            .cloned()
    }

    pub(super) fn forget(&self, container_id: &ContainerId) {
        self.seen
            .lock()
            .expect("seen inspects lock")
            .remove(container_id);
    }

    pub(super) fn withdraw(&self, container_id: ContainerId) -> Withdrawal {
        self.stopping.send_if_modified(|stopping| {
            let held = stopping.entry(container_id).or_default();
            *held += 1;
            *held == 1
        });
        self.invalidator.bump();
        Withdrawal {
            stopping: self.stopping.clone(),
            container_id,
            invalidator: self.invalidator.clone(),
        }
    }

    pub(super) fn leave(&self, container_id: ContainerId) -> Leaving {
        self.leaving
            .lock()
            .expect("leaving marks lock")
            .insert(container_id);
        self.invalidator.bump();
        Leaving {
            leaving: Arc::clone(&self.leaving),
            container_id,
            invalidator: self.invalidator.clone(),
        }
    }

    pub(super) fn is_leaving(&self, container_id: &ContainerId) -> bool {
        self.leaving
            .lock()
            .expect("leaving marks lock")
            .contains(container_id)
    }

    pub(super) fn is_withdrawn(&self, container_id: &ContainerId) -> bool {
        self.stopping.borrow().contains_key(container_id)
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<BTreeMap<ContainerId, usize>> {
        self.stopping.subscribe()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn withdrawn_ids(&self) -> BTreeSet<ContainerId> {
        self.stopping.borrow().keys().copied().collect()
    }
}

/// One Docker change's hold on a Container's changing mark.
#[must_use = "the Container is inspected live again when its Changing drops"]
pub(super) struct Changing {
    changing: Changes,
    container_id: ContainerId,
    invalidator: Invalidator,
}

impl Drop for Changing {
    fn drop(&mut self) {
        if let Ok(mut changing) = self.changing.lock()
            && let Some(held) = changing.get_mut(&self.container_id)
        {
            *held -= 1;
            if *held == 0 {
                changing.remove(&self.container_id);
            }
        }
        self.invalidator.bump();
    }
}

/// An Out's hold on a Container's leaving mark.
pub struct Leaving {
    leaving: Arc<std::sync::Mutex<BTreeSet<ContainerId>>>,
    container_id: ContainerId,
    invalidator: Invalidator,
}

impl Drop for Leaving {
    fn drop(&mut self) {
        if let Ok(mut leaving) = self.leaving.lock() {
            leaving.remove(&self.container_id);
        }
        self.invalidator.bump();
    }
}

/// One operation's hold on a Container's `stopping` mark.
#[must_use = "the Container returns to ingress when its Withdrawal drops"]
pub struct Withdrawal {
    stopping: watch::Sender<BTreeMap<ContainerId, usize>>,
    container_id: ContainerId,
    invalidator: Invalidator,
}

impl Drop for Withdrawal {
    fn drop(&mut self) {
        self.stopping.send_if_modified(|stopping| {
            let Some(held) = stopping.get_mut(&self.container_id) else {
                return false;
            };
            *held -= 1;
            if *held > 0 {
                return false;
            }
            stopping.remove(&self.container_id);
            true
        });
        self.invalidator.bump();
    }
}
