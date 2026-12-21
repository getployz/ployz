//! Clean a stray Namespace: delete exactly the Volumes a person was shown, under a Deploy
//! lease on each Server that holds one, so no Deploy changes the Namespace between the read
//! they said yes to and the deletes.

use std::collections::BTreeSet;
use std::time::Duration;

use ployz_core::{
    DeployOperation, DeployOutcome, DeploymentLogId, DockerVolumeId, ExecutionError, MachineId,
    Namespace, RpcError,
};
use tokio_util::sync::CancellationToken;

use crate::connect::Client;
use crate::deploy::lease::{Held, LeaseAsk, LeaseCalls, LeaseError, Leases};
use crate::deploy::pipeline::{CensusTail, DeployClientExt as _};
use crate::deploy::{Approvals, Approved, DeployPlan, VolumeFate, cleanup::fresh_run};

/// How long a Server keeps the clean's lease without a renewal.
const LEASE_TTL: Duration = Duration::from_secs(60);
/// How long the clean waits for a Deploy's lease on a Server.
const LEASE_PATIENCE: Duration = Duration::from_secs(90);

/// What removing a Namespace would do, read under the clean's leases.
#[derive(Default)]
pub(crate) struct Removal<P> {
    pub plan: P,
    /// The Volumes it deletes.
    pub volumes: BTreeSet<DockerVolumeId>,
    /// Whether it does anything else, such as remove a container.
    pub more: bool,
    /// Why it deletes no Volume, when the read was incomplete.
    pub refused: Option<String>,
}

pub(crate) trait CleanCalls: LeaseCalls {
    type Plan;
    async fn plan(&mut self, namespace: &Namespace) -> Result<Removal<Self::Plan>, RpcError>;
    async fn confirm(
        &self,
        plan: Self::Plan,
        approvals: Approvals,
        run: DeploymentLogId,
        cancellation: &CancellationToken,
    ) -> DeployOutcome<ExecutionError>;
}

#[derive(Debug, thiserror::Error)]
pub enum CleanError {
    #[error(transparent)]
    Lease(#[from] LeaseError),
    #[error("A Server that holds one of its Volumes didn't answer.")]
    Unreached { machines: BTreeSet<MachineId> },
    #[error("It changed since you said yes.")]
    Changed,
    #[error("{0}")]
    Incomplete(String),
    #[error(transparent)]
    Read(RpcError),
}

/// Delete `shown`, the Volumes of `namespace` a person said yes to, and nothing else.
///
/// # Errors
///
/// [`CleanError::Changed`] when, under the leases, removing `namespace` would delete other
/// Volumes or do anything else; nothing changes then.
pub async fn clean(
    client: &mut Client,
    namespace: &Namespace,
    shown: &BTreeSet<DockerVolumeId>,
    cancellation: &CancellationToken,
) -> Result<Cleaned, CleanError> {
    run(&mut Live { client }, namespace, shown, cancellation).await
}

pub(crate) async fn run<C: CleanCalls>(
    calls: &mut C,
    namespace: &Namespace,
    shown: &BTreeSet<DockerVolumeId>,
    cancellation: &CancellationToken,
) -> Result<Cleaned, CleanError> {
    let run = fresh_run();
    let ask = LeaseAsk {
        environment: namespace.clone(),
        holder_run: run.clone(),
        ttl: LEASE_TTL,
        patience: LEASE_PATIENCE,
    };
    let holders: BTreeSet<MachineId> = shown.iter().map(|volume| volume.machine_id).collect();
    let mut leases = Leases::acquire(calls, &ask, &holders).await?;
    if !leases.unreached().is_empty() {
        let machines = leases.unreached().clone();
        leases.release(calls).await;
        return Err(CleanError::Unreached { machines });
    }
    let removal = match calls.plan(namespace).await {
        Ok(removal) => removal,
        Err(error) => {
            leases.release(calls).await;
            return Err(CleanError::Read(error));
        }
    };
    let refused = match removal.refused {
        Some(reason) => Some(CleanError::Incomplete(reason)),
        None if removal.more || removal.volumes != *shown => Some(CleanError::Changed),
        None => None,
    };
    if let Some(refused) = refused {
        leases.release(calls).await;
        return Err(refused);
    }
    leases.renew(calls).await;
    let held = (holders.iter())
        .filter_map(|machine| Some((*machine, leases.lease(machine)?)))
        .collect();
    let approvals = Approvals::default().leased(held);
    let outcome = {
        let calls: &C = calls;
        let confirm = calls.confirm(removal.plan, approvals, run, cancellation);
        tokio::pin!(confirm);
        let mut renewals = tokio::time::interval(LEASE_TTL / 3);
        renewals.tick().await;
        loop {
            tokio::select! {
                outcome = &mut confirm => break outcome,
                _ = renewals.tick() => leases.renew(calls).await,
            }
        }
    };
    let partial = (leases.release(calls).await.into_iter())
        .filter(|(_, held)| *held == Held::Partial)
        .map(|(machine, _)| machine)
        .collect();
    Ok(Cleaned {
        removed: removed(&outcome),
        outcome,
        partial,
    })
}

/// What a clean did.
#[derive(Debug)]
pub struct Cleaned {
    pub outcome: DeployOutcome<ExecutionError>,
    /// The Volumes it deleted, now in their Server's Trash.
    pub removed: Vec<DockerVolumeId>,
    /// Servers where another run's steps may have run inside this one: its lease lapsed or
    /// passed on before the release.
    pub partial: BTreeSet<MachineId>,
}

fn removed(outcome: &DeployOutcome<ExecutionError>) -> Vec<DockerVolumeId> {
    let (DeployOutcome::Success { completed, .. }
    | DeployOutcome::Failed { completed, .. }
    | DeployOutcome::Interrupted { completed, .. }) = outcome;
    (completed.iter())
        .filter_map(|operation| {
            let DeployOperation::RemoveVolume { id } = operation else {
                return None;
            };
            Some(id.id.clone())
        })
        .collect()
}

struct Live<'client> {
    client: &'client mut Client,
}

