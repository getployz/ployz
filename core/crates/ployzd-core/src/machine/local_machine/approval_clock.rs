use ployz_core::{
    SealingPublicKey,
    authority::{Timestamp, TrustedKeys},
};

use super::{Error, LocalMachine};

pub(super) struct ApprovalClock {
    pub(super) cluster: Option<SealingPublicKey>,
    pub(super) trusted: TrustedKeys,
    pub(super) now: Timestamp,
}

impl LocalMachine {
    pub(super) async fn approval_clock(&self) -> Result<ApprovalClock, Error> {
        self.clock_at(Timestamp::now).await
    }

    pub(super) async fn clock_at(
        &self,
        read: impl FnOnce() -> Timestamp + Send + 'static,
    ) -> Result<ApprovalClock, Error> {
        let record = self.record();
        Ok(ApprovalClock {
            cluster: self.cluster_key(record.phase()),
            trusted: record.trusted_keys(),
            now: self.approvals.observed_now(read).await?,
        })
    }
}
