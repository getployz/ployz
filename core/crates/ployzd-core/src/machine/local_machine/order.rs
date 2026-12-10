//! The claim tables behind [`ployz_decide::order`]: the stop slots, the create lock, the
//! membership lock and one read-write lock per Service, which [`super::turns`] takes with
//! the access gate in the order the decision gives. A Service's lock lives while some work holds or waits for it.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use ployz_core::QualifiedService;
use tokio::sync::{Mutex, OwnedMutexGuard, OwnedSemaphorePermit, RwLock, Semaphore};

/// How many Docker stops of copies run at once on one Machine.
const STOPS_AT_ONCE: usize = 4;

pub struct Claims {
    creates: Arc<Mutex<()>>,
    members: Arc<Mutex<()>>,
    stops: Arc<Semaphore>,
    services: std::sync::Mutex<BTreeMap<QualifiedService, Weak<RwLock<()>>>>,
    pub(crate) creates_line: Arc<crate::progress::Line>,
    pub(crate) pulse: crate::progress::Pulse,
    pub(crate) liveness: crate::progress::Liveness,
}

impl Default for Claims {
    fn default() -> Self {
        Self {
            creates: Arc::default(),
            members: Arc::default(),
            stops: Arc::new(Semaphore::new(STOPS_AT_ONCE)),
            services: std::sync::Mutex::default(),
            creates_line: Arc::default(),
            pulse: crate::progress::Pulse::default(),
            liveness: crate::progress::Liveness::default(),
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

    pub(super) async fn creates(&self) -> OwnedMutexGuard<()> {
        Arc::clone(&self.creates).lock_owned().await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn creates_for_test(&self) -> OwnedMutexGuard<()> {
        self.creates().await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn service_for_test(
        &self,
        service: &QualifiedService,
    ) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        self.service(service).write_owned().await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn service_holders_for_test(&self, service: &QualifiedService) -> usize {
        Arc::strong_count(&self.service(service)) - 1
    }

    #[cfg(test)]
    pub(crate) fn create_lock_handles_for_test(&self) -> usize {
        Arc::strong_count(&self.creates) - 1
    }

    pub(super) async fn members(&self) -> OwnedMutexGuard<()> {
        Arc::clone(&self.members).lock_owned().await
    }

    pub(super) fn try_creates(&self) -> Option<OwnedMutexGuard<()>> {
        Arc::clone(&self.creates).try_lock_owned().ok()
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
