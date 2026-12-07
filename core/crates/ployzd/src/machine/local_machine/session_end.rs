use ployz_core::{
    EndSessionRequest, SessionEnded,
    authority::{AuthorityRefusal, Ending, Timestamp, session},
};

use super::{Error, LocalMachine};

impl LocalMachine {
    pub(crate) async fn end_session(
        &self,
        request: EndSessionRequest,
    ) -> Result<SessionEnded, Error> {
        let record = self.record();
        let cluster = self
            .cluster_key(record.phase())
            .ok_or(Error::SessionRefused(AuthorityRefusal::NoClusterIdentity))?;
        let clock = self
            .approvals
            .floor_and_read_session_clock(cluster, Timestamp::now)
            .await?;
        let ending = session::verify_end(&request.end, &record.trusted_keys(), &clock)
            .map_err(Error::SessionRefused)?;
        Ok(match ending {
            Ending::Keep { grant, expires_at } => {
                self.approvals.end_session(grant, expires_at).await?;
                tracing::info!(%grant, "session ended");
                SessionEnded::Ended
            }
            Ending::Over => SessionEnded::Over,
        })
    }
}
