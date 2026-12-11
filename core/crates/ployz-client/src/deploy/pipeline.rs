//! The Deploy pipeline: snapshot → preview → confirm.
//!
//! A Deploy Snapshot is gathered, a Deploy Preview is calculated, and
//! `confirm` executes the privately admitted plan to a Deploy Outcome. This module does not
//! print, read stdin, or exit the process.

use crate::cluster::Call;
use crate::cluster::ClientExt as _;
use ployz_core::error_chain;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use ployz_core::{
    DataLossConfirmation, DeploymentLogId, IngressHost, MachineId, MachineObservation, Namespace,
    ObservedDataLoss, PortPublication, RpcError, UnconfirmedDataLoss,
};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::{
    build::BuiltService,
    connect::{Client, ConnectError},
    dns::{IngressDnsWarning, resolve_ingress_dns_warnings_for_ports},
    image::PushError,
};

use super::{
    Approvals, Approved, DeployEvent, DeployIntent, DeployOutcome, DeployPlan, DeployPreview,
    DeploySnapshot, DeployWarning, ExecutionError, PlanError, plan_deploy, planning,
};

/// Snapshot or planning failure before a Deploy executes.
///
/// Execution failure is a [`DeployOutcome::Failed`], not this error.
#[derive(Debug, Error)]
pub enum DeployError {
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    Plan(#[from] PlanError),
    #[error(transparent)]
    Namespace(#[from] crate::namespace::NamespaceError),
}

#[expect(
    async_fn_in_trait,
    reason = "extension trait on ployz_connect::cluster::Client"
)]
pub trait DeployClientExt {
    async fn preview(&mut self, intent: DeployIntent) -> Result<DeployPlan, DeployError>;

    async fn plan_ingress_repairs(
        &mut self,
        asked: &[MachineId],
    ) -> Result<super::IngressRepairs, DeployError>;

    async fn preview_namespace_removal(
        &mut self,
        namespace: &Namespace,
        volumes: super::VolumeFate,
    ) -> Result<DeployPlan, DeployError>;

    async fn data_loss_if_namespace_destroyed(
        &mut self,
        namespace: &Namespace,
        volumes: super::VolumeFate,
    ) -> Result<ObservedDataLoss, RpcError>;

