use tokio_util::sync::CancellationToken;

use super::{AdminClient, MachineView, ReplicatedStore};
use crate::machine::RecordOwner;

#[derive(Clone)]
pub struct ClusterContext {
    pub replicated: ReplicatedStore,
    pub admin: AdminClient,
}

impl ClusterContext {
    /// `replicated` and `admin` as one Machine's planes use them; `owner`'s record decides
    /// which Machine rows the store accepts.
    pub(crate) fn new(replicated: ReplicatedStore, admin: AdminClient, owner: RecordOwner) -> Self {
        Self {
            replicated: replicated.with_authority(owner),
            admin,
        }
    }
}

#[derive(Clone)]
pub struct ClusterLink {
    pub context: ClusterContext,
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
        let context = ClusterContext::new(store, admin, owner);
        let view = MachineView::start(context.replicated.clone(), shutdown);
        Self { context, view }
    }

    /// The store and the Machines view read through it, as the publisher and the mesh take them.
    #[must_use]
    pub fn observed(&self) -> (ReplicatedStore, MachineView) {
        (self.context.replicated.clone(), self.view.clone())
    }
}
