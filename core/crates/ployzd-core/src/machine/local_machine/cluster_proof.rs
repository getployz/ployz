use ployz_core::{ClusterProven, ProveClusterRequest};

use super::{Caller, Error, LocalMachine};

impl LocalMachine {
    /// The nonce in `request`'s proof, opened with this Server's Sealing Key for the
    /// management key this call came over. A call over the local socket or routed over the
    /// mesh has no key of its own to open it for.
    ///
    /// # Errors
    /// [`Error::Unavailable`] when this Server holds no Sealing Key, the call came over no
    /// management connection, or the proof doesn't open for it.
    #[expect(clippy::unused_async, reason = "served by the pass-through handlers")]
    pub async fn prove_cluster(
        &self,
        request: ProveClusterRequest,
    ) -> Result<ClusterProven, Error> {
        let Caller::Management(client) = self.call().caller() else {
            return Err(Error::Unavailable(
                "A cluster proof opens only for the management connection it was sealed for.",
            ));
        };
        let key = self
            .held_sealing_key(self.record().phase())
            .ok_or(Error::Unavailable("This Server holds no Sealing Key."))?;
        key.open_cluster_proof(&client, &request.proof)
            .map(|nonce| ClusterProven { nonce })
            .ok_or(Error::Unavailable(
                "The cluster proof doesn't open with this Server's Sealing Key for this connection.",
            ))
    }
}
