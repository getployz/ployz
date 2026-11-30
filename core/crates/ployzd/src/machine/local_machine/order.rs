//! The claim tables behind [`ployz_decide::order`]: the create lock and one lock per
//! Service, which [`super::turns`] takes with the access gate in the order the decision
//! gives. A Service's lock lives while some work holds or waits for it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use ployz_core::QualifiedService;
use tokio::sync::{Mutex as Claim, OwnedMutexGuard};

#[derive(Default)]
pub(crate) struct Claims {
    creates: Arc<Claim<()>>,
    services: Mutex<BTreeMap<QualifiedService, Weak<Claim<()>>>>,
}

impl Claims {
    pub(super) async fn creates(&self) -> OwnedMutexGuard<()> {
        Arc::clone(&self.creates).lock_owned().await
    }

    pub(super) fn try_creates(&self) -> Option<OwnedMutexGuard<()>> {
        Arc::clone(&self.creates).try_lock_owned().ok()
    }

    pub(super) async fn service(&self, service: &QualifiedService) -> OwnedMutexGuard<()> {
        let claim = {
            let mut services = self
                .services
                .lock()
                .expect("the Service claims are never poisoned");
            services.retain(|_, claim| claim.strong_count() > 0);
            match services.get(service).and_then(Weak::upgrade) {
                Some(claim) => claim,
                None => {
                    let claim = Arc::new(Claim::new(()));
                    services.insert(service.clone(), Arc::downgrade(&claim));
                    claim
                }
            }
        };
        claim.lock_owned().await
    }
}
