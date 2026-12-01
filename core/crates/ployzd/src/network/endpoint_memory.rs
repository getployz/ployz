use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex, PoisonError},
};

use ployz_core::{MachineId, SelectedEndpoint};

use crate::machine::{LocalMachineStore, RecordOwner};

pub(crate) struct EndpointMemory {
    local: RecordOwner,
    pending: Arc<Mutex<Pending>>,
}

#[derive(Default)]
struct Pending {
    picks: BTreeMap<MachineId, SelectedEndpoint>,
    queued: bool,
}

impl EndpointMemory {
    pub(crate) fn new(local: RecordOwner) -> Self {
        Self {
            local,
            pending: Arc::default(),
        }
    }

    pub(crate) fn remember(&self, peer: MachineId, endpoint: SelectedEndpoint) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.picks.insert(peer, endpoint);
        if pending.queued {
            return;
        }
        let shared = Arc::clone(&self.pending);
        pending.queued = self
            .local
            .enqueue(move |store| write_pending(store, &shared))
            .inspect_err(|stopped| log(&io::Error::other(*stopped)))
            .is_ok();
    }

    pub(crate) async fn commit(&self, peer: MachineId, endpoint: SelectedEndpoint) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .picks
            .remove(&peer);
        let result = self
            .local
            .mutate(move |store| store.persist_selected_endpoints([(peer, endpoint)]))
            .await
            .map_err(io::Error::other)
            .and_then(|persisted| persisted.map_err(io::Error::other));
        if let Err(error) = result {
            log(&error);
        }
    }
}

fn write_pending(store: &mut LocalMachineStore, pending: &Mutex<Pending>) {
    loop {
        let picks = {
            let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.picks.is_empty() {
                pending.queued = false;
                return;
            }
            std::mem::take(&mut pending.picks)
        };
        if let Err(error) = store.persist_selected_endpoints(picks) {
            log(&error);
        }
    }
}

fn log(error: &(dyn std::error::Error + 'static)) {
    eprintln!(
        "failed to persist observer-local Selected Endpoint: {error}",
        error = ployz_core::error_chain::inline(error),
    );
}