impl LeaseCalls for Live<'_> {
    async fn acquire(
        &self,
        machine: MachineId,
        request: ployz_core::AcquireDeployLeaseRequest,
    ) -> Result<ployz_core::DeployLeaseAcquired, RpcError> {
        self.client.acquire(machine, request).await
    }

    async fn renew(
        &self,
        machine: MachineId,
        lease_id: ployz_core::DeployLeaseId,
    ) -> Result<ployz_core::DeployLeaseRenewed, RpcError> {
        self.client.renew(machine, lease_id).await
    }

    async fn release(
        &self,
        machine: MachineId,
        lease_id: ployz_core::DeployLeaseId,
    ) -> Result<ployz_core::DeployLeaseReleased, RpcError> {
        self.client.release(machine, lease_id).await
    }
}

impl CleanCalls for Live<'_> {
    type Plan = DeployPlan;

    async fn plan(&mut self, namespace: &Namespace) -> Result<Removal<DeployPlan>, RpcError> {
        let plan = self
            .client
            .preview_namespace_removal(namespace, VolumeFate::Destroy)
            .await
            .map_err(RpcError::from)?;
        let mut volumes = BTreeSet::new();
        let mut more = false;
        for row in &plan.preview().operations {
            if let DeployOperation::RemoveVolume { id } = &row.operation {
                volumes.insert(id.id.clone());
            } else {
                more = true;
            }
        }
        let refused = plan
            .preview()
            .prune_refusal
            .map(|reason| reason.to_string());
        Ok(Removal {
            plan,
            volumes,
            more,
            refused,
        })
    }

    async fn confirm(
        &self,
        plan: DeployPlan,
        approvals: Approvals,
        run: DeploymentLogId,
        cancellation: &CancellationToken,
    ) -> DeployOutcome<ExecutionError> {
        Approved::new(self.client.clone(), approvals)
            .confirm(
                &plan,
                Some(run),
                cancellation,
                None,
                None,
                CensusTail::default(),
            )
            .await
    }
}

#[cfg(test)]
#[path = "namespace_clean_tests.rs"]
mod tests;
