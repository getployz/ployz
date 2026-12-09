//! This Server as the login gate's authority.

use ployz_core::{
    IngressHost,
    authority::{LoginAccepted, LoginApproval, LoginFacts, Signed, Timestamp, TrustedKeys, login},
};

use super::LocalMachine;
use crate::ingress::login::{Authority, CookieMac, Refused};

impl Authority for LocalMachine {
    fn trusted(&self) -> TrustedKeys {
        self.record().trusted_keys()
    }

    fn cookie_mac(&self) -> Option<CookieMac> {
        self.held_sealing_key(self.record().phase())
            .map(|key| key.login_cookie())
    }

    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    /// As a removal's approval is checked: a session's sign-in on the session clock, any
    /// other on this Server's floored clock.
    async fn admit(
        &self,
        approval: &Signed<LoginApproval>,
        hostname: &IngressHost,
    ) -> Result<LoginAccepted, Refused> {
        let record = self.record();
        let cluster = self.cluster_key(record.phase());
        let (trusted, now) = match cluster {
            Some(cluster) if approval.carries_session() => {
                let clock = self
                    .approvals
                    .floor_and_read_session_clock(cluster, Timestamp::now)
                    .await
                    .map_err(|error| Refused::Clock(Box::new(error)))?;
                let now = clock.now;
                (record.trusted_keys().with_session_clock(clock), now)
            }
            _ => (
                record.trusted_keys(),
                self.approvals
                    .observed_now(Timestamp::now)
                    .await
                    .map_err(|error| Refused::Clock(Box::new(error)))?,
            ),
        };
        let facts = LoginFacts {
            trusted: &trusted,
            cluster,
            hostname,
            now,
        };
        Ok(login::verify(approval, &facts)?)
    }
}
