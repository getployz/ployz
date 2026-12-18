use ployz_core::{
    AdmittedVersionsRequest, EndSessionRequest, SealingPublicKey, SessionAdmitted, SessionEnded,
    SessionSigned, SessionWitnessed, VersionsAdmitted, WitnessSessionRequest,
    authority::{
        AuthorityRefusal, Ending, Installation, Member, ReceiptProof, ReceiptTrust, Receipted,
        SessionClock, SessionWitness, Signed, Signer, Statement, Timestamp, TrustedKeys, receipt,
        session,
    },
};

use super::{Error, LocalMachine};
use crate::machine::LocalMachineRecord;

pub(super) struct ApprovalClock {
    pub(super) cluster: Option<SealingPublicKey>,
    pub(super) trusted: TrustedKeys,
    pub(super) now: Timestamp,
}

/// This Server as a receipt issuer: the Member its roster names it, signing with its
/// Waypost key.
pub(crate) struct Issuer {
    installation: Installation,
    member: Member,
    signer: Signer,
}

impl Issuer {
    /// This Server's issuer while it is a Member of a roster with a Cluster key.
    pub(super) fn of(record: &LocalMachineRecord, cluster: SealingPublicKey) -> Option<Self> {
        Self::new(
            installation(record, cluster)?,
            Member::from(record.machine()?),
            Signer::from_seed(&record.waypost_secret.0),
        )
    }

    /// An issuer signing as `member`, when `signer` is its Waypost key.
    pub(super) fn new(installation: Installation, member: Member, signer: Signer) -> Option<Self> {
        (signer.public().as_bytes() == &member.waypost_key.0).then_some(Self {
            installation,
            member,
            signer,
        })
    }

    pub(super) fn issue(&self, receipted: Receipted, at: Timestamp) -> Option<ReceiptProof> {
        receipt::issue(receipted, self.installation, &self.member, &self.signer, at)
    }
}

fn installation(record: &LocalMachineRecord, cluster: SealingPublicKey) -> Option<Installation> {
    record.require_participating().ok()?;
    let roster = record.roster()?;
    Some(Installation {
        root: roster.root,
        network: roster.network,
        cluster,
    })
}

pub(super) fn receipt_trust(
    record: &LocalMachineRecord,
    cluster: SealingPublicKey,
) -> Option<ReceiptTrust> {
    Some(ReceiptTrust {
        installation: installation(record, cluster)?,
        issuers: record.assignments().iter().map(Member::from).collect(),
    })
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
        let clock = self.session_clock(&record, key, read).await?;
        Ok(ApprovalClock {
            cluster,
            now: clock.now,
            trusted: record.trusted_keys().with_session_clock(clock),
        })
    }

    /// This Server's floored session clock, taking receipts from its current Members.
    pub(super) async fn session_clock(
        &self,
        record: &LocalMachineRecord,
        cluster: SealingPublicKey,
        read: impl FnOnce() -> Timestamp + Send + 'static,
    ) -> Result<SessionClock, Error> {
        let mut clock = self
            .approvals
            .floor_and_read_session_clock(cluster, read)
            .await?;
        clock.receipts = receipt_trust(record, cluster);
        Ok(clock)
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

    /// Witness what a live session signed, keeping the receipt before answering. A resend
    /// of the same statement answers the kept receipt, also after the session, and never a
    /// new time. The session is checked live, unended and on this Server's floored clock
    /// in the same commit that keeps the receipt.
    pub async fn witness_session(
        &self,
        request: WitnessSessionRequest,
    ) -> Result<SessionWitnessed, Error> {
        let record = self.record();
        let refused = Error::WitnessRefused;
        let cluster = self
            .cluster_key(record.phase())
            .ok_or(refused(AuthorityRefusal::NoClusterIdentity))?;
        let roster = installation(&record, cluster).ok_or(Error::Unavailable(
            "Session witnessing before this Server is a Member",
        ))?;
        let records = self.owner().watch();
        let signed = request.signed;
        let witness = match &signed {
            SessionSigned::Rule(rule) => SessionWitness::of(rule),
            SessionSigned::Commit(commit) => SessionWitness::of(commit),
            SessionSigned::Bundle(bundle) => SessionWitness::of(bundle),
        }
        .ok_or(refused(AuthorityRefusal::Mismatch {
            field: ployz_core::authority::MismatchField::Session,
        }))?;
        let check = move |clock: &SessionClock| {
            let current = records.borrow().clone();
            let issuer = Issuer::of(&current, cluster)
                .filter(|issuer| issuer.installation == roster)
                .ok_or(AuthorityRefusal::NoClusterIdentity)?;
            let trusted = current.trusted_keys();
            let seen = match &signed {
                SessionSigned::Rule(rule) => session::witness(rule, &trusted, clock),
                SessionSigned::Commit(commit) => session::witness(commit, &trusted, clock),
                SessionSigned::Bundle(bundle) => session::witness(bundle, &trusted, clock),
            }?;
            if seen != witness {
                return Err(AuthorityRefusal::Mismatch {
                    field: ployz_core::authority::MismatchField::Session,
                });
            }
            issuer
                .issue(Receipted::Witness(witness), clock.now)
                .ok_or(AuthorityRefusal::NoClusterIdentity)
        };
        let (at, receipt) = self
            .approvals
            .witness_once(cluster, witness, Timestamp::now, check)
            .await?
            .map_err(refused)?;
        tracing::info!(grant = %witness.grant, "witnessed what a session signed");
        Ok(SessionWitnessed { at, receipt })
    }

    /// The kept receipt of each version asked that this Server admitted while its session
    /// was live, in order, and the Members it takes receipts from now.
    pub async fn admitted_versions(
        &self,
        request: AdmittedVersionsRequest,
    ) -> Result<VersionsAdmitted, Error> {
        let record = self.record();
        let trust = self
            .cluster_key(record.phase())
            .and_then(|cluster| receipt_trust(&record, cluster));
        let admitted = self
            .approvals
            .session_admissions(request.versions)
            .await?
            .into_iter()
            .map(|kept| kept.map(|(at, receipt)| SessionAdmitted { at, receipt }))
            .collect();
        Ok(VersionsAdmitted { admitted, trust })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::local_machine::rule_grant::tests::fixture;

    #[tokio::test]
    async fn a_server_without_its_own_assignment_cannot_issue_or_accept_receipts() {
        let fixture = fixture().await;
        let mut record = (*fixture.machine.record()).clone();
        let founder = record.machine().unwrap().clone();
        record.set_assignments_for_test(vec![founder]);
        assert!(Issuer::of(&record, fixture.cluster).is_some());
        assert_eq!(
            receipt_trust(&record, fixture.cluster)
                .unwrap()
                .issuers
                .len(),
            1
        );
        record.set_assignments_for_test(Vec::new());
        assert!(Issuer::of(&record, fixture.cluster).is_none());
        assert!(receipt_trust(&record, fixture.cluster).is_none());
    }
}
