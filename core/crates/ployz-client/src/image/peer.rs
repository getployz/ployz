//! A peer image pull: open a Machine's image ingest, then have another Machine pull from it.

use ployz_core::{
    EnsureImageIngestRequest, ImageIngestDestination, MachineId, MachineTarget, PeerImagePull,
    PeerPullId, PullImageFromMachineRequest, ServerPhase, op,
};

use crate::{
    cluster::Call,
    connect::{Client, ConnectError},
};

/// A Machine whose image ingest is open, so another Machine can pull from it.
#[derive(Debug)]
pub(super) struct PeerSource {
    pub(super) machine: MachineId,
    pub(super) destination: ImageIngestDestination,
}

impl PeerSource {
    /// Open `machine`'s image ingest.
    ///
    /// # Errors
    /// The call's failure, for the caller to name its Machine and step.
    pub(super) async fn open(
        client: &mut Client,
        machine: MachineId,
    ) -> Result<Self, ConnectError> {
        let opened = client
            .call::<op::EnsureImageIngest>(
                EnsureImageIngestRequest {},
                Call::keyed().to(&MachineTarget::from(&machine)),
            )
            .await?;
        Ok(Self {
            machine,
            destination: opened.destination,
        })
    }

    /// Have `dest` pull `pull` from this Machine, taking `platform`.
    ///
    /// # Errors
    /// The call's failure, for the caller to name its Machine and step.
    pub(super) async fn pull_into(
        &self,
        client: &mut Client,
        dest: &MachineId,
        pull: PeerImagePull,
        platform: &str,
        release: Option<&mut super::holders::Lent<'_>>,
    ) -> Result<(), ConnectError> {
        let target = MachineTarget::from(dest);
        let pulled = client.call::<op::PullImageFromMachine>(
            PullImageFromMachineRequest {
                pull,
                source: self.destination,
                platform: platform.to_owned(),
                id: release.is_some().then(PeerPullId::random),
            },
            Call::keyed().to(&target),
        );
        if let Some(slot) = release {
            crate::cluster::progress::reporting(pulled, |work| {
                if matches!(
                    work.phase,
                    ServerPhase::Pulling {
                        layers_received: true,
                        ..
                    }
                ) {
                    slot.sent();
                }
            })
            .await
        } else {
            pulled.await
        }
        .map(drop)
    }
}
