use std::sync::Arc;

use ployz_core::{
    CopyMove, DockerVolumeName, MachineId, RpcError, ServiceName,
    authority::{ConfirmationStep, ConfirmationTerms, RetireStep, Signed},
};
use serde::Deserialize;
use ts_rs::TS;

use super::{PlacesQuery, Session};
use crate::failover::{ConfirmedStart, FailoverChoice, Retired};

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

pub async fn failover_terms_kept(
    connections: Vec<crate::context::Connection>,
    expect: Option<crate::connect::ClusterExpectation>,
    (store, organization): (Arc<ployz_store::ConfigStore>, ployz_store::OrganizationId),
    query: FailoverTermsQuery,
) -> Result<ConfirmationTerms, RpcError> {
    let who = ployz_store::Actor {
        organization,
        principal: None,
    };
    let staged = staged_restore(&store, who.clone(), &query).await?;
    let moves = in_flight_moves(&store, who, query.environment.clone()).await?;
    let session = super::connect_expecting(
        connections,
        Arc::new(crate::connect::SystemConnector::default()),
        expect,
    )
    .await?;
    let terms = match session.client() {
        Ok(mut client) => {
            session
                .until_closed(async {
                    let live = crate::failover::choices(&mut client, &staged.source).await?;
                    let choice = still_staged(live, &query.choice, staged.at)?;
                    crate::failover::failover_terms(
                        &client,
                        &choice,
                        staged.service,
                        (&staged.into, &staged.birth),
                        &moves,
                    )
                    .await
                })
                .await
        }
        Err(error) => Err(error),
    };
    session.close().await;
    terms
}

fn still_staged(
    live: Vec<FailoverChoice>,
    asked: &FailoverChoice,
    at: u64,
) -> Result<FailoverChoice, RpcError> {
    live.into_iter()
        .find(|choice| {
            choice.server == asked.server
                && choice.slot == asked.slot
                && choice.point == asked.point
                && choice.taken_at.as_millis() / 1000 == at
        })
        .ok_or_else(|| {
            RpcError::new(
                ployz_core::RpcErrorCode::Conflict,
                "That Mirror moved past the point this failover staged. Fail over again.",
            )
        })
}

struct Staged {
    at: u64,
    source: DockerVolumeName,
    into: DockerVolumeName,
    birth: ployz_core::VolumeBirth,
    service: ServiceName,
}

async fn staged_restore(
    store: &Arc<ployz_store::ConfigStore>,
    who: ployz_store::Actor,
    query: &FailoverTermsQuery,
) -> Result<Staged, RpcError> {
    let environment = query.environment.clone();
    let listed = super::store_call(store, move |store| {
        store.read(&who, &ployz_store::VolumesQuery { environment })
    })
    .await?;
    let not_staged = || {
        RpcError::invalid_argument(
            "The restore this failover lands in isn't staged in this environment. Fail over again.",
        )
    };
    let listing = listed
        .volumes
        .iter()
        .find(|listing| listing.volume.id == query.staged.volume.id)
        .ok_or_else(not_staged)?;
    let restore = listing
        .restore
        .as_ref()
        .filter(|restore| restore.state == ployz_store::RestoreState::Pending && !restore.moved)
        .ok_or_else(not_staged)?;
    let (Some(source), Some(into), Some(birth)) = (
        restore.source.clone(),
        restore.into.clone(),
        restore.birth.clone(),
    ) else {
        return Err(not_staged());
    };
    let mut services = listing.mounts.iter().map(|mount| &mount.service);
    let service = match (services.next(), services.next()) {
        (Some(service), None) => service.clone(),
        _ => {
            return Err(RpcError::new(
                ployz_core::RpcErrorCode::Conflict,
                "Exactly one service must mount the restored volume to fail over.",
            ));
        }
    };
    crate::failover::one_governed_volume(&listed.volumes, &service)?;
    Ok(Staged {
        at: restore.at,
        source,
        into,
        birth,
        service,
    })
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
                service: None,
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
    pub async fn failover_choices(
        &self,
        volume: PlacesQuery,
    ) -> Result<Vec<FailoverChoice>, RpcError> {
        let mut client = self.client()?;
        self.until_closed(crate::failover::choices(&mut client, &volume.docker_volume))
            .await
    }

    pub async fn confirm_start(
        &self,
        step: Signed<ConfirmationStep>,
    ) -> Result<ConfirmedStart, RpcError> {
        let client = self.client()?;
        self.until_closed(crate::failover::confirm(&client, step))
            .await
    }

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

    pub async fn retire(&self, step: Signed<RetireStep>) -> Result<Retired, RpcError> {
        let client = self.client()?;
        self.until_closed(crate::failover::retire(&client, step))
            .await
    }
}

#[cfg(test)]
#[path = "failover_tests.rs"]
mod tests;
