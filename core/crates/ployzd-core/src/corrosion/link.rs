use tokio_util::sync::CancellationToken;

use super::{AdminClient, MachineView, ReplicatedStore};
use crate::machine::RecordOwner;

#[derive(Clone)]
pub struct ClusterLink {
    pub replicated: ReplicatedStore,
    pub admin: AdminClient,
    pub view: MachineView,
}

impl ClusterLink {
    #[must_use]
    pub fn start(
        store: ReplicatedStore,
        admin: AdminClient,
        owner: RecordOwner,
        shutdown: CancellationToken,
    ) -> Self {
        let replicated = store.with_authority(owner);
        let view = MachineView::start(replicated.clone(), shutdown);
        Self {
            replicated,
            admin,
            view,
        }
    }

    #[must_use]
    pub fn observed(&self) -> (ReplicatedStore, MachineView) {
        (self.replicated.clone(), self.view.clone())
    }
}
