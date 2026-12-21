use ployz_core::{
    IngressHost, SealingPublicKey,
    authority::{LoginAccepted, LoginApproval, LoginFacts, Signed, Timestamp, TrustedKeys, login},
};

use super::{LocalMachine, approval_clock::ApprovalClock};
use crate::ingress::login::{Authority, CookieMac, Refused};

impl Authority for LocalMachine {
    fn trusted(&self) -> TrustedKeys {
        self.record().trusted_keys()
    }

    fn cluster(&self) -> Option<SealingPublicKey> {
        self.cluster_key(self.record().phase())
    }

    fn cookie_mac(&self) -> Option<CookieMac> {
        self.held_sealing_key(self.record().phase())
            .map(|key| key.login_cookie())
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
            .approval_clock()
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
