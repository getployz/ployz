//! The Deploy pipeline: snapshot → preview → confirm.
//!
//! A Deploy Snapshot is gathered, a Deploy Preview is calculated, and
//! `confirm` executes the privately admitted plan to a Deploy Outcome. This module does not
//! print, read stdin, or exit the process.

use crate::cluster::ClientExt as _;
use crate::cluster::fan_out::MAX_IN_FLIGHT;
use futures_util::{StreamExt, stream};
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
        let machines = Box::pin(self.machines()).await?;
        Box::pin(plan_namespace(self, &intent, machines)).await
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
            .confirm(preview, None, cancellation, progress, None)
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
        let preview = self.preview(intent).await?;
        Ok(Approved::new(self.clone(), Approvals::default())
            .confirm(&preview, None, cancellation, progress, None)
            .await)
    }
}

impl DeployClientInternalExt for Client {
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
    ) -> DeployOutcome<ExecutionError> {
        let run = run.unwrap_or_else(super::cleanup::fresh_run);
        Box::pin(super::exec::execute_with_switch_commit(
            preview,
            &run,
            self,
            cancellation,
            progress,
            switch_commit,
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
) -> Result<DeployPlan, DeployError> {
    let (old, holds) = Box::pin(crate::failover::old_copies(client, &machines, intent)).await;
    let entry = client.entry_machine().filter(|_| {
        !intent.namespace.is_system()
            && intent.options.removals.is_empty()
            && !intent
                .target
                .iter()
                .any(|spec| matches!(spec.mode, ployz_core::ServiceMode::Global))
    });
    let mut rows = if entry.is_some() {
        Some(Box::pin(read_rows(client)).await)
    } else {
        None
    };
    let pruning_through = entry.filter(|_| intent.prune_refusal(true).is_none());
    let mut hints = match &rows {
        Some(Rows::Read(view)) => crate::image::ImageHints::of(view),
        Some(Rows::Unsupported | Rows::Unread(_)) | None => crate::image::ImageHints::unread(),
    };
    let (mut snapshot, reads) =
        Box::pin(read_live(client, machines, intent, rows.as_ref())).await?;
    snapshot.failover_holds = holds;
    let roster = uncovered(&snapshot, rows.as_ref(), pruning_through);
    let gaps = !snapshot.prune_unread.is_empty()
        || snapshot.listing_gaps().next().is_some()
        || snapshot.volume_snapshot.gaps().next().is_some();
    if gaps && intent.options.removals.is_empty() {
        if rows.is_none() {
            rows = Some(read_rows(client).await);
        }
        if let Some(Rows::Read(view)) = &rows {
            snapshot.known_namespace_holders = namespace_holders(view, intent);
        }
    }
    let mut plan = Box::pin(plan_listed(
        client,
        intent,
        &mut snapshot,
        reads,
        roster,
        rows.as_ref(),
    ))
    .await?;
    hints.extend_live_containers(&snapshot.containers);
    let warnings = hostname_warnings(&plan, &snapshot, intent.cluster_domain.as_ref()).await;
    plan.prepend_warnings(warnings);
    plan.hint_images(hints);
    plan.prepend_warnings(old);
    Ok(plan.with_chosen_ssh(client.ssh_named()))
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

fn uncovered(
    snapshot: &DeploySnapshot,
    rows: Option<&Rows>,
    pruning_through: Option<MachineId>,
) -> BTreeMap<MachineId, RpcError> {
    let (Some(entry), Some(rows)) = (pruning_through, rows) else {
        return BTreeMap::new();
    };
    let unread = |why| BTreeMap::from([(entry, why)]);
    let view = match rows {
        Rows::Read(view) => view,
        Rows::Unsupported => return BTreeMap::new(),
        Rows::Unread(why) => return unread(why.clone()),
    };
    if view
        .incomplete(ployz_core::RowKind::Machine)
        .next()
        .is_some()
    {
        return unread(RpcError::unavailable(
            "the entry holds Server rows it can't decode",
        ));
    }
    let roster = view
        .machines()
        .map(|row| {
            let mut machine = MachineObservation::new(row.machine.clone(), row.membership.clone());
            machine.membership_evidence = row.membership_evidence.clone();
            machine
        })
        .collect::<Vec<_>>();
    let mut peers = roster
        .iter()
        .filter(|m| m.machine.id != entry && !m.unarrived())
        .peekable();
    if peers.peek().is_some()
        && peers.all(|peer| peer.membership == ployz_core::MembershipObservation::Unknown)
    {
        return unread(RpcError::unavailable(
            "its rows held no membership sample when the deploy was planned",
        ));
    }
    // Machines already invited are accounted for by the listing or its named failure.
    roster
        .iter()
        .filter(|m| m.invites_rpc())
        .map(|m| m.machine.id)
        .filter(|id| {
            snapshot.machine(*id).is_none_or(|m| {
                !m.invites_rpc() && snapshot.listing_gaps().any(|gap| gap.machine == *id)
            })
        })
        .map(|id| {
            (
                id,
                RpcError::unavailable("it began taking calls after the deploy listed its Servers"),
            )
        })
        .collect()
}

const SETTLE: std::time::Duration = std::time::Duration::from_millis(200);
type Reads = stream::BoxStream<'static, (MachineId, Result<DeploySnapshot, ConnectError>)>;

async fn plan_listed(
    client: &Client,
    intent: &DeployIntent,
    snapshot: &mut DeploySnapshot,
    reads: Reads,
    mut roster: BTreeMap<MachineId, RpcError>,
    rows: Option<&Rows>,
) -> Result<DeployPlan, DeployError> {
    if !snapshot.prune_unread.is_empty() {
        let missing: Vec<_> = snapshot
            .machines
            .iter()
            .filter(|m| snapshot.prune_unread.contains_key(&m.machine.id))
            .cloned()
            .collect();
        snapshot.prune_unread.extend(roster.clone());
        if let Some(Rows::Read(view)) = rows
            && let Ok(mut plan) = plan_deploy(intent, snapshot)
        {
            match planning::missing_listings(&plan, snapshot, intent, view) {
                planning::MissingListings::InPlace => {
                    plan.watch_gaps(late_gaps(reads, snapshot));
                    return Ok(plan);
                }
                // A missing listing can hide an entire Service. Check before
                // starting it without widening the prune the first plan declined.
                planning::MissingListings::FirstPlacement => {
                    roster = std::mem::take(&mut snapshot.prune_unread)
                }
                planning::MissingListings::Replan => {}
            }
        }
        // A fresh listing can find a running hook or a copy the first call never reported.
        snapshot.extend(client.deploy_snapshot(missing).await?);
    }
    snapshot.prune_unread = roster;
    Ok(plan_deploy(intent, snapshot)?)
}

fn late_gaps(
    mut reads: Reads,
    snapshot: &DeploySnapshot,
) -> tokio::sync::watch::Receiver<BTreeSet<MachineId>> {
    let silent = snapshot
        .prune_unread
        .iter()
        .filter_map(|(&id, error)| {
            let machine = snapshot.machine(id)?;
            (machine.membership == ployz_core::MembershipObservation::Up
                && super::listing_gap(error)
                && !super::dropped_large_packets(machine, error))
            .then_some(id)
        })
        .collect::<BTreeSet<_>>();
    let (writer, gaps) = tokio::sync::watch::channel(silent);
    tokio::spawn(async move {
        loop {
            let result = tokio::select! {
                () = writer.closed() => return,
                result = reads.next() => result,
            };
            let Some(answer) = result else { return };
            if let (id, Ok(read)) = answer
                && read
                    .machine(id)
                    .is_some_and(|m| m.membership == ployz_core::MembershipObservation::Up)
                && read.listing_gaps().any(|g| g.silent && !g.large_packets)
            {
                writer.send_modify(|gaps| {
                    gaps.insert(id);
                });
            }
        }
    });
    gaps
}

async fn read_live(
    client: &mut Client,
    mut machines: Vec<MachineObservation>,
    intent: &DeployIntent,
    rows: Option<&Rows>,
) -> Result<(DeploySnapshot, Reads), DeployError> {
    // Import recovery must precede Docker volume reads, whose plugin Get needs the Pool.
    let mut storage_capacity = BTreeMap::new();
    if intent
        .target
        .iter()
        .any(|spec| spec.volume_graph().has_mounted_provisioned_volume())
    {
        let inspected = client.inspect_storage(&machines).await;
        storage_capacity.extend(
            inspected
                .successes
                .into_iter()
                .map(|s| (s.machine_id, Ok(s.value))),
        );
        storage_capacity.extend(
            inspected
                .failures
                .into_iter()
                .map(|f| (f.machine_id, Err(f.error))),
        );
        client.observe_machine_storage(&mut machines).await;
    }
    let down_with_full_disk = client.down_with_full_disk(&machines).await;
    let holders = required_listings(rows, intent, &machines);
    let (required, other): (Vec<_>, Vec<_>) = machines.iter().cloned().partition(|machine| {
        !machine.invites_rpc()
            || holders
                .as_ref()
                .is_none_or(|held| held.contains(&machine.machine.id))
    });
    let mut pending = other
        .iter()
        .map(|m| {
            (
                m.machine.id,
                RpcError::unavailable("it didn't answer before the deploy was planned"),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut remaining = required.len();
    let client = client.clone();
    let mut reads = stream::iter(required.into_iter().chain(other))
        .map(move |machine| {
            let client = client.clone();
            async move {
                (
                    machine.machine.id,
                    client.deploy_snapshot(vec![machine]).await,
                )
            }
        })
        .buffer_unordered(MAX_IN_FLIGHT)
        .boxed();
    let mut data = DeploySnapshot {
        machines,
        storage_capacity,
        down_with_full_disk,
        capacity: Some(BTreeMap::new()),
        ..DeploySnapshot::default()
    };
    // A queued request gets no opportunity to answer during the previous batch.
    // Stop at the first quiet interval or the original RPC deadline.
    let batches = u32::try_from(pending.len().div_ceil(MAX_IN_FLIGHT)).unwrap_or(u32::MAX);
    let grace = SETTLE.saturating_mul(batches);
    let deadline = tokio::time::Instant::now() + crate::connect::target_read_timeout();
    loop {
        let answer = if remaining > 0 || tokio::time::Instant::now() >= deadline {
            reads.next().await
        } else {
            let until = deadline.min(tokio::time::Instant::now() + grace);
            tokio::time::timeout_at(until, reads.next())
                .await
                .ok()
                .flatten()
        };
        let Some((id, read)) = answer else { break };
        let mut read = read?;
        if pending.remove(&id).is_none() {
            remaining -= 1;
        } else if tokio::time::Instant::now() < deadline
            && let Some(failure) = read.container_failures.pop()
        {
            pending.insert(id, failure.error);
            continue;
        }
        data.extend(read);
    }
    data.prune_unread = pending;
    Ok((data, reads))
}

fn required_listings(
    rows: Option<&Rows>,
    intent: &DeployIntent,
    machines: &[MachineObservation],
) -> Option<BTreeSet<MachineId>> {
    let Some(Rows::Read(view)) = rows else {
        return None;
    };
    if intent
        .target
        .iter()
        .any(|spec| spec.volume_graph().mounted_volumes().next().is_some())
    {
        return None;
    }
    let mut holders = namespace_holders(view, intent)?;
    let hosts = intent
        .target
        .iter()
        .flat_map(|spec| ployz_core::explicit_ingress_hosts(&spec.ports))
        .collect::<BTreeSet<_>>();
    holders.extend(
        view.containers()
            .filter(|copy| {
                ployz_core::explicit_ingress_hosts(&copy.resolved_spec.ports)
                    .any(|host| hosts.contains(host))
            })
            .map(|copy| copy.machine_id),
    );
    holders.extend(intent.first_copies.values().copied());
    holders
        .iter()
        .all(|id| machines.iter().any(|m| m.machine.id == *id))
        .then_some(holders)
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
