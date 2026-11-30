//! The claim tables behind [`ployz_decide::order`]: the create and stop slots and one read-write lock
//! per Service, which [`super::turns`] takes with the access gate in the order the decision
//! gives. A Service's lock lives while some work holds or waits for it.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use ployz_core::QualifiedService;
use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore};

/// How many Docker stops of copies run at once on one Machine.
const STOPS_AT_ONCE: usize = 4;
/// How many creates of copies run at once on one Machine. Work that runs alone takes
/// every slot.
const CREATES_AT_ONCE: u32 = 4;

pub(crate) struct Claims {
    creates: Arc<Semaphore>,
    stops: Arc<Semaphore>,
    services: std::sync::Mutex<BTreeMap<QualifiedService, Weak<RwLock<()>>>>,
}

impl Default for Claims {
    fn default() -> Self {
        Self {
            creates: Arc::new(Semaphore::new(CREATES_AT_ONCE as usize)),
            stops: Arc::new(Semaphore::new(STOPS_AT_ONCE)),
            services: std::sync::Mutex::default(),
        }
    }
}

impl Claims {
    pub(super) async fn stop_slot(&self) -> OwnedSemaphorePermit {
        Arc::clone(&self.stops)
            .acquire_owned()
            .await
            .expect("the stop slots are never closed")
    }

    /// One create slot.
    pub(super) async fn create_slot(&self) -> OwnedSemaphorePermit {
        Arc::clone(&self.creates)
            .acquire_owned()
            .await
            .expect("the create slots are never closed")
    }

    /// Every create slot, once each create under way has ended.
    pub(super) async fn creates(&self) -> OwnedSemaphorePermit {
        Arc::clone(&self.creates)
            .acquire_many_owned(CREATES_AT_ONCE)
            .await
            .expect("the create slots are never closed")
    }

    #[cfg(test)]
    pub(crate) async fn creates_for_test(&self) -> OwnedSemaphorePermit {
        self.creates().await
    }

    pub(super) fn try_creates(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.creates)
            .try_acquire_many_owned(CREATES_AT_ONCE)
            .ok()
    }

    /// `service`'s lock, which lives while some work holds or waits for it.
    pub(super) fn service(&self, service: &QualifiedService) -> Arc<RwLock<()>> {
        let mut services = self
            .services
            .lock()
            .expect("the Service claims are never poisoned");
        services.retain(|_, claim| claim.strong_count() > 0);
        match services.get(service).and_then(Weak::upgrade) {
            Some(claim) => claim,
            None => {
                let claim = Arc::new(RwLock::new(()));
                services.insert(service.clone(), Arc::downgrade(&claim));
                claim
            }
        }
    }
}
