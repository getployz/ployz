//! Deploy a [`Patch`] from this client: land it on what the Servers run, pin its tags, sign
//! each changed Service's version with this client's key, and roll it out under a Deploy
//! lease on every Server it touches. Running it again after it stopped partway finishes the
//! same rollout: [`overlay`] reads what the first run already did as done.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ployz_core::authority::deploy::content_addressed;
use ployz_core::authority::{
    CanonicalError, PayloadDigest, ServiceVersion, Signed, Signer, SignerKey, Timestamp,
};
use ployz_core::patch::{Base, Conflict, Overlay, Patch, Target, overlay};
use ployz_core::{
    AcquireDeployLeaseRequest, DeployEvent, DeployIntent, DeployLeaseAcquired, DeployLeaseId,
    DeployLeaseReleased, DeployLeaseRenewed, DeployOutcome, DeploymentLogId, DockerVolumeName,
    EnvironmentValues, ExecutionError, MachineId, MachineObservation, Namespace, Operator,
    PlanOptions, RpcError, SealingPublicKey, ServiceContainer,
};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::connect::Client;
use crate::deploy::lease::{Held, LeaseAsk, LeaseCalls, LeaseError, Leases};
use crate::deploy::pipeline::CensusTail;
use crate::deploy::{Approvals, Approved, DeployError, DeployPlan, RuleProofs, cleanup::fresh_run};
use crate::image::{PinError, pin_public};

/// How long a Server keeps this run's lease without a renewal: past a re-plan's read of
/// every Server and its registry lookups, which renew nothing.
const LEASE_TTL: Duration = Duration::from_secs(60);
/// How long the run waits for another run's lease on a Server.
const LEASE_PATIENCE: Duration = Duration::from_secs(90);
/// How many times the run plans again under bigger leases when what it touches grows
/// while it takes them. Every lease it takes is followed by a plan.
const REPLANS: usize = 2;

