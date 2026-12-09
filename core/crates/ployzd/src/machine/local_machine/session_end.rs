use ployz_core::{
    AdmittedVersionsRequest, EndSessionRequest, SealingPublicKey, SessionEnded, SessionSigned,
    SessionWitnessed, VersionsAdmitted, WitnessSessionRequest,
    authority::{
        AuthorityRefusal, Ending, SessionWitness, Signed, Statement, Timestamp, TrustedKeys,
        Witnessed, session,
    },
};

use super::{Error, LocalMachine};

pub(super) struct ApprovalClock {
    pub(super) cluster: Option<SealingPublicKey>,
    pub(super) trusted: TrustedKeys,
    pub(super) now: Timestamp,
    pub(super) unseen: Vec<SessionWitness>,
}

impl LocalMachine {
    pub(super) async fn approval_clock<T: Statement>(
        &self,
        approval: &Signed<T>,
    ) -> Result<ApprovalClock, Error> {
        self.clock_for(
            SessionWitness::of(approval).into_iter().collect(),
            Timestamp::now,
        )
        .await
    }

    pub(super) async fn clock_for(
        &self,
        witnesses: Vec<SessionWitness>,
        read: impl FnOnce() -> Timestamp + Send + 'static,
    ) -> Result<ApprovalClock, Error> {
        let record = self.record();
        let cluster = self.cluster_key(record.phase());
        let Some(key) = cluster.filter(|_| !witnesses.is_empty()) else {
            return Ok(ApprovalClock {
                cluster,
                trusted: record.trusted_keys(),
                now: self.approvals.observed_now(read).await?,
                unseen: Vec::new(),
            });
        };
        let mut clock = self
            .approvals
            .floor_and_read_session_clock(key, read)
            .await?;
        let mut unseen = Vec::new();
        for witness in witnesses {
            match self.witnessed_at(&witness).await {
                Some(seen_at) => clock.witnessed.push(Witnessed { witness, seen_at }),
                None => unseen.push(witness),
            }
        }
        Ok(ApprovalClock {
            cluster,
            now: clock.now,
            trusted: record.trusted_keys().with_session_clock(clock),
            unseen,
        })
    }

    pub(super) async fn witnessed_at(&self, witness: &SessionWitness) -> Option<Timestamp> {
        let replicated = self.replicated().ok()?;
        match replicated.session_witnessed_at(witness).await {
            Ok(at) => at,
            Err(error) => {
                tracing::warn!(%error, "couldn't read what a session signed on this replica");
                None
            }
        }
    }

    pub(super) async fn keep_unseen(&self, clock: &ApprovalClock) {
        self.keep_witnesses(&clock.unseen, clock.now).await;
    }

    pub(super) async fn keep_witnesses(&self, signed: &[SessionWitness], at: Timestamp) {
        if signed.is_empty() {
            return;
        }
        let replicated = match self.replicated() {
            Ok(replicated) => replicated,
            Err(error) => {
                tracing::warn!(%error, "couldn't keep what a session signed: no replica here");
                return;
            }
        };
        for witness in signed {
            if let Err(error) = replicated.keep_session_witness(witness, at).await {
                tracing::warn!(%error, grant = %witness.grant, "couldn't keep what a session signed");
            }
        }
    }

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

    pub(crate) async fn witness_session(
        &self,
        request: WitnessSessionRequest,
    ) -> Result<SessionWitnessed, Error> {
        let record = self.record();
        let cluster = self
            .cluster_key(record.phase())
            .ok_or(Error::WitnessRefused(AuthorityRefusal::NoClusterIdentity))?;
        let clock = self
            .approvals
            .floor_and_read_session_clock(cluster, Timestamp::now)
            .await?;
        let trusted = record.trusted_keys();
        let witness = match &request.signed {
            SessionSigned::Rule(rule) => session::witness(rule, &trusted, &clock),
            SessionSigned::Commit(commit) => session::witness(commit, &trusted, &clock),
            SessionSigned::Bundle(bundle) => session::witness(bundle, &trusted, &clock),
        }
        .map_err(Error::WitnessRefused)?;
        self.replicated()?
            .keep_session_witness(&witness, clock.now)
            .await?;
        tracing::info!(grant = %witness.grant, "kept what a session signed");
        Ok(SessionWitnessed { at: clock.now })
    }

    pub(crate) async fn admitted_versions(
        &self,
        request: AdmittedVersionsRequest,
    ) -> Result<VersionsAdmitted, Error> {
        let replicated = self.replicated()?;
        let mut admitted_at = Vec::new();
        for asked in &request.versions {
            admitted_at.push(
                replicated
                    .session_admitted_at(&asked.grant, &asked.version.to_string())
                    .await?,
            );
        }
        Ok(VersionsAdmitted { admitted_at })
    }
}
