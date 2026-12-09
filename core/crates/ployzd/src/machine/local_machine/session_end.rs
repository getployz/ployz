use ployz_core::{
    AdmittedVersionsRequest, EndSessionRequest, SessionEnded, VersionsAdmitted,
    authority::{AuthorityRefusal, Ending, Timestamp, session, version::MAX_PRESENTED},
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

    pub(crate) async fn admitted_versions(
        &self,
        request: AdmittedVersionsRequest,
    ) -> Result<VersionsAdmitted, Error> {
        let replicated = self.replicated()?;
        let mut admitted_at = Vec::new();
        for asked in request.versions.iter().take(MAX_PRESENTED) {
            admitted_at.push(
                replicated
                    .session_admitted_at(&asked.grant, &asked.version.to_string())
                    .await?,
            );
        }
        Ok(VersionsAdmitted { admitted_at })
    }
}
