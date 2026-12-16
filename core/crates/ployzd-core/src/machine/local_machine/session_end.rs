use ployz_core::{
    AdmittedVersionsRequest, EndSessionRequest, SealingPublicKey, SessionEnded, SessionWitnessed,
    VersionsAdmitted, WitnessSessionRequest,
    authority::{AuthorityRefusal, Ending, Signed, Statement, Timestamp, TrustedKeys, session},
};

use super::{Error, LocalMachine};

pub(super) struct ApprovalClock {
    pub(super) cluster: Option<SealingPublicKey>,
    pub(super) trusted: TrustedKeys,
    pub(super) now: Timestamp,
}

impl LocalMachine {
    pub(super) async fn approval_clock<T: Statement>(
        &self,
        approval: &Signed<T>,
    ) -> Result<ApprovalClock, Error> {
        self.clock_for(approval.carries_session(), Timestamp::now)
            .await
    }

    pub(super) async fn clock_for(
        &self,
        carries_session: bool,
        read: impl FnOnce() -> Timestamp + Send + 'static,
    ) -> Result<ApprovalClock, Error> {
        let record = self.record();
        let cluster = self.cluster_key(record.phase());
        let Some(key) = cluster.filter(|_| carries_session) else {
            return Ok(ApprovalClock {
                cluster,
                trusted: record.trusted_keys(),
                now: self.approvals.observed_now(read).await?,
            });
        };
        let clock = self
            .approvals
            .floor_and_read_session_clock(key, read)
            .await?;
        Ok(ApprovalClock {
            cluster,
            now: clock.now,
            trusted: record.trusted_keys().with_session_clock(clock),
        })
    }

    pub async fn end_session(&self, request: EndSessionRequest) -> Result<SessionEnded, Error> {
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

    pub async fn witness_session(
        &self,
        _request: WitnessSessionRequest,
    ) -> Result<SessionWitnessed, Error> {
        Err(Error::Unavailable("Session witnessing"))
    }

    pub async fn admitted_versions(
        &self,
        _request: AdmittedVersionsRequest,
    ) -> Result<VersionsAdmitted, Error> {
        Err(Error::Unavailable("Session admission history"))
    }
}