#[derive(Debug, Error)]
pub enum PatchDeployError {
    #[error("The Patch conflicts with what the Servers run.")]
    Conflicts(Vec<Conflict>),
    #[error("Couldn't read what the Servers run.")]
    Read(#[source] RpcError),
    #[error("The Server this client entered by holds no Sealing Key, which a version signs for.")]
    NoCluster,
    #[error(transparent)]
    Pin(#[from] PinError),
    #[error("A Service's spec has no form to sign.")]
    Sign(#[source] CanonicalError),
    /// A Patch's Deploy never makes a Managed Volume's first copy, which needs a lease on
    /// every Server that could hold it.
    #[error("This Patch would make new Managed Volumes; add each one to a Server first.")]
    Births { volumes: Vec<DockerVolumeName> },
    #[error(transparent)]
    Plan(#[from] DeployError),
    #[error(transparent)]
    Lease(#[from] LeaseError),
    #[error("The Servers this Deploy touches kept changing while it took their leases.")]
    Unsettled,
}

/// What a Patch's Deploy did.
#[derive(Debug)]
pub struct Deployed {
    pub overlay: Overlay,
    pub outcome: DeployOutcome<ExecutionError>,
    /// Whether this run held each Server's lease from its grant to its release. A Server
    /// held [`Held::Partial`] may have taken another run's steps meanwhile.
    pub held: BTreeMap<MachineId, Held>,
    /// Servers the plan touched that didn't answer the lease request.
    pub unreached: BTreeSet<MachineId>,
}

/// What the Servers run in `namespace`, and the Servers asked.
///
/// # Errors
/// Returns when the Servers can't be listed.
pub async fn read(
    client: &mut Client,
    namespace: &Namespace,
) -> Result<(Base, Vec<MachineObservation>), RpcError> {
    let machines = client.machines().await.map_err(crate::connect::rpc_error)?;
    let live = client
        .live_services_from(&machines, EnvironmentValues::Included)
        .await
        .map_err(crate::connect::rpc_error)?;
    let complete = live.containers.failures.is_empty() && live.containers.omissions.is_empty();
    let services = live.services();
    let specs = (services.iter())
        .filter(|service| service.identity.namespace == *namespace)
        .flat_map(|service| {
            // A copy that stopped for good keeps the spec it ran; the running ones say
            // what the Service is now, unless none runs.
            let running: Vec<&ServiceContainer> = (service.containers.iter())
                .filter(|copy| crate::deploy::is_active_runtime(&copy.as_observation().runtime))
                .collect();
            let copies = if running.is_empty() {
                service.containers.iter().collect()
            } else {
                running
            };
            copies
                .into_iter()
                .map(|copy| &copy.as_observation().resolved_spec)
        });
    Ok((Base::of(specs, complete), machines))
}

/// What a Patch's Deploy asks of the Cluster, one call per step.
pub(crate) trait Fleet: LeaseCalls {
    type Plan;
    async fn cluster(&mut self) -> Result<SealingPublicKey, PatchDeployError>;
    async fn read(&mut self, namespace: &Namespace) -> Result<Base, RpcError>;
    async fn pin(&self, image: &str) -> Result<String, PinError>;
    async fn plan(&mut self, intent: &DeployIntent) -> Result<Planned<Self::Plan>, DeployError>;
    async fn confirm(
        &self,
        plan: Self::Plan,
        approvals: Approvals,
        run: DeploymentLogId,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> DeployOutcome<ExecutionError>;
}

/// A plan, with the Servers its steps go to and the Managed Volumes it would start.
pub(crate) struct Planned<P> {
    pub plan: P,
    pub touched: BTreeSet<MachineId>,
    pub births: Vec<DockerVolumeName>,
}

/// The Cluster as this client reaches it.
struct Live<'client> {
    client: &'client mut Client,
    machines: Vec<MachineObservation>,
}

impl LeaseCalls for Live<'_> {
    async fn acquire(
        &self,
        machine: MachineId,
        request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, RpcError> {
        self.client.acquire(machine, request).await
    }

    async fn renew(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseRenewed, RpcError> {
        self.client.renew(machine, lease_id).await
    }

    async fn release(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseReleased, RpcError> {
        self.client.release(machine, lease_id).await
    }
}

impl Fleet for Live<'_> {
    type Plan = (DeployPlan, CensusTail);

    async fn cluster(&mut self) -> Result<SealingPublicKey, PatchDeployError> {
        self.client
            .confirm_entry()
            .await
            .map_err(|error| PatchDeployError::Read(crate::connect::rpc_error(error)))?
            .and_then(ployz_core::Sealing::held_key)
            .ok_or(PatchDeployError::NoCluster)
    }

    async fn read(&mut self, namespace: &Namespace) -> Result<Base, RpcError> {
        let (base, machines) = read(self.client, namespace).await?;
        self.machines = machines;
        Ok(base)
    }

    async fn pin(&self, image: &str) -> Result<String, PinError> {
        Ok(pin_public(image).await?.as_str().to_owned())
    }

    async fn plan(&mut self, intent: &DeployIntent) -> Result<Planned<Self::Plan>, DeployError> {
        let machines = self.machines.clone();
        let (plan, census) =
            crate::deploy::pipeline::plan_namespace(self.client, intent, machines).await?;
        Ok(planned(plan, census))
    }

    async fn confirm(
        &self,
        (plan, census): Self::Plan,
        approvals: Approvals,
        run: DeploymentLogId,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> DeployOutcome<ExecutionError> {
        Approved::new(self.client.clone(), approvals)
            .confirm(&plan, Some(run), cancellation, progress, None, census)
            .await
    }
}

/// What a run must lease for `plan`: every Server it sends a change to, not only those its
/// operations run on.
fn planned(plan: DeployPlan, census: CensusTail) -> Planned<(DeployPlan, CensusTail)> {
    let births = (plan.preview().volumes_to_create.iter())
        .filter(|volume| volume.first_copy.is_some())
        .map(|volume| volume.name.clone())
        .collect();
    Planned {
        touched: plan.servers(),
        births,
        plan: (plan, census),
    }
}

/// Deploy `patch`, signing each changed Service's version with `signer`. `None` when its
/// plan changes nothing on any Server, as when an earlier run of it already finished.
///
/// # Errors
/// [`PatchDeployError::Conflicts`] before anything changes when the Patch no longer lands,
/// and the read, pin, plan and lease failures, each before any Server changed.
pub async fn deploy(
    client: &mut Client,
    patch: &Patch,
    signer: &Signer,
    cancellation: &CancellationToken,
    progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
) -> Result<Option<Deployed>, PatchDeployError> {
    let mut live = Live {
        client,
        machines: Vec::new(),
    };
    run(&mut live, patch, signer, cancellation, progress).await
}

pub(crate) async fn run<F: Fleet>(
    fleet: &mut F,
    patch: &Patch,
    signer: &Signer,
    cancellation: &CancellationToken,
    progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
) -> Result<Option<Deployed>, PatchDeployError> {
    let namespace = patch.namespace();
    let cluster = fleet.cluster().await?;
    let run = fresh_run();
    let ask = LeaseAsk {
        environment: namespace.clone(),
        holder_run: run.clone(),
        ttl: LEASE_TTL,
        patience: LEASE_PATIENCE,
    };
    let mut leases: Option<Leases> = None;
    let mut leased = BTreeSet::new();
    let mut replans = 0;
    let (overlay, planned) = loop {
        let (overlay, planned) = match plan(fleet, patch).await {
            Ok(Some(planned)) => planned,
            Ok(None) => {
                release(fleet, leases).await;
                return Ok(None);
            }
            Err(error) => {
                release(fleet, leases).await;
                return Err(error);
            }
        };
        if planned.touched.is_subset(&leased) {
            break (overlay, planned);
        }
        release(fleet, leases.take()).await;
        if replans == REPLANS {
            return Err(PatchDeployError::Unsettled);
        }
        replans += 1;
        leased.extend(planned.touched);
        leases = Some(Leases::acquire(fleet, &ask, &leased).await?);
    };
    let mut leases = leases.unwrap_or_else(|| Leases::none(namespace.clone()));
    if planned.touched.is_empty() {
        leases.release(fleet).await;
        return Ok(None);
    }
    leases.renew(fleet).await;
    let versions = match versions(signer, cluster, namespace, &overlay.targets) {
        Ok(versions) => versions,
        Err(error) => {
            leases.release(fleet).await;
            return Err(PatchDeployError::Sign(error));
        }
    };
    let held: BTreeMap<MachineId, _> = (leased.iter())
        .filter_map(|machine| Some((*machine, leases.lease(machine)?)))
        .collect();
    let approvals = Approvals::signed(versions, RuleProofs::default()).leased(held);
    let fleet: &F = fleet;
    let confirm = fleet.confirm(planned.plan, approvals, run, cancellation, progress);
    tokio::pin!(confirm);
    let mut renewals = tokio::time::interval(LEASE_TTL / 3);
    renewals.tick().await;
    let outcome = loop {
        tokio::select! {
            outcome = &mut confirm => break outcome,
            _ = renewals.tick() => leases.renew(fleet).await,
        }
    };
    let unreached = leases.unreached().clone();
    Ok(Some(Deployed {
        overlay,
        outcome,
        held: leases.release(fleet).await,
        unreached,
    }))
}

/// Land `patch` on what the Servers run now, pin its tags, and plan its Deploy. `None`
/// when the Patch names nothing to deploy.
async fn plan<F: Fleet>(
    fleet: &mut F,
    patch: &Patch,
) -> Result<Option<(Overlay, Planned<F::Plan>)>, PatchDeployError> {
    let namespace = patch.namespace();
    let base = fleet
        .read(namespace)
        .await
        .map_err(PatchDeployError::Read)?;
    let mut overlay = overlay(patch, &base);
    if !overlay.conflicts.is_empty() {
        return Err(PatchDeployError::Conflicts(overlay.conflicts));
    }
    for target in &mut overlay.targets {
        let image = &target.spec.container.image;
        if !content_addressed(image) && !ployz_core::is_built_image(image) {
            target.spec.container.image = fleet.pin(image).await?;
        }
    }
    let options = PlanOptions {
        operator: Operator::Cli,
        placement_seed: uuid::Uuid::new_v4().as_u64_pair().0,
        ..PlanOptions::default()
    };
    let intent = match overlay.intent(&base, namespace.clone(), options) {
        Ok(Some(intent)) => intent,
        Ok(None) => return Ok(None),
        Err(conflicts) => return Err(PatchDeployError::Conflicts(conflicts.to_vec())),
    };
    let planned = fleet.plan(&intent).await?;
    if !planned.births.is_empty() {
        return Err(PatchDeployError::Births {
            volumes: planned.births,
        });
    }
    Ok(Some((overlay, planned)))
}

/// One version per target, signed by `signer`: a person's full-access key, whose version
/// needs no parent.
fn versions(
    signer: &Signer,
    cluster: SealingPublicKey,
    namespace: &Namespace,
    targets: &[Target],
) -> Result<Vec<Signed<ServiceVersion>>, CanonicalError> {
    let signed_at = Timestamp::now();
    targets
        .iter()
        .map(|target| {
            let body = ServiceVersion {
                cluster,
                namespace: namespace.clone(),
                service: target.spec.name.clone(),
                digest: PayloadDigest::of(&target.spec, namespace)?,
                signed_at,
                signer: SignerKey::from(signer.public()),
                proposal: None,
                forget_older: false,
                parent: None,
                from: None,
            };
            Signed::sign(&body, signer)
        })
        .collect()
}

async fn release(fleet: &impl LeaseCalls, leases: Option<Leases>) {
    if let Some(leases) = leases {
        leases.release(fleet).await;
    }
}

#[cfg(test)]
#[path = "patch_tests.rs"]
mod tests;
