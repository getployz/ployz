//! A peer image pull: open a Machine's image ingest, then have another Machine pull from it.

use ployz_core::{
    AwaitPeerPullSentRequest, EnsureImageIngestRequest, ImageIngestDestination, MachineId,
    MachineTarget, PeerImagePull, PeerPullId, PeerPullSent, PullImageFromMachineRequest, op,
};

use crate::{
    cluster::{Call, NoLimit},
    connect::{Client, ConnectError},
};

/// A Machine whose image ingest is open, so another Machine can pull from it.
#[derive(Debug)]
pub(super) struct PeerSource {
    pub(super) machine: MachineId,
    pub(super) destination: ImageIngestDestination,
}

impl PeerSource {
    /// Open `machine`'s image ingest. The open may start the helper, so it waits the time a
    /// live Machine's mutation gets: a source that holds the call longer counts as silent.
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
                Call::converging()
                    .to(&MachineTarget::from(&machine))
                    .budget(crate::cluster::LIVE_MUTATION_REPLY_TIMEOUT),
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
    ) -> Result<(), ConnectError> {
        client
            .call::<op::PullImageFromMachine>(
                PullImageFromMachineRequest {
                    pull,
                    source: self.destination,
                    platform: platform.to_owned(),
                    id: None,
                },
                Call::converging().to(&MachineTarget::from(dest)),
            )
            .await
            .map(drop)
    }

    /// [`Self::pull_into`], calling `sent` once `dest` reports it received every layer
    /// from this Machine while its pull still runs. A destination that saw no such thing,
    /// or that predates the report and refuses the question, never calls it, and the pull
    /// answers as before.
    ///
    /// # Errors
    /// The pull's failure, for the caller to name its Machine and step. The question's
    /// failure is no failure: it only leaves `sent` uncalled.
    pub(super) async fn pull_into_reporting_sent(
        &self,
        client: &mut Client,
        dest: &MachineId,
        pull: PeerImagePull,
        platform: &str,
        sent: impl FnOnce(),
    ) -> Result<(), ConnectError> {
        let target = MachineTarget::from(dest);
        let id = PeerPullId::random();
        let mut asking = client.clone();
        let pulled = client.call::<op::PullImageFromMachine>(
            PullImageFromMachineRequest {
                pull,
                source: self.destination,
                platform: platform.to_owned(),
                id: Some(id),
            },
            Call::converging().to(&target),
        );
        let heard = asking.call::<op::AwaitPeerPullSent>(
            AwaitPeerPullSentRequest { pull: id },
            Call::read()
                .to(&target)
                .without_limit(NoLimit::CallerStopsWaiting),
        );
        let mut pulled = std::pin::pin!(pulled);
        tokio::select! {
            biased;
            result = &mut pulled => return result.map(drop),
            Ok(PeerPullSent::Sent) = heard => sent(),
        }
        pulled.await.map(drop)
    }
}
