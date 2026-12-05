//! A person's start of a stateful Service past a Server that can't answer, and Retire of a
//! Server such a start went past, as Ployz Cloud drives them. Each Server checks the
//! signature, the Service birth and the last Baton number itself.

use std::sync::Arc;

use ployz_core::{
    CopyMove, DockerVolumeName, MachineId, RpcError, ServiceName,
    authority::{ConfirmationStep, ConfirmationTerms, RetireStep, Signed},
};
use serde::Deserialize;
use ts_rs::TS;

use super::{PlacesQuery, Session};
use crate::failover::{ConfirmedStart, FailoverChoice, Retired};

/// What a failover's terms are drawn from: the Environment, the Mirror a person chose, the
/// Service it starts there, and the new Volume a restore staged for it.
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct FailoverTermsQuery {
    #[serde(default)]
    pub environment: ployz_store::EnvironmentRef,
    pub choice: FailoverChoice,
    pub service: ServiceName,
    pub staged: ployz_store::RestoreStaged,
}

/// The Server that handed a Service to one that went silent, and the Volumes it starts
/// on there.
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct StartAnywayQuery {
    pub server: MachineId,
    #[ts(type = "string[]")]
    pub volumes: Vec<DockerVolumeName>,
}

/// The terms a person signs to start `query`'s Service on its chosen Mirror, read over
/// `connections`. When a Deployment of the Environment in flight in `store` moves the
/// Service off the Server it goes past, the terms name the move's destination as a
/// Server that may be running it.
///
/// # Errors
/// Returns the Store's error, the connection's error when no Server can be reached, or
/// the chosen Server's.
pub async fn failover_terms_kept(
    connections: Vec<crate::context::Connection>,
    expect: Option<crate::connect::ClusterExpectation>,
    (store, organization): (Arc<ployz_store::ConfigStore>, ployz_store::OrganizationId),
    query: FailoverTermsQuery,
) -> Result<ConfirmationTerms, RpcError> {
    if query.staged.namespace != query.choice.birth.namespace {
        return Err(RpcError::invalid_argument(
            "The restore was staged in another environment than the mirror's service.",
        ));
    }
    let who = ployz_store::Actor {
        organization,
        principal: None,
    };
    let moves = in_flight_moves(&store, who, query.environment.clone()).await?;
    let session = super::connect_expecting(
        connections,
        Arc::new(crate::connect::SystemConnector::default()),
        expect,
    )
    .await?;
    let terms = match session.client() {
        Ok(client) => {
            session
                .until_closed(crate::failover::failover_terms(
                    &client,
                    &query.choice,
                    query.service,
                    (&query.staged.into, &query.staged.birth),
                    &moves,
                ))
                .await
        }
        Err(error) => Err(error),
    };
    session.close().await;
    terms
}

async fn in_flight_moves(
    store: &Arc<ployz_store::ConfigStore>,
    who: ployz_store::Actor,
    environment: ployz_store::EnvironmentRef,
) -> Result<Vec<CopyMove>, RpcError> {
    super::store_call(store, move |store| {
        let page = store.read(
            &who,
            &ployz_store::DeploymentsQuery {
                environment,
                limit: Some(1),
                cursor: None,
            },
        )?;
        let mut moves = Vec::new();
        for running in page.in_flight {
            let view = store.read(&who, &ployz_store::DeploymentQuery { id: running.id })?;
            moves.extend(view.preview.into_iter().flat_map(|preview| preview.moves));
        }
        Ok(moves)
    })
    .await
}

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

    /// The terms a person signs to start a Service again on the Server that handed it to
    /// one that went silent, on its own Volumes, read from that Server's record of the pass.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, the Server can't be
    /// asked, or it handed no Service on exactly these Volumes to another Server.
    pub async fn start_anyway_terms(
        &self,
        query: StartAnywayQuery,
    ) -> Result<ConfirmationTerms, RpcError> {
        let client = self.client()?;
        self.until_closed(crate::failover::start_anyway_terms(
            &client,
            query.server,
            &query.volumes,
        ))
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
