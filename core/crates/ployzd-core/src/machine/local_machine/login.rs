use ployz_core::{
    IngressHost,
    authority::{LoginAccepted, LoginApproval, LoginFacts, Signed, Timestamp, TrustedKeys, login},
};

use super::{LocalMachine, session_end::ApprovalClock};
use crate::ingress::login::{Authority, CookieMac, PassMac, Refused};

impl Authority for LocalMachine {
    fn trusted(&self) -> TrustedKeys {
        self.record().trusted_keys()
    }

    fn cookie_mac(&self) -> Option<CookieMac> {
        self.held_sealing_key(self.record().phase())
            .map(|key| key.login_cookie())
    }

    fn uptime_mac(&self) -> Option<PassMac> {
        self.held_sealing_key(self.record().phase())
            .map(|key| key.uptime_pass())
    }

    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    async fn admit(
        &self,
        approval: &Signed<LoginApproval>,
        hostname: &IngressHost,
    ) -> Result<LoginAccepted, Refused> {
        let ApprovalClock {
            cluster,
            trusted,
            now,
            ..
        } = self
            .approval_clock(approval)
            .await
            .map_err(|error| Refused::Clock(Box::new(error)))?;
        let facts = LoginFacts {
            trusted: &trusted,
            cluster,
            hostname,
            now,
        };
        Ok(login::verify(approval, &facts)?)
    }
}
