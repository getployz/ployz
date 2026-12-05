//! A person's start of a stateful Service past a Server that can't answer, and Retire of a
//! Server such a start went past, as Ployz Cloud drives them. Each Server checks the
//! signature, the Service birth and the last Baton number itself.

use ployz_core::{
    RpcError,
    authority::{ConfirmationStep, RetireStep, Signed},
};

use super::{PlacesQuery, Session};
use crate::failover::{ConfirmedStart, FailoverChoice, Retired};

impl Session {
    /// Each Server that could start `volume`'s Service from its Mirror, newest point first,
    /// with what a confirmation names for it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or the Cluster's Servers
    /// can't be listed.
    pub async fn failover_choices(
        &self,
        volume: PlacesQuery,
    ) -> Result<Vec<FailoverChoice>, RpcError> {
        let mut client = self.client()?;
        self.until_closed(crate::failover::choices(&mut client, &volume.docker_volume))
            .await
    }

    /// Hand a person's signed confirmation to the Server it names as its target, which
    /// takes the Baton past the Server it names and lands each Volume from its Mirror. A
    /// Deploy then starts the Service there.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `step` doesn't open,
    /// or the target refuses it.
    pub async fn confirm_start(
        &self,
        step: Signed<ConfirmationStep>,
    ) -> Result<ConfirmedStart, RpcError> {
        let client = self.client()?;
        self.until_closed(crate::failover::confirm(&client, step))
            .await
    }

    /// Hand a person's signed Retire to the Server it names, a Server a confirmation went
    /// past: whatever runs there on the Service's Volumes stops, and they stay read-only,
    /// Not in use.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `step` doesn't open, or
    /// the Server refuses.
    pub async fn retire(&self, step: Signed<RetireStep>) -> Result<Retired, RpcError> {
        let client = self.client()?;
        self.until_closed(crate::failover::retire(&client, step))
            .await
    }
}
