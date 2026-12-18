use ployz_core::{
    RpcError,
    authority::{RetireStep, Signed},
};

use super::Session;
use crate::failover::Retired;

impl Session {
    pub async fn retire(&self, step: Signed<RetireStep>) -> Result<Retired, RpcError> {
        let client = self.client()?;
        self.until_closed(crate::failover::retire(&client, step))
            .await
    }
}