    async fn destroy_namespace(
        &mut self,
        namespace: &Namespace,
        confirm_data_loss: &DataLossConfirmation,
        volumes: super::VolumeFate,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> Result<DeployOutcome<ExecutionError>, RpcError>;

    async fn confirm(
        &self,
        preview: &DeployPlan,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> DeployOutcome<ExecutionError>;

    async fn run(
        &mut self,
        intent: DeployIntent,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> Result<DeployOutcome<ExecutionError>, DeployError>;
}

#[expect(async_fn_in_trait, reason = "internal workspace trait")]
pub trait DeployClientInternalExt {
    async fn plan(&mut self, intent: DeployIntent)
    -> Result<(DeployPlan, CensusTail), DeployError>;

    async fn stored_ingress_with_live_suspects(
        &self,
        machines: Vec<MachineObservation>,
        asked: &[MachineId],
    ) -> Result<DeploySnapshot, DeployError>;

    async fn prepare_namespace_destroy(
        &mut self,
        namespace: &Namespace,
        confirm_data_loss: &DataLossConfirmation,
        volumes: super::VolumeFate,
    ) -> Result<DeployPlan, RpcError>;
}

impl DeployClientExt for Client {
    /// Calculate a Deploy Preview for a Deploy Intent without executing it.
    ///
    /// Gathers the observer-relative snapshot and reserved domain, calls
    /// [`plan_deploy`], then performs public-DNS warning I/O. Confirming
    /// executes these operations; it does not re-plan.
    ///
    /// # Errors
    ///
    /// Returns when snapshot gathering or planning fails.
    async fn preview(&mut self, intent: DeployIntent) -> Result<DeployPlan, DeployError> {
        Ok(self.plan(intent).await?.0)
    }

    /// Plan bringing back the Ingress Proxy, one confirmable plan per Server, with the
    /// system Containers it was planned from. See [`planning::plan_ingress_repairs`].
    ///
    /// # Errors
    ///
    /// Returns when snapshot gathering fails.
    async fn plan_ingress_repairs(
        &mut self,
        asked: &[MachineId],
    ) -> Result<super::IngressRepairs, DeployError> {
        let machines = self.machines().await?;
        let read_through = self.entry_machine();
        let snapshot = self
            .stored_ingress_with_live_suspects(machines, asked)
            .await?;
        let repairs = planning::plan_ingress_repairs(&snapshot);
        let system = snapshot
            .containers
            .into_iter()
            .filter(|container| container.namespace == Namespace::system())
            .collect();
        if !repairs
            .iter()
            .any(|repair| matches!(repair.action, super::SlotAction::Unchecked(_)))
        {
            return Ok(super::IngressRepairs { repairs, system });
        }
        // A Server left unchecked may have begun leaving after the read above. Read
        // again, once, through the same entry Machine: another one's view may not hold
        // a Server yet that never left. A failed read, or one through another entry,
        // keeps the repairs as planned.
        let reread = self.machines().await.ok();
        let same_entry = read_through.is_some() && self.entry_machine() == read_through;
        Ok(super::IngressRepairs {
            repairs: planning::without_departed(repairs, reread.as_deref().filter(|_| same_entry)),
            system,
        })
    }

    /// Calculate a Namespace-removal preview. Confirming executes these operations.
    ///
    /// Reserved names reuse [`crate::namespace::refuse_reserved`]. Incomplete
    /// snapshots reuse [`DeployIntent::prune_refusal`].
    ///
    /// # Errors
    ///
    /// Returns when the Namespace is reserved or snapshot gathering or planning fails.
    async fn preview_namespace_removal(
        &mut self,
        namespace: &Namespace,
        volumes: super::VolumeFate,
    ) -> Result<DeployPlan, DeployError> {
        crate::namespace::refuse_reserved(namespace)?;
        let machines = self.machines().await?;
        let snapshot = self.deploy_snapshot(machines).await?;
        let plan = planning::prepare_namespace_removal(namespace, &snapshot, volumes)?;
        Ok(plan)
    }

    /// Live Observation of Data Loss that destroying `namespace` would cause.
    ///
    /// [`super::VolumeFate::Preserve`] yields an empty list. Mutates nothing.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the Namespace is reserved, snapshot
    /// gathering fails, or destroying volumes is requested against a known
    /// incomplete snapshot.
    async fn data_loss_if_namespace_destroyed(
        &mut self,
        namespace: &Namespace,
        volumes: super::VolumeFate,
    ) -> Result<ObservedDataLoss, RpcError> {
        let preview = self.preview_namespace_removal(namespace, volumes).await?;
        require_namespace_present(&preview)?;
        observed_destroy_loss(&preview, volumes)
    }

    /// Re-read Data Loss, refuse when uncovered, then plan and execute removal.
    ///
    /// Confirmation is checked with [`ObservedDataLoss::require`]. Confirmed
    /// identities that disappeared are ignored. Executes the execute-time
    /// plan; it does not replay an earlier preview.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the Namespace is reserved or not
    /// visible, the snapshot is incomplete, or the confirmation does not cover
    /// the fresh Data Loss. Execution failure is a [`DeployOutcome::Failed`].
    async fn destroy_namespace(
        &mut self,
        namespace: &Namespace,
        confirm_data_loss: &DataLossConfirmation,
        volumes: super::VolumeFate,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> Result<DeployOutcome<ExecutionError>, RpcError> {
        let preview = self
            .prepare_namespace_destroy(namespace, confirm_data_loss, volumes)
            .await?;
        Ok(self.confirm(&preview, cancellation, progress).await)
    }

    /// Execute-time re-read and plan. Confirming runs these operations.
    ///
    /// # Errors
    ///
    /// Execute this admitted Deploy Plan. Does not re-plan.
    ///
    /// Progress events are sent on `progress` when provided. The first event is
    /// every row `pending` before any Machine RPC. Execution failure is a
    /// [`DeployOutcome::Failed`], not this error.
    async fn confirm(
        &self,
        preview: &DeployPlan,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> DeployOutcome<ExecutionError> {
        Approved::new(self.clone(), Approvals::default())
            .confirm(
                preview,
                None,
                cancellation,
                progress,
                None,
                CensusTail::default(),
            )
            .await
    }

    /// Preview, auto-confirm, and return the Deploy Outcome.
    ///
    /// # Errors
    ///
    /// Returns when snapshot gathering or planning fails
    /// before execution starts.
    async fn run(
        &mut self,
        intent: DeployIntent,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> Result<DeployOutcome<ExecutionError>, DeployError> {
        let (preview, census) = self.plan(intent).await?;
        Ok(Approved::new(self.clone(), Approvals::default())
            .confirm(&preview, None, cancellation, progress, None, census)
            .await)
    }
}

impl DeployClientInternalExt for Client {
    async fn plan(
        &mut self,
        intent: DeployIntent,
    ) -> Result<(DeployPlan, CensusTail), DeployError> {
        let machines = Box::pin(self.machines()).await?;
        Box::pin(plan_gathered(self, machines, &intent)).await
    }

    async fn stored_ingress_with_live_suspects(
        &self,
        machines: Vec<MachineObservation>,
        asked: &[MachineId],
    ) -> Result<DeploySnapshot, DeployError> {
        let stored = tokio::time::timeout(crate::connect::target_read_timeout(), async {
            self.runtime_rows().await
        })
        .await
        .map_err(|_| {
            RpcError::unavailable("the entry's store didn't answer in time").timed_out_call()
        });
        let view = match stored {
            Ok(Ok(view)) => view,
            Ok(Err(error)) if error.code == ployz_core::RpcErrorCode::Unsupported => {
                return Ok(self.deploy_snapshot(machines).await?);
            }
            Ok(Err(error)) | Err(error) => return Err(ConnectError::Remote(error).into()),
        };
        let mut snapshot = DeploySnapshot {
            containers: view
                .containers()
                .filter(|container| container.namespace == Namespace::system())
                .cloned()
                .collect(),
            machines,
            ..DeploySnapshot::default()
        };
        let suspects: BTreeSet<MachineId> = planning::plan_ingress_repairs(&snapshot)
            .into_iter()
            .map(|repair| repair.machine_id)
            .chain(asked.iter().copied())
            .collect();
        if suspects.is_empty() {
            return Ok(snapshot);
        }
        let asked: Vec<_> = snapshot
            .machines
            .iter()
            .filter(|machine| suspects.contains(&machine.machine.id))
            .cloned()
            .collect();
        let live = self
            .live_services_from(&asked, ployz_core::EnvironmentValues::Redacted)
            .await?
            .containers;
        snapshot
            .containers
            .retain(|container| !suspects.contains(&container.machine_id));
        snapshot
            .containers
            .extend(live.successes.into_iter().flat_map(|success| success.value));
        snapshot.container_failures = live.failures;
        snapshot.container_omissions = live.omissions;
        Ok(snapshot)
    }

    async fn prepare_namespace_destroy(
        &mut self,
        namespace: &Namespace,
        confirm_data_loss: &DataLossConfirmation,
        volumes: super::VolumeFate,
    ) -> Result<DeployPlan, RpcError> {
        let preview = self.preview_namespace_removal(namespace, volumes).await?;
        require_namespace_present(&preview)?;
        observed_destroy_loss(&preview, volumes)?
            .require(confirm_data_loss)
            .map_err(UnconfirmedDataLoss::into_rpc_error)?;
        if let Some(reason) = preview.prune_refusal {
            return Err(RpcError::invalid_argument(format!(
                "{reason}: {}",
                preview
                    .warnings
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            )));
        }

        Ok(preview)
    }
}

impl Approved {
    /// [`Client::confirm`], logged under `run` when it names one, and handing every
    /// Server these approvals with each Container change.
    pub async fn confirm(
        &self,
        preview: &DeployPlan,
        run: Option<DeploymentLogId>,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
        switch_commit: Option<tokio::sync::oneshot::Receiver<crate::deploy::SwitchDecision>>,
        census: CensusTail,
    ) -> DeployOutcome<ExecutionError> {
        let run = run.unwrap_or_else(super::cleanup::fresh_run);
        Box::pin(super::exec::execute_with_switch_commit(
            preview,
            &run,
            self,
            cancellation,
            progress,
            switch_commit,
            census,
            super::exec::Start::now(),
        ))
        .await
    }
}

fn observed_destroy_loss(
    preview: &DeployPreview,
    volumes: super::VolumeFate,
) -> Result<ObservedDataLoss, RpcError> {
    if volumes == super::VolumeFate::Destroy
        && let Some(reason) = preview.prune_refusal
    {
        return Err(RpcError::invalid_argument(format!(
            "{reason}: {}",
            preview
                .warnings
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        )));
    }
    Ok(planning::data_loss_from_plan(preview))
}

fn require_namespace_present(preview: &DeployPreview) -> Result<(), RpcError> {
    if namespace_not_found(preview) {
        return Err(RpcError::not_found(format!(
            "Namespace '{}' was not found in this Cluster observation. No changes made.",
            preview.namespace
        )));
    }
    Ok(())
}

#[must_use]
pub fn namespace_not_found(preview: &DeployPreview) -> bool {
    preview.prune_refusal.is_none()
        && preview.operations.is_empty()
        && preview.preserved_volumes.is_empty()
        && preview.would_remove.is_empty()
}

impl DeployError {
    /// Whether a plan refusal says deploying the same thing again fails the same way.
    #[must_use]
    pub fn same_again(&self) -> bool {
        matches!(self, Self::Plan(plan) if plan.same_again())
    }

    /// The Server a plan refusal found short of storage.
    #[must_use]
    pub fn short_of_storage(&self) -> Option<ployz_core::MachineId> {
        match self {
            Self::Plan(plan) => plan.short_of_storage(),
            Self::Connect(_) | Self::Namespace(_) => None,
        }
    }
}

impl From<DeployError> for RpcError {
    fn from(error: DeployError) -> Self {
        match error {
            DeployError::Connect(error) => error.into(),
            DeployError::Plan(error) => error.into_rpc_error(),
            DeployError::Namespace(error) => RpcError::invalid_argument(error.to_string()),
        }
    }
}

impl From<IngressDnsWarning> for DeployWarning {
    fn from(warning: IngressDnsWarning) -> Self {
        Self::IngressHostname {
            message: warning.to_string(),
        }
    }
}

/// A Build's image cannot reach every destination Machine; nothing was changed.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct DeliveryError(pub String);

/// One step of delivering Build images to the destination Machines.
pub enum ImageDelivery {
    /// One Service's image starts going to these Machines, by name.
    Sending {
        service: ployz_core::ServiceName,
        machines: Vec<ployz_core::MachineName>,
    },
    /// One Machine received a Service's image.
    Delivered {
        image: String,
        service: ployz_core::ServiceName,
        machine_id: MachineId,
    },
}

pub async fn push_namespace_images(
    client: &mut Client,
    builds: &[BuiltService],
    machines: &[MachineObservation],
    preview: &DeployPlan,
    cancellation: &CancellationToken,
    progress: &impl Fn(ImageDelivery),
) -> Result<Vec<String>, DeliveryError> {
    // Check every actual destination before any image or application changes.
    let deliveries = builds.iter().map(|service| {
        let targets = preview.operations.iter()
            .filter(|row| row.operation.spec().is_some_and(|spec| spec.name == service.name))
            .map(|row| row.machine_id).collect::<BTreeSet<_>>();
        for target in &targets {
            let architecture = machines.iter().find(|machine| machine.machine.id == *target)
                .map(|machine| machine.machine.runtime.architecture.as_str());
            let compatible = architecture.is_some_and(|architecture|
                service.built.platforms.iter().any(|platform| ployz_build::checkout::platform_compatible(platform, architecture)));
            if !compatible {
                return Err(DeliveryError(format!("Build for Service {} contains {}; destination Machine {target} reports architecture {}. No Service, hook, or volume change was attempted; rerun once the Build covers that Machine.", service.name, service.built.platforms.join(", "), architecture.unwrap_or("unknown"))));
            }
        }
        Ok((service, targets.into_iter().map(|target| target.to_string()).collect::<Vec<_>>()))
    }).collect::<Result<Vec<_>, DeliveryError>>()?;
    let deliveries: Vec<_> = deliveries
        .into_iter()
        .filter(|(_, targets)| !targets.is_empty())
        .collect();
    for (service, targets) in &deliveries {
        let receivers = machines
            .iter()
            .filter(|machine| machine.machine.id != service.machine_id)
            .filter(|machine| targets.contains(&machine.machine.id.to_string()))
            .map(|machine| machine.machine.name.clone())
            .collect::<Vec<_>>();
        if !receivers.is_empty() {
            progress(ImageDelivery::Sending {
                service: service.name.clone(),
                machines: receivers,
            });
        }
    }
    struct Push<'a> {
        first: &'a BuiltService,
        targets: BTreeSet<&'a String>,
        members: Vec<&'a (&'a BuiltService, Vec<String>)>,
    }
    let mut pushes: Vec<Push> = Vec::new();
    for delivery in &deliveries {
        let (service, targets) = delivery;
        let same = pushes.iter_mut().find(|push| {
            push.first.machine_id == service.machine_id
                && push.first.image == service.image
                && push.first.built.reference == service.built.reference
        });
        match same {
            Some(push) => {
                push.targets.extend(targets);
                push.members.push(delivery);
            }
            None => pushes.push(Push {
                first: service,
                targets: targets.iter().collect(),
                members: vec![delivery],
            }),
        }
    }
    let mut pushing: futures_util::stream::FuturesUnordered<_> = pushes
        .iter()
        .enumerate()
        .map(|(index, push)| {
            let Push {
                first: service,
                targets,
                members,
            } = push;
            let mut client = client.clone();
            let targets: Vec<String> = targets.iter().map(|target| (*target).clone()).collect();
            let delivered = move |machine_id: MachineId| {
                for (member, its) in members {
                    if its.contains(&machine_id.to_string()) {
                        progress(ImageDelivery::Delivered {
                            image: member.image.clone(),
                            service: member.name.clone(),
                            machine_id,
                        });
                    }
                }
            };
            async move {
                let pushed = push_image(
                    &mut client,
                    service,
                    machines,
                    &targets,
                    cancellation,
                    &delivered,
                )
                .await;
                (index, *service, pushed)
            }
        })
        .collect();
    let mut failed = std::collections::BTreeMap::new();
    while let Some((index, service, pushed)) = futures_util::StreamExt::next(&mut pushing).await {
        let service_failures = pushed.unwrap_or_else(|error| {
            vec![format!("{}: {}", service.image, error_chain::row(&error))]
        });
        failed.insert(index, service_failures);
    }
    Ok(failed.into_values().flatten().collect())
}

pub async fn plan_namespace(
    client: &mut Client,
    intent: &DeployIntent,
    machines: Vec<MachineObservation>,
) -> Result<(DeployPlan, CensusTail), DeployError> {
    Box::pin(plan_gathered(client, machines, intent)).await
}

async fn plan_gathered(
    client: &mut Client,
    machines: Vec<MachineObservation>,
    intent: &DeployIntent,
) -> Result<(DeployPlan, CensusTail), DeployError> {
    let old = crate::failover::old_copies(client, &machines, intent);
    let (old, holds) = Box::pin(old).await;
    let (mut plan, tail) = Box::pin(planned(client, machines, intent, &holds)).await?;
    plan.prepend_warnings(old);
    Ok((plan.with_chosen_ssh(client.ssh_named()), tail))
}

async fn planned(
    client: &mut Client,
    machines: Vec<MachineObservation>,
    intent: &DeployIntent,
    holds: &BTreeMap<ployz_core::ServiceName, super::FailoverHold>,
) -> Result<(DeployPlan, CensusTail), DeployError> {
    let widened = |widen: &planning::Widen| {
        tracing::debug!(namespace = %intent.namespace, reason = %widen, "planning from every Server's listing");
    };
    let entry = client.entry_machine();
    let (rows, pruning_through) = match planning::scopable(intent)
        .and(entry.ok_or(planning::Widen::NoEntry))
    {
        Err(widen) => {
            widened(&widen);
            (None, None)
        }
        Ok(entry) => {
            let rows = Box::pin(read_rows(client)).await;
            let pruning_through = intent.prune_refusal(true).is_none().then_some(entry);
            let scoped = plan_scoped(
                client,
                &machines,
                (intent, holds),
                None,
                pruning_through,
                &rows,
            );
            match Box::pin(scoped).await {
                Ok(plan) => {
                    tracing::debug!(namespace = %intent.namespace, "planned from the Servers the Deploy touches");
                    return Ok(plan);
                }
                Err(widen) => {
                    widened(&widen);
                    (Some(rows), pruning_through)
                }
            }
        }
    };
    let mut hints = match &rows {
        Some(Rows::Read(view)) => crate::image::ImageHints::of(view),
        Some(Rows::Unsupported | Rows::Unread(_)) | None => crate::image::ImageHints::unread(),
    };
    let mut snapshot = Box::pin(gather_deploy_snapshot(
        client,
        machines,
        intent,
        rows,
        pruning_through,
    ))
    .await?;
    snapshot.failover_holds.clone_from(holds);
    hints.extend_live_containers(&snapshot.containers);
    let mut plan = Box::pin(preview_gathered(&snapshot, intent)).await?;
    plan.hint_images(hints);
    Ok((plan, CensusTail::default()))
}

async fn plan_scoped(
    client: &mut Client,
    machines: &[MachineObservation],
    (intent, holds): (
        &DeployIntent,
        &BTreeMap<ployz_core::ServiceName, super::FailoverHold>,
    ),
    census: Option<CensusLane>,
    pruning_through: Option<MachineId>,
    rows: &Rows,
) -> Result<(DeployPlan, CensusTail), planning::Widen> {
    let view = match rows {
        Rows::Read(view) => view,
        Rows::Unsupported => return Err(planning::Widen::PredatesRows),
        Rows::Unread(error) => return Err(planning::Widen::RowsUnread(error.clone())),
    };
    let scope = planning::scope(intent, view, machines)?;
    let census = census.unwrap_or_else(|| {
        let unasked: Vec<_> = machines
            .iter()
            .filter(|machine| !scope.contains(&machine.machine.id))
            .cloned()
            .collect();
        CensusLane::start(client, &unasked, &intent.namespace)
    });
    let mut snapshot = read_scope(client, machines, &scope, intent).await?;
    snapshot.failover_holds.clone_from(holds);
    let read = |machines| {
        let client = client.clone();
        async move { client.deploy_snapshot(machines).await }
    };
    Box::pin(read_picks(&mut snapshot, intent, read)).await?;
    let (cut, ends) = census.cut().await;
    let cut = vouch_for_unasked(cut, &snapshot.unasked)?;
    let tail = CensusTail::of(&snapshot, &cut, ends);
    let mut unheard = unlisted(&snapshot, &cut);
    unheard.extend(
        cut.outstanding
            .iter()
            .filter_map(|machine| Some((*machine, cut.missed.get(machine)?.clone()))),
    );
    let unanswered = uncovered(&snapshot, &cut, roster_in(rows, pruning_through));
    snapshot.census = Some(super::Census {
        containers: cut.containers,
        unanswered,
    });
    let gaps = snapshot.listing_gaps().next().is_some()
        || snapshot.volume_snapshot.gaps().next().is_some();
    if gaps {
        snapshot.known_namespace_holders = namespace_holders(view, intent);
    }
    let refused = |error: DeployError| planning::Widen::Refused(Box::new(error));
    let plan = plan_deploy(intent, &snapshot).map_err(|error| refused(error.into()))?;
    planning::witnessed(&plan, &snapshot, intent)?;
    planning::hooks_run_alone(&plan, &snapshot, &unheard)?;
    let may_hide_on_an_unheard_server = |service: &&ployz_core::ServiceName| {
        view.containers()
            .chain(&snapshot.containers)
            .any(|copy| copy.namespace == intent.namespace && copy.resolved_spec.name == **service)
    };
    if let Some(service) = planning::services_starting_copies(&plan)
        .into_iter()
        .find(may_hide_on_an_unheard_server)
        && let Some((machine, why)) = snapshot.census_misses().next()
    {
        return Err(planning::Widen::Unheard {
            service: service.clone(),
            does: "starts a copy",
            machine,
            why: Box::new(why.clone()),
        });
    }
    let mut plan = finish_preview(&snapshot, intent, plan)
        .await
        .map_err(refused)?;
    let mut hints = crate::image::ImageHints::of(view);
    hints.extend_live_containers(&snapshot.containers);
    plan.hint_images(hints);
    Ok((plan, tail))
}

enum Rows {
    Read(ployz_core::RuntimeView),
    Unsupported,
    Unread(RpcError),
}

async fn read_rows(client: &Client) -> Rows {
    let read = tokio::time::timeout(crate::connect::target_read_timeout(), client.runtime_rows())
        .await
        .unwrap_or_else(|_| {
            Err(RpcError::unavailable("the entry's store didn't answer in time").timed_out_call())
        });
    match read {
        Ok(view) => Rows::Read(view),
        Err(error) if error.code == ployz_core::RpcErrorCode::Unsupported => Rows::Unsupported,
        Err(error) => Rows::Unread(error),
    }
}

async fn read_scope(
    client: &mut Client,
    machines: &[MachineObservation],
    scope: &BTreeSet<MachineId>,
    intent: &DeployIntent,
) -> Result<DeploySnapshot, planning::Widen> {
    let asked = machines
        .iter()
        .filter(|machine| scope.contains(&machine.machine.id))
        .cloned()
        .collect();
    let mut snapshot = read_live(client, asked, intent)
        .await
        .map_err(|error| planning::Widen::Unread(Box::new(error)))?;
    snapshot.machines = machines
        .iter()
        .map(|machine| {
            snapshot
                .machines
                .iter()
                .find(|read| read.machine.id == machine.machine.id)
                .unwrap_or(machine)
                .clone()
        })
        .collect();
    snapshot.unasked = machines
        .iter()
        .map(|machine| machine.machine.id)
        .filter(|machine| !scope.contains(machine))
        .collect();
    Ok(snapshot)
}

const PICK_ROUNDS: usize = 3;

async fn read_picks<Read>(
    snapshot: &mut DeploySnapshot,
    intent: &DeployIntent,
    mut read: impl FnMut(Vec<MachineObservation>) -> Read,
) -> Result<(), planning::Widen>
where
    Read: Future<Output = Result<DeploySnapshot, ConnectError>>,
{
    for _ in 0..PICK_ROUNDS {
        let picks = planning::picks(intent, snapshot);
        if picks.is_empty() {
            return Ok(());
        }
        let machines = snapshot
            .machines
            .iter()
            .filter(|machine| picks.contains(&machine.machine.id))
            .cloned()
            .collect();
        let picked = read(machines)
            .await
            .map_err(|error| planning::Widen::Unread(Box::new(error.into())))?;
        snapshot.take_in(picked);
    }
    match planning::picks(intent, snapshot).first() {
        Some(machine) => Err(planning::Widen::OffScope(*machine)),
        None => Ok(()),
    }
}

fn vouch_for_unasked(
    cut: CensusCut,
    unasked: &BTreeSet<MachineId>,
) -> Result<CensusCut, planning::Widen> {
    match cut
        .containers
        .iter()
        .map(|container| container.machine_id)
        .find(|machine| unasked.contains(machine))
    {
        Some(holder) => Err(planning::Widen::Unrowed(holder)),
        None => Ok(cut),
    }
}

/// The roster a prune checks its receipts against.
enum Roster {
    /// The Deploy prunes nothing.
    Unchecked,
    Read(Vec<MachineObservation>),
    Unread {
        entry: MachineId,
        why: RpcError,
    },
    /// The entry has no rows to hold one beyond the roster its listing used.
    PredatesRows,
}

fn roster_in(rows: &Rows, pruning_through: Option<MachineId>) -> Roster {
    let Some(entry) = pruning_through else {
        return Roster::Unchecked;
    };
    let view = match rows {
        Rows::Read(view) => view,
        Rows::Unsupported => return Roster::PredatesRows,
        Rows::Unread(why) => {
            return Roster::Unread {
                entry,
                why: why.clone(),
            };
        }
    };
    if view
        .incomplete(ployz_core::RowKind::Machine)
        .next()
        .is_some()
    {
        return Roster::Unread {
            entry,
            why: RpcError::unavailable("the entry holds Server rows it can't decode"),
        };
    }
    let roster = view
        .machines()
        .map(|row| {
            let mut machine = MachineObservation::new(row.machine.clone(), row.membership.clone());
            machine.membership_evidence = row.membership_evidence.clone();
            machine
        })
        .collect::<Vec<_>>();
    if unsampled(&roster, entry) {
        return Roster::Unread {
            entry,
            why: RpcError::unavailable(
                "its rows held no membership sample when the deploy was planned",
            ),
        };
    }
    Roster::Read(roster)
}

fn unsampled(roster: &[MachineObservation], entry: MachineId) -> bool {
    let mut peers = roster
        .iter()
        .filter(|machine| machine.machine.id != entry && !machine.unarrived())
        .peekable();
    peers.peek().is_some()
        && peers.all(|peer| peer.membership == ployz_core::MembershipObservation::Unknown)
}

fn listed(snapshot: &DeploySnapshot, machine: &MachineId) -> bool {
    !snapshot.unasked.contains(machine)
        && !snapshot.listing_gaps().any(|gap| gap.machine == *machine)
}

fn unlisted(snapshot: &DeploySnapshot, cut: &CensusCut) -> BTreeMap<MachineId, RpcError> {
    snapshot
        .machines
        .iter()
        .filter(|machine| machine.invites_rpc())
        .map(|machine| machine.machine.id)
        .filter(|machine| !cut.answered.contains(machine) && !listed(snapshot, machine))
        .map(|machine| {
            let why = cut
                .missed
                .get(&machine)
                .cloned()
                .or_else(|| {
                    snapshot
                        .container_failures
                        .iter()
                        .find(|failure| failure.machine_id == machine)
                        .map(|failure| failure.error.clone())
                })
                .unwrap_or_else(|| {
                    RpcError::unavailable(
                        "it began taking calls after the deploy listed its Servers",
                    )
                });
            (machine, why)
        })
        .collect()
}

fn uncovered(
    snapshot: &DeploySnapshot,
    cut: &CensusCut,
    roster: Roster,
) -> BTreeMap<MachineId, RpcError> {
    let named_gap = snapshot
        .unobserved_required()
        .into_iter()
        .map(|machine| machine.machine.id)
        .collect::<BTreeSet<_>>();
    let read = |machine: &MachineId| {
        cut.answered.contains(machine)
            || named_gap.contains(machine)
            || (snapshot.machine(*machine).is_some()
                && !snapshot.unasked.contains(machine)
                && !snapshot.listing_gaps().any(|gap| gap.machine == *machine))
    };
    let missed = || {
        cut.missed
            .iter()
            .filter(|(machine, _)| !read(machine))
            .map(|(machine, error)| (*machine, error.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    match roster {
        Roster::Unchecked | Roster::PredatesRows => missed(),
        Roster::Read(roster) => snapshot
            .machines
            .iter()
            .chain(&roster)
            .filter(|machine| machine.invites_rpc())
            .map(|machine| machine.machine.id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|machine| !read(machine))
            .map(|machine| {
                let why = cut.missed.get(&machine).cloned().unwrap_or_else(|| {
                    RpcError::unavailable(
                        "it began taking calls after the deploy listed its Servers",
                    )
                });
                (machine, why)
            })
            .collect(),
        Roster::Unread { entry, why } => {
            let mut missed = missed();
            missed.insert(entry, why);
            missed
        }
    }
}

#[derive(Default)]
struct CensusCut {
    containers: Vec<ployz_core::ContainerObservation>,
    answered: BTreeSet<MachineId>,
    outstanding: BTreeSet<MachineId>,
    missed: BTreeMap<MachineId, RpcError>,
}

type Listed = Result<Vec<ployz_core::ContainerObservation>, RpcError>;
type CensusEnd = tokio::sync::watch::Receiver<Option<Listed>>;

#[derive(Debug)]
struct CensusCall(tokio::task::AbortHandle);

impl Drop for CensusCall {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct CensusLane {
    calls: BTreeMap<MachineId, (CensusEnd, CensusCall)>,
}

/// Maximum time `CensusLane::cut` waits for outstanding unasked Servers to answer after
/// `read_scope` finishes, before cutting and handing stragglers to `CensusTail`.
const CENSUS_SETTLE: std::time::Duration = std::time::Duration::from_millis(200);

impl CensusLane {
    fn start(client: &Client, machines: &[MachineObservation], namespace: &Namespace) -> Self {
        let mut calls = BTreeMap::new();
        for machine in machines.iter().filter(|machine| machine.invites_rpc()) {
            let id = machine.machine.id;
            let (end, ended) = tokio::sync::watch::channel(None);
            let (client, namespace) = (client.clone(), namespace.clone());
            let call = tokio::spawn(async move {
                end.send_replace(Some(
                    crate::cluster::list_namespace_on(client, id, namespace).await,
                ));
            });
            calls.insert(id, (ended, CensusCall(call.abort_handle())));
        }
        Self { calls }
    }

    async fn cut(self) -> (CensusCut, BTreeMap<MachineId, (CensusEnd, CensusCall)>) {
        if self.calls.values().any(|(end, _)| end.borrow().is_none()) {
            let _ = tokio::time::timeout(
                CENSUS_SETTLE,
                futures_util::future::join_all(self.calls.values().map(|(end, _)| {
                    let mut end = end.clone();
                    async move {
                        let _ = end.wait_for(Option::is_some).await;
                    }
                })),
            )
            .await;
        }
        let mut cut = CensusCut::default();
        for (machine, (end, _)) in &self.calls {
            match &*end.borrow() {
                Some(Ok(containers)) => {
                    cut.answered.insert(*machine);
                    cut.containers.extend(containers.iter().cloned());
                }
                Some(Err(error)) => {
                    cut.missed.insert(*machine, error.clone());
                }
                None => {
                    cut.outstanding.insert(*machine);
                    cut.missed.insert(
                        *machine,
                        RpcError::unanswered_target(
                            ployz_core::RpcErrorCode::Unavailable,
                            "it didn't answer before the deploy was planned".into(),
                        ),
                    );
                }
            }
        }
        (cut, self.calls)
    }
}

#[derive(Debug, Default)]
pub struct CensusTail {
    calls: BTreeMap<MachineId, (MachineObservation, CensusEnd, CensusCall)>,
}

impl CensusTail {
    fn of(
        snapshot: &DeploySnapshot,
        cut: &CensusCut,
        mut calls: BTreeMap<MachineId, (CensusEnd, CensusCall)>,
    ) -> Self {
        Self {
            calls: cut
                .missed
                .keys()
                .filter(|machine| snapshot.unasked.contains(machine))
                .filter_map(|machine| {
                    let observed = snapshot.machine(*machine).filter(|observed| {
                        observed.membership == ployz_core::MembershipObservation::Up
                    })?;
                    let (end, call) = calls.remove(machine)?;
                    Some((*machine, (observed.clone(), end, call)))
                })
                .collect(),
        }
    }

    #[cfg(test)]
    pub(super) fn ending(
        machine: MachineObservation,
    ) -> (Self, tokio::sync::watch::Sender<Option<Listed>>) {
        let (end, ended) = tokio::sync::watch::channel(None);
        let call = CensusCall(tokio::spawn(std::future::pending::<()>()).abort_handle());
        let calls = BTreeMap::from([(machine.machine.id, (machine, ended, call))]);
        (Self { calls }, end)
    }

    pub(super) async fn late_gaps(&self) -> BTreeSet<MachineId> {
        let mut gaps = BTreeSet::new();
        for (machine, (observed, end, _)) in &self.calls {
            let mut end = end.clone();
            let Ok(ended) = end.wait_for(Option::is_some).await else {
                continue;
            };
            if let Some(Err(error)) = &*ended
                && super::listing_gap(error)
                && !super::dropped_large_packets(observed, error)
            {
                gaps.insert(*machine);
            }
        }
        gaps
    }
}

async fn preview_gathered(
    snapshot: &DeploySnapshot,
    intent: &DeployIntent,
) -> Result<DeployPlan, DeployError> {
    let preview = plan_deploy(intent, snapshot)?;
    finish_preview(snapshot, intent, preview).await
}

async fn finish_preview(
    snapshot: &DeploySnapshot,
    intent: &DeployIntent,
    mut preview: DeployPlan,
) -> Result<DeployPlan, DeployError> {
    let warnings = hostname_warnings(&preview, snapshot, intent.cluster_domain.as_ref()).await;
    preview.prepend_warnings(warnings);
    Ok(preview)
}

async fn gather_deploy_snapshot(
    client: &mut Client,
    machines: Vec<MachineObservation>,
    intent: &DeployIntent,
    rows: Option<Rows>,
    pruning_through: Option<MachineId>,
) -> Result<DeploySnapshot, DeployError> {
    let mut snapshot = read_live(client, machines, intent).await?;
    if let Some(rows) = &rows {
        snapshot.prune_unread = uncovered(
            &snapshot,
            &CensusCut::default(),
            roster_in(rows, pruning_through),
        );
    }
    let gaps = snapshot.listing_gaps().next().is_some()
        || snapshot.volume_snapshot.gaps().next().is_some();
    if gaps && intent.options.removals.is_empty() {
        let rows = match rows {
            Some(rows) => rows,
            None => read_rows(client).await,
        };
        if let Rows::Read(view) = rows {
            snapshot.known_namespace_holders = namespace_holders(&view, intent);
        }
    }
    Ok(snapshot)
}

async fn read_live(
    client: &mut Client,
    mut machines: Vec<MachineObservation>,
    intent: &DeployIntent,
) -> Result<DeploySnapshot, DeployError> {
    // Import recovery must precede Docker volume reads, whose plugin Get needs the Pool.
    let mut storage_capacity = std::collections::BTreeMap::new();
    if intent
        .target
        .iter()
        .any(|spec| spec.volume_graph().has_mounted_provisioned_volume())
    {
        let mut reads = tokio::task::JoinSet::new();
        for machine in machines.iter().filter(|machine| machine.invites_rpc()) {
            let mut client = client.clone();
            let id = machine.machine.id;
            reads.spawn(async move {
                let result = client
                    .call::<ployz_core::op::InspectStorage>(
                        ployz_core::InspectStorageRequest {},
                        Call::target_read(&ployz_core::MachineTarget::from(&id)),
                    )
                    .await
                    .map_err(crate::connect::rpc_error);
                (id, result)
            });
        }
        while let Some(result) = reads.join_next().await {
            let (id, capacity) = result.expect("storage observation task does not panic");
            storage_capacity.insert(id, capacity);
        }
        client.observe_machine_storage(&mut machines).await;
    }
    let down_with_full_disk = client.down_with_full_disk(&machines).await;
    let mut snapshot = client.deploy_snapshot(machines).await?;
    snapshot.storage_capacity = storage_capacity;
    snapshot.down_with_full_disk = down_with_full_disk;
    Ok(snapshot)
}

fn namespace_holders(
    view: &ployz_core::RuntimeView,
    intent: &DeployIntent,
) -> Option<BTreeSet<MachineId>> {
    let undecoded = [ployz_core::RowKind::Container, ployz_core::RowKind::Volume]
        .into_iter()
        .any(|kind| view.incomplete(kind).next().is_some());
    if undecoded {
        return None;
    }
    let mounted: BTreeSet<_> = intent
        .target
        .iter()
        .flat_map(|spec| {
            spec.volume_graph()
                .mounted_volumes()
                .filter_map(|volume| volume.source.docker_volume_name().cloned())
                .collect::<Vec<_>>()
        })
        .collect();
    let prefix = format!("{}_", intent.namespace);
    let containers = view
        .containers()
        .filter(|container| container.namespace == intent.namespace)
        .map(|container| container.machine_id);
    let volumes = view
        .volumes()
        .filter(|volume| {
            volume.id.name.as_str().starts_with(&prefix) || mounted.contains(&volume.id.name)
        })
        .map(|volume| volume.id.machine_id);
    Some(containers.chain(volumes).collect())
}

async fn hostname_warnings(
    preview: &DeployPreview,
    snapshot: &DeploySnapshot,
    cluster_domain: Option<&IngressHost>,
) -> Vec<DeployWarning> {
    let machines = &snapshot.machines;
    let machine_ids: Vec<_> = machines.iter().map(|machine| machine.machine.id).collect();
    resolve_ingress_dns_warnings_for_ports(
        preview_ports(preview),
        &machine_ids,
        &machine_public_addresses(machines),
        &snapshot.ingress_returning(),
        cluster_domain,
    )
    .await
    .into_iter()
    .map(DeployWarning::from)
    .collect()
}

fn preview_ports(preview: &DeployPreview) -> impl Iterator<Item = &PortPublication> {
    preview
        .operations
        .iter()
        .filter_map(|row| row.operation.spec())
        .flat_map(|spec| &spec.ports)
}

fn machine_public_addresses(machines: &[MachineObservation]) -> Vec<IpAddr> {
    machines
        .iter()
        .filter_map(|machine| machine.machine.public_ip)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Deliver one Service's image, calling `delivered` as each destination lands.
/// Returns a row for every destination that failed or never answered.
async fn push_image(
    client: &mut Client,
    service: &BuiltService,
    machines: &[MachineObservation],
    targets: &[String],
    cancellation: &CancellationToken,
    delivered: &impl Fn(MachineId),
) -> Result<Vec<String>, PushError> {
    let result = crate::image::push_from_machine_using_machines(
        client,
        &service.built,
        &service.image,
        service.machine_id,
        targets,
        machines,
        cancellation,
        delivered,
    )
    .await?;
    let failures = result
        .failures
        .into_iter()
        .map(|failure| {
            format!(
                "{} on {}: {}",
                service.image,
                failure.machine_id,
                error_chain::row(&failure.error)
            )
        })
        .chain(
            result
                .omissions
                .into_iter()
                .map(|machine| format!("{} on {machine}: no terminal response", service.image)),
        )
        .collect();
    Ok(failures)
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod tests;
