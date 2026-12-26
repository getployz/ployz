use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use crate::cluster::{Call, Carried, Deadline};
use crate::connect::{Client, ConnectError, TARGET_RPC_TIMEOUT};
use ployz_core::{
    ApplyVersionsRequest, ContainerDetails, ContainerId, ContainerKind, ContainerLimitsUpdated,
    ContainerNow, ContainerObservation, ContainerPlacementUpdated, ContainerWant, CreationKey,
    DeployOperation, DeployWarning, DeploymentLogId, EnsuredContainer, EnvironmentValues,
    HandoffsRestored, HealthVerdict, ImagePulled, IngressDoorsSet, InspectContainerRequest,
    ListContainersRequest, LiveRoutesRead, MachineFailure, MachineId, MachineName,
    MachineObservation, MachineTarget, MembershipObservation, Namespace, ObservationGap,
    ObservationGapReason, ObservationKind, ObservedVolume, PartialResult, PrivateAccessSet,
    QualifiedService, ReadLiveRoutesRequest, ResolvedServiceSpec, RestoreHandoffRequest,
    RouteQuestion, RoutesRead, RpcError, RunTarget, RuntimeChangesRequest, SealedLogin,
    SetIngressDoorsRequest, SetPrivateAccessRequest, SlotKey, UpdateContainerLimitsRequest,
    UpdateContainerPlacementRequest, op,
};

use super::approvals::Approvals;
use super::cleanup::{ACK_POLL, ROUTE_WITHIN};
use super::progress::Progress;
use crate::image::ImageHolders;

mod route_watch;
mod set_each;
mod transport;

pub use set_each::{Answer, set_each};
pub(in crate::deploy) use transport::Outstanding;
pub use transport::RestartTolerant;
#[cfg(test)]
pub(in crate::deploy) use transport::{RESTART_POLL, RESTART_WAIT, wait_out_restart};

/// One Service's copies on the Machines that answered, and each Machine whose silence
/// is a [`crate::deploy::listing_gap`].
pub struct Listed {
    pub copies: Vec<ContainerObservation>,
    pub unanswered: Vec<Unanswered>,
    pub omitted: BTreeSet<MachineId>,
}

/// A Machine whose listing went unanswered, a [`crate::deploy::listing_gap`].
pub struct Unanswered {
    pub name: MachineName,
    pub failure: MachineFailure<RpcError>,
    /// The failure as planning words it too, so their notices are one.
    pub message: String,
}

impl Unanswered {
    /// Report this Machine as an observation gap, which leaves the Deploy partial.
    pub(in crate::deploy) fn warn(&self, progress: &Progress) {
        progress.warn(DeployWarning::ObservationFailed {
            gap: Some(ObservationGap {
                machine_name: self.name.clone(),
                reason: ObservationGapReason::Failed,
            }),
            kind: ObservationKind::Container,
            machine_id: self.failure.machine_id,
            machine_name: None,
            message: self.message.clone(),
        });
    }
}

/// Why the entry Machine couldn't be dialed again.
#[derive(Clone, Debug)]
pub enum RedialFailure {
    /// A later dial may still reach the entry.
    Failed,
    /// The entry answered as another Machine, or as one in another Cluster. No later dial
    /// changes that, so a wait for the entry ends on it.
    Refused(RpcError),
}

/// What every Machine call rides on: the one entry connection.
#[expect(async_fn_in_trait, reason = "internal workspace trait")]
pub trait Session {
    /// Dial the entry Machine again on the same connection, after the session a call
    /// went out on closed. None when this client can't.
    async fn redial(&self) -> Option<Result<(), RedialFailure>> {
        None
    }

    fn entry(&self) -> Option<MachineId> {
        None
    }

    fn route_read_unanswered(&self, _observer: Observer) {}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Observer {
    Entry,
    Machine(MachineId),
}

impl Observer {
    #[must_use]
    pub fn machine(self) -> Option<MachineId> {
        match self {
            Self::Entry => None,
            Self::Machine(machine) => Some(machine),
        }
    }
}

/// `error` from a call to `machine_id`, named by the entry's listing when the target
/// didn't answer, as it was when every Machine was listed.
async fn named_by_entry(
    client: &Client,
    error: RpcError,
    machine_id: &MachineId,
) -> Result<RpcError, RpcError> {
    if !error.target_unanswered() {
        return Ok(error);
    }
    let machines = client.clone().machines().await.map_err(RpcError::from)?;
    Ok(
        match machines
            .iter()
            .find(|machine| machine.machine.id == *machine_id)
        {
            Some(machine) => naming_machine(
                crate::cluster::unanswered_by(&machine.machine.name, error),
                machine_id,
            ),
            None => error,
        },
    )
}

/// Listing, reading and settling one Container, which Drain, catch-up and cleanup do
/// without any Deploy in flight.
#[expect(async_fn_in_trait, reason = "internal workspace trait")]
pub trait CopyLifecycle: Session {
    async fn service_containers(
        &self,
        service: &QualifiedService,
    ) -> Result<Vec<ContainerObservation>, RpcError>;
    /// [`Self::service_containers`], keeping each Machine whose silence is a
    /// [`crate::deploy::listing_gap`] beside the copies the others list instead of
    /// failing on it. An answered error, or any other silence, still fails. The default
    /// reports no Machine as unanswered.
    async fn listed_copies(&self, service: &QualifiedService) -> Result<Listed, RpcError> {
        Ok(Listed {
            copies: self.service_containers(service).await?,
            unanswered: Vec::new(),
            omitted: BTreeSet::new(),
        })
    }
    /// [`Self::listed_copies`] on `machines` alone, so no other Machine is asked and no
    /// other Machine's silence is a gap. The default asks every Machine and keeps theirs.
    async fn listed_copies_on(
        &self,
        machines: &BTreeSet<MachineId>,
        service: &QualifiedService,
    ) -> Result<Listed, RpcError> {
        let mut listed = self.listed_copies(service).await?;
        listed
            .copies
            .retain(|copy| machines.contains(&copy.machine_id));
        listed
            .unanswered
            .retain(|silent| machines.contains(&silent.failure.machine_id));
        listed.omitted.retain(|machine| machines.contains(machine));
        Ok(listed)
    }
    /// `service`'s copies on `machine_id`, listed by that Machine alone, so no other
    /// Machine's silence fails it. The default asks every Machine and keeps its copies.
    async fn target_copies(
        &self,
        machine_id: &MachineId,
        service: &QualifiedService,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        let mut copies = self.service_containers(service).await?;
        copies.retain(|copy| copy.machine_id == *machine_id);
        Ok(copies)
    }
    /// The Servers that are off, as [`crate::lost`] judges them.
    async fn servers_off(&self) -> BTreeSet<MachineId>;
    /// Every Container row in the entry Machine's store, which keeps the rows of
    /// a Machine that does not answer.
    async fn replicated_containers(&self) -> Result<Vec<ContainerObservation>, RpcError>;
    async fn containers_in_own_store(
        &self,
        machine_id: &MachineId,
    ) -> Result<Vec<ContainerObservation>, RpcError>;
    async fn ensure_container(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<(ContainerNow, Option<HealthVerdict>), RpcError>;
    async fn ensure_unsettled(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<EnsuredContainer, RpcError>;
    /// Create `want`'s new Container and keep the answer typed, refusals included. A
    /// Container pinned to an image ID goes on the pinned route.
    async fn ensure_new(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<EnsuredContainer, RpcError>;
    async fn check_new(&self, machine_id: &MachineId, want: ContainerWant) -> Result<(), RpcError>;
    async fn inspect_container(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
    ) -> Result<ContainerDetails, RpcError>;
    async fn restore_and_fence_handoff(
        &self,
        machine_id: &MachineId,
        run: &DeploymentLogId,
        service: (&QualifiedService, Option<ployz_core::ServiceId>),
    ) -> Result<HandoffsRestored, RpcError>;
    async fn read_live_routes(
        &self,
        observer: Observer,
        questions: &[RouteQuestion],
        within: Duration,
    ) -> Result<LiveRoutesRead, RpcError>;
    async fn read_routes(
        &self,
        observer: Observer,
        question: &RouteQuestion,
    ) -> Result<RoutesRead, RpcError> {
        let read = self
            .read_live_routes(observer, std::slice::from_ref(question), ROUTE_WITHIN)
            .await?;
        answer_of(&read, 0)
    }
    async fn poll_routes(
        &self,
        observer: Observer,
        question: &RouteQuestion,
    ) -> Result<RoutesRead, RpcError> {
        let read = self
            .read_live_routes(observer, std::slice::from_ref(question), ACK_POLL)
            .await?;
        answer_of(&read, 0)
    }
}

pub fn answer_of(read: &LiveRoutesRead, index: usize) -> Result<RoutesRead, RpcError> {
    read.read(index).ok_or_else(|| {
        RpcError::new(
            ployz_core::RpcErrorCode::Internal,
            "the routes read answered fewer questions than it was asked",
        )
    })
}

/// What a Deploy does to a Machine beside settling Containers.
#[expect(async_fn_in_trait, reason = "internal workspace trait")]
pub trait DeployOperations: Session {
    async fn prepare_volumes(
        &self,
        machine_id: &MachineId,
        specs: &[ployz_core::ServiceStorageSpec],
    ) -> Result<ployz_core::PreparedVolumes, RpcError>;
    async fn remove_volume(&self, id: &ObservedVolume) -> Result<(), RpcError>;
    /// Apply `spec`'s CPU and memory limits to the running `container_id` in place.
    async fn update_container_limits(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<ContainerLimitsUpdated, RpcError>;
    /// Record `spec`, which differs in placement only, as the spec of the running
    /// `container_id`. The Machine refuses a placement it does not satisfy.
    async fn update_container_placement(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<ContainerPlacementUpdated, RpcError>;
    /// Whether `machine_id` already runs a Container of this Global spec, which a
    /// start into `slot` adopts instead of creating.
    async fn runs_global(
        &self,
        machine_id: &MachineId,
        slot: &SlotKey,
        spec: &ResolvedServiceSpec,
    ) -> Result<bool, RpcError>;
    /// Make the image `spec` runs present on `machine_id`, pulled as its policy
    /// asks with `auth`, before any Container changes, and answer what the Machine
    /// reports of it. `holders` is shared by every pull of one Deploy.
    async fn ensure_image(
        &self,
        machine_id: &MachineId,
        spec: &ResolvedServiceSpec,
        auth: Option<SealedLogin>,
        holders: &ImageHolders,
    ) -> Result<ImagePulled, RpcError>;
    async fn snapshot_volume(
        &self,
        machine_id: &MachineId,
        request: ployz_core::mirror::SnapshotVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeSnapshotTaken, RpcError>;
    async fn mirror_volume(
        &self,
        machine_id: &MachineId,
        request: ployz_core::MirrorVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeMirrors, RpcError>;
}

/// Placing the Ingress Proxy's doors and the Private Access router on a Machine.
#[expect(async_fn_in_trait, reason = "internal workspace trait")]
pub trait ProxyPlacement: Session {
    /// Bring `machine_id`'s Ingress Proxy to its daemon's pinned wiring for `request`.
    async fn set_ingress_doors(
        &self,
        machine_id: &MachineId,
        request: SetIngressDoorsRequest,
    ) -> Result<IngressDoorsSet, RpcError>;
    /// Place or remove `machine_id`'s Private Access router for `request`.
    async fn set_private_access(
        &self,
        machine_id: &MachineId,
        request: SetPrivateAccessRequest,
    ) -> Result<PrivateAccessSet, RpcError>;
}

/// Everything the executor asks of a Machine.
pub trait MachineOperations: CopyLifecycle + DeployOperations {}

impl<T: CopyLifecycle + DeployOperations> MachineOperations for T {}

impl Session for Client {
    async fn redial(&self) -> Option<Result<(), RedialFailure>> {
        Some(self.redial_shared().await.map_err(|error| {
            let refused = matches!(
                error,
                ConnectError::IdentityMismatch { .. } | ConnectError::ClusterMismatch { .. }
            );
            if refused {
                RedialFailure::Refused(crate::connect::rpc_error(error))
            } else {
                RedialFailure::Failed
            }
        }))
    }

    fn entry(&self) -> Option<MachineId> {
        self.entry_machine()
    }
}

impl CopyLifecycle for Client {
    async fn service_containers(
        &self,
        service: &QualifiedService,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        let listed = self.listed_copies(service).await?;
        match listed.unanswered.into_iter().next() {
            Some(silent) => Err(naming_machine(
                crate::cluster::unanswered_by(&silent.name, silent.failure.error),
                &silent.failure.machine_id,
            )),
            None => Ok(listed.copies),
        }
    }

    async fn listed_copies(&self, service: &QualifiedService) -> Result<Listed, RpcError> {
        let mut client = self.clone();
        let machines = client.machines().await.map_err(RpcError::from)?;
        let listed = client
            .live_services_from(&machines, EnvironmentValues::Redacted)
            .await
            .map_err(RpcError::from)?
            .containers;
        listed_of(&machines, listed, service)
    }

    async fn servers_off(&self) -> BTreeSet<MachineId> {
        crate::lost::off(self).await
    }

    async fn listed_copies_on(
        &self,
        machines: &BTreeSet<MachineId>,
        service: &QualifiedService,
    ) -> Result<Listed, RpcError> {
        let answers = futures_util::future::join_all(machines.iter().map(|machine_id| {
            crate::cluster::list_on_machine(
                self.clone(),
                *machine_id,
                EnvironmentValues::Redacted,
                crate::connect::target_read_timeout(),
            )
        }))
        .await;
        let mut listed = PartialResult {
            successes: Vec::new(),
            failures: Vec::new(),
            omissions: Vec::new(),
        };
        for answer in answers {
            match answer {
                Ok(success) => listed.successes.push(success),
                Err(failure) => listed.failures.push(failure),
            }
        }
        if listed.failures.is_empty() {
            return listed_of(&[], listed, service);
        }
        // Only a failure needs the Machines: to name a gap, and to leave out one that
        // invites no call, as a listing of every Machine never asks it.
        let observed = self.clone().machines().await.map_err(RpcError::from)?;
        listed.failures.retain(|failure| {
            let invites = observed
                .iter()
                .find(|machine| machine.machine.id == failure.machine_id)
                .is_none_or(MachineObservation::invites_rpc);
            if !invites {
                listed.omissions.push(failure.machine_id);
            }
            invites
        });
        listed_of(&observed, listed, service)
    }

    async fn target_copies(
        &self,
        machine_id: &MachineId,
        service: &QualifiedService,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        let listed = self
            .clone()
            .call::<op::ListContainers>(
                ListContainersRequest {
                    observed: None,
                    environment: EnvironmentValues::Redacted,
                    namespace: Some(service.namespace.clone()),
                },
                Call::target_read(&MachineTarget::from(machine_id)),
            )
            .await;
        let listed = match listed {
            Ok(listed) => listed.containers,
            Err(error @ crate::connect::ConnectError::ListedUnanswered) => {
                return Err(naming_machine(
                    crate::cluster::unanswered_kept(error),
                    machine_id,
                ));
            }
            Err(error) => {
                return Err(named_by_entry(
                    self,
                    crate::cluster::unanswered_kept(error),
                    machine_id,
                )
                .await?);
            }
        };
        Ok(listed
            .into_iter()
            .filter(|observed| {
                observed.machine_id == *machine_id
                    && observed.kind == ContainerKind::ServiceContainer
                    && observed.identity() == *service
            })
            .collect())
    }

    async fn replicated_containers(&self) -> Result<Vec<ContainerObservation>, RpcError> {
        self.runtime_rows()
            .await
            .map(|view| view.containers().cloned().collect())
    }

    async fn containers_in_own_store(
        &self,
        machine_id: &MachineId,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        self.runtime_view(
            RuntimeChangesRequest {
                compact_machines: true,
            },
            Some(&MachineTarget::from(machine_id)),
        )
        .await
        .map(|view| view.containers().cloned().collect())
    }

    async fn ensure_container(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<(ContainerNow, Option<HealthVerdict>), RpcError> {
        self.ensure_settled(machine_id, want, None).await
    }

    async fn ensure_unsettled(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<EnsuredContainer, RpcError> {
        self.ensure_approved::<op::EnsureContainer>(machine_id, want, None)
            .await
    }

    async fn ensure_new(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<EnsuredContainer, RpcError> {
        self.ensure_created(machine_id, want, None).await
    }

    async fn check_new(&self, machine_id: &MachineId, want: ContainerWant) -> Result<(), RpcError> {
        self.check_container(machine_id, want, async |_: &ContainerWant| {
            Carried::default()
        })
        .await
    }

    async fn inspect_container(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
    ) -> Result<ContainerDetails, RpcError> {
        self.call_shared::<op::InspectContainer>(
            InspectContainerRequest {
                container_id: *container_id,
            },
            Call::once()
                .to(&MachineTarget::from(machine_id))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)
    }

    async fn restore_and_fence_handoff(
        &self,
        machine_id: &MachineId,
        run: &DeploymentLogId,
        (service, service_id): (&QualifiedService, Option<ployz_core::ServiceId>),
    ) -> Result<HandoffsRestored, RpcError> {
        restore_handoff_leased(self, machine_id, run, (service, service_id), None).await
    }

    async fn read_live_routes(
        &self,
        observer: Observer,
        questions: &[RouteQuestion],
        within: Duration,
    ) -> Result<LiveRoutesRead, RpcError> {
        let target = observer.machine().as_ref().map(MachineTarget::from);
        self.call_shared::<op::ReadLiveRoutes>(
            ReadLiveRoutesRequest {
                questions: questions.to_vec(),
                within_ms: u32::try_from(within.as_millis()).unwrap_or(u32::MAX),
            },
            Call::once()
                .toward(target.as_ref())
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)
    }
}

async fn prepare_volumes_leased(
    client: &Client,
    machine_id: &MachineId,
    specs: &[ployz_core::ServiceStorageSpec],
    deploy_lease: Option<ployz_core::DeployLease>,
) -> Result<ployz_core::PreparedVolumes, RpcError> {
    client
        .call_shared::<op::PrepareVolumes>(
            ployz_core::PrepareVolumesRequest {
                deploy_lease,
                specs: specs.to_vec(),
            },
            Call::once().to(&MachineTarget::from(machine_id)),
        )
        .await
        .map_err(crate::connect::rpc_error)
}

async fn update_container_limits_leased(
    client: &Client,
    machine_id: &MachineId,
    container_id: &ContainerId,
    spec: &ResolvedServiceSpec,
    deploy_lease: Option<ployz_core::DeployLease>,
) -> Result<ContainerLimitsUpdated, RpcError> {
    client
        .call_shared::<op::UpdateContainerLimits>(
            UpdateContainerLimitsRequest {
                container_id: *container_id,
                spec: spec.clone(),
                deploy_lease,
            },
            Call::once()
                .to(&MachineTarget::from(machine_id))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)
}

async fn update_container_placement_leased(
    client: &Client,
    machine_id: &MachineId,
    container_id: &ContainerId,
    spec: &ResolvedServiceSpec,
    deploy_lease: Option<ployz_core::DeployLease>,
) -> Result<ContainerPlacementUpdated, RpcError> {
    client
        .call_shared::<op::UpdateContainerPlacement>(
            UpdateContainerPlacementRequest {
                container_id: *container_id,
                spec: spec.clone(),
                deploy_lease,
            },
            Call::once()
                .to(&MachineTarget::from(machine_id))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)
}

async fn restore_handoff_leased(
    client: &Client,
    machine_id: &MachineId,
    run: &DeploymentLogId,
    (service, service_id): (&QualifiedService, Option<ployz_core::ServiceId>),
    deploy_lease: Option<ployz_core::DeployLease>,
) -> Result<HandoffsRestored, RpcError> {
    client
        .call_shared::<op::RestoreHandoff>(
            RestoreHandoffRequest {
                deploy_lease,
                run: run.clone(),
                service: service.clone(),
                service_id,
            },
            Call::once().to(&MachineTarget::from(machine_id)),
        )
        .await
        .map_err(|error| crate::cluster::answered_by(machine_id, error))
}

impl DeployOperations for Client {
    async fn mirror_volume(
        &self,
        machine_id: &MachineId,
        request: ployz_core::MirrorVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeMirrors, RpcError> {
        self.call_shared::<op::MirrorVolume>(
            request,
            Call::once().to(&MachineTarget::from(machine_id)),
        )
        .await
        .map_err(crate::connect::rpc_error)
    }

    async fn snapshot_volume(
        &self,
        machine_id: &MachineId,
        request: ployz_core::mirror::SnapshotVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeSnapshotTaken, RpcError> {
        self.call_shared::<op::SnapshotVolume>(
            request,
            Call::once().to(&MachineTarget::from(machine_id)),
        )
        .await
        .map_err(crate::connect::rpc_error)
    }

    async fn prepare_volumes(
        &self,
        machine_id: &MachineId,
        specs: &[ployz_core::ServiceStorageSpec],
    ) -> Result<ployz_core::PreparedVolumes, RpcError> {
        prepare_volumes_leased(self, machine_id, specs, None).await
    }

    async fn remove_volume(&self, id: &ObservedVolume) -> Result<(), RpcError> {
        self.remove_volume_on(id, false, None).await.map(drop)
    }

    async fn update_container_limits(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<ContainerLimitsUpdated, RpcError> {
        update_container_limits_leased(self, machine_id, container_id, spec, None).await
    }

    async fn update_container_placement(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<ContainerPlacementUpdated, RpcError> {
        update_container_placement_leased(self, machine_id, container_id, spec, None).await
    }

    async fn runs_global(
        &self,
        machine_id: &MachineId,
        slot: &SlotKey,
        spec: &ResolvedServiceSpec,
    ) -> Result<bool, RpcError> {
        Ok(self
            .retained_global_key(machine_id, slot, spec)
            .await?
            .is_some())
    }

    async fn ensure_image(
        &self,
        machine_id: &MachineId,
        spec: &ResolvedServiceSpec,
        auth: Option<SealedLogin>,
        holders: &ImageHolders,
    ) -> Result<ImagePulled, RpcError> {
        crate::image::pull_cluster_image(
            self,
            holders,
            machine_id,
            &spec.container.image,
            spec.container.pull_policy,
            auth,
        )
        .await
    }
}

impl ProxyPlacement for Client {
    async fn set_ingress_doors(
        &self,
        machine_id: &MachineId,
        request: SetIngressDoorsRequest,
    ) -> Result<IngressDoorsSet, RpcError> {
        Client::set_ingress_doors(self, machine_id, request).await
    }

    async fn set_private_access(
        &self,
        machine_id: &MachineId,
        request: SetPrivateAccessRequest,
    ) -> Result<PrivateAccessSet, RpcError> {
        Client::set_private_access(self, machine_id, request).await
    }
}

/// `listed`'s copies of `service`, keeping each Machine whose silence is a
/// [`crate::deploy::listing_gap`]. `machines` names every Machine that failed or was left
/// out; an answered error, any other silence, or a Machine `machines` lacks fails it.
fn listed_of(
    machines: &[MachineObservation],
    listed: PartialResult<Vec<ContainerObservation>, RpcError>,
    service: &QualifiedService,
) -> Result<Listed, RpcError> {
    let mut unanswered = Vec::new();
    for failure in listed.failures {
        match machines
            .iter()
            .find(|machine| machine.machine.id == failure.machine_id)
        {
            Some(machine) if crate::deploy::listing_gap(&failure.error) => {
                unanswered.push(Unanswered {
                    name: machine.machine.name.clone(),
                    message: crate::deploy::unanswered_message(machine, &failure.error),
                    failure,
                });
            }
            Some(_) | None => return Err(failure.error),
        }
    }
    if let Some(machine_id) = listed.omissions.iter().find(|machine_id| {
        omission_requires_observation(
            machines
                .iter()
                .find(|machine| machine.machine.id == **machine_id)
                .map(|machine| &machine.membership),
        )
    }) {
        return Err(RpcError::unavailable(format!(
            "container observation omitted {machine_id}"
        )));
    }
    let copies = listed
        .successes
        .into_iter()
        .flat_map(|success| success.value)
        .filter(|container| {
            container.kind == ContainerKind::ServiceContainer
                && container.namespace == service.namespace
                && container.resolved_spec.name == service.name
        })
        .collect();
    Ok(Listed {
        copies,
        unanswered,
        omitted: listed.omissions.into_iter().collect(),
    })
}

pub(in crate::deploy) fn omission_requires_observation(
    membership: Option<&MembershipObservation>,
) -> bool {
    membership.is_none_or(MembershipObservation::invites_rpc)
}

/// A Client whose Container changes carry a Deploy's or a drain's approvals to each
/// Server.
#[derive(Clone)]
pub struct Approved {
    pub client: Client,
    approvals: Arc<Approvals>,
    started: StartedReplicas,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartedReplica {
    pub machine: MachineId,
    pub service: ployz_core::ServiceName,
    pub container: ContainerId,
    pub replaces: Option<ContainerId>,
}

#[derive(Clone, Default)]
pub struct StartedReplicas(
    Arc<std::sync::Mutex<std::collections::BTreeMap<ContainerId, StartedReplica>>>,
);

impl StartedReplicas {
    pub fn all(&self) -> Vec<StartedReplica> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    fn note(&self, replica: StartedReplica) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(replica.container, replica);
    }
}

impl Approved {
    #[must_use]
    pub fn new(client: Client, approvals: Approvals) -> Self {
        Self {
            client,
            approvals: Arc::new(approvals),
            started: StartedReplicas::default(),
        }
    }

    /// Tell each Server serving a Service of the signed versions `plan` applies to it without
    /// making a copy, which no creation carries. A Server that can't record one, as an older
    /// one can't, only keeps accepting it, so that never stops the Deploy.
    pub(super) async fn apply_uncopied(&self, plan: &super::DeployPlan) {
        let copied = plan
            .operations()
            .iter()
            .filter_map(|operation| match operation {
                DeployOperation::RunContainer { spec, .. } => Some(&spec.name),
                DeployOperation::ReplaceContainer(replacement) => Some(&replacement.spec.name),
                DeployOperation::PrepareVolumes { .. }
                | DeployOperation::WaitHealthy { .. }
                | DeployOperation::StopContainer { .. }
                | DeployOperation::RemoveContainer { .. }
                | DeployOperation::UpdateContainer(_)
                | DeployOperation::StopHook { .. }
                | DeployOperation::RunHook { .. }
                | DeployOperation::RemoveVolume { .. } => None,
            })
            .collect();
        let uncopied = self.approvals.uncopied(&copied);
        let asks = uncopied
            .iter()
            .flat_map(|(service, versions)| {
                let serving = plan.serving(service);
                serving.into_iter().map(move |machine| (machine, versions))
            })
            .map(|(machine, versions)| async move {
                let applied = self
                    .client
                    .call_shared::<op::ApplyVersions>(
                        ApplyVersionsRequest {
                            versions: versions.clone(),
                        },
                        Call::once()
                            .to(&MachineTarget::from(&machine))
                            .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
                    )
                    .await;
                if let Err(error) = applied {
                    tracing::warn!(%error, %machine, "a Server didn't record an approval that makes no copy");
                }
            });
        futures_util::future::join_all(asks).await;
    }

    #[must_use]
    pub fn started_replicas(&self) -> StartedReplicas {
        self.started.clone()
    }

    fn note_started(
        &self,
        machine_id: &MachineId,
        replica: Option<NewReplica>,
        now: &ContainerNow,
        health: Option<&HealthVerdict>,
    ) {
        let (Some(replica), Some(observed)) = (replica, now.present()) else {
            return;
        };
        if matches!(health, None | Some(HealthVerdict::Healthy))
            && observed.deploy_label().as_ref() == Some(&replica.deploy)
        {
            self.started.note(StartedReplica {
                machine: *machine_id,
                service: replica.service,
                container: observed.container_id,
                replaces: replica.replaces,
            });
        }
    }
}

fn new_replica_service(want: &ContainerWant) -> Option<NewReplica> {
    let ContainerWant::Running {
        container: RunTarget::New(new),
        ..
    } = want
    else {
        return None;
    };
    if new.slot.kind != ContainerKind::ServiceContainer {
        return None;
    }
    Some(NewReplica {
        service: new.slot.service.clone(),
        deploy: new.deployment_id.clone()?,
        replaces: new.replaces,
    })
}

struct NewReplica {
    service: ployz_core::ServiceName,
    deploy: ployz_core::DeploymentLogId,
    replaces: Option<ContainerId>,
}

impl Session for Approved {
    async fn redial(&self) -> Option<Result<(), RedialFailure>> {
        self.client.redial().await
    }

    fn entry(&self) -> Option<MachineId> {
        self.client.entry()
    }
}

impl CopyLifecycle for Approved {
    async fn service_containers(
        &self,
        service: &QualifiedService,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        self.client.service_containers(service).await
    }

    async fn listed_copies(&self, service: &QualifiedService) -> Result<Listed, RpcError> {
        self.client.listed_copies(service).await
    }

    async fn servers_off(&self) -> BTreeSet<MachineId> {
        self.client.servers_off().await
    }

    async fn listed_copies_on(
        &self,
        machines: &BTreeSet<MachineId>,
        service: &QualifiedService,
    ) -> Result<Listed, RpcError> {
        self.client.listed_copies_on(machines, service).await
    }

    async fn target_copies(
        &self,
        machine_id: &MachineId,
        service: &QualifiedService,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        self.client.target_copies(machine_id, service).await
    }

    async fn replicated_containers(&self) -> Result<Vec<ContainerObservation>, RpcError> {
        self.client.replicated_containers().await
    }

    async fn containers_in_own_store(
        &self,
        machine_id: &MachineId,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        self.client.containers_in_own_store(machine_id).await
    }

    async fn ensure_container(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<(ContainerNow, Option<HealthVerdict>), RpcError> {
        let replica = new_replica_service(&want);
        let ensured = self
            .client
            .ensure_settled(machine_id, want, Some(&self.approvals))
            .await?;
        self.note_started(machine_id, replica, &ensured.0, ensured.1.as_ref());
        Ok(ensured)
    }

    async fn ensure_unsettled(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<EnsuredContainer, RpcError> {
        self.client
            .ensure_approved::<op::EnsureContainer>(machine_id, want, Some(&self.approvals))
            .await
    }

    async fn ensure_new(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<EnsuredContainer, RpcError> {
        self.client
            .ensure_created(machine_id, want, Some(&self.approvals))
            .await
    }

    async fn check_new(&self, machine_id: &MachineId, want: ContainerWant) -> Result<(), RpcError> {
        let approvals = &self.approvals;
        approvals.lease(machine_id)?;
        self.client
            .check_container(machine_id, want, async |want: &ContainerWant| {
                let carried: std::pin::Pin<Box<dyn Future<Output = Carried> + Send + '_>> =
                    Box::pin(approvals.carried(machine_id, want));
                carried.await
            })
            .await
    }

    async fn inspect_container(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
    ) -> Result<ContainerDetails, RpcError> {
        self.client
            .inspect_container(machine_id, container_id)
            .await
    }

    async fn restore_and_fence_handoff(
        &self,
        machine_id: &MachineId,
        run: &DeploymentLogId,
        (service, service_id): (&QualifiedService, Option<ployz_core::ServiceId>),
    ) -> Result<HandoffsRestored, RpcError> {
        let lease = self.approvals.lease(machine_id)?;
        restore_handoff_leased(&self.client, machine_id, run, (service, service_id), lease).await
    }

    async fn read_live_routes(
        &self,
        observer: Observer,
        questions: &[RouteQuestion],
        within: Duration,
    ) -> Result<LiveRoutesRead, RpcError> {
        self.client
            .read_live_routes(observer, questions, within)
            .await
    }
}

impl DeployOperations for Approved {
    async fn mirror_volume(
        &self,
        machine_id: &MachineId,
        mut request: ployz_core::MirrorVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeMirrors, RpcError> {
        request.deploy_lease = self.approvals.lease(machine_id)?;
        if let ployz_core::MirrorAsk::Land { signed, .. } = &mut request.ask {
            let carry = async |want: &ContainerWant| {
                let carried: std::pin::Pin<Box<dyn Future<Output = Carried> + Send + '_>> =
                    Box::pin(self.approvals.carried(machine_id, want));
                carried.await
            };
            let want = signed.want.clone();
            **signed = Box::pin(self.client.ensure_request(want, carry)).await?;
        }
        self.client.mirror_volume(machine_id, request).await
    }

    async fn snapshot_volume(
        &self,
        machine_id: &MachineId,
        mut request: ployz_core::mirror::SnapshotVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeSnapshotTaken, RpcError> {
        request.deploy_lease = self.approvals.lease(machine_id)?;
        self.client.snapshot_volume(machine_id, request).await
    }

    async fn prepare_volumes(
        &self,
        machine_id: &MachineId,
        specs: &[ployz_core::ServiceStorageSpec],
    ) -> Result<ployz_core::PreparedVolumes, RpcError> {
        prepare_volumes_leased(
            &self.client,
            machine_id,
            specs,
            self.approvals.lease(machine_id)?,
        )
        .await
    }

    async fn remove_volume(&self, id: &ObservedVolume) -> Result<(), RpcError> {
        let lease = self.approvals.lease(&id.id.machine_id)?;
        self.client
            .remove_volume_on(id, false, lease)
            .await
            .map(drop)
    }

    async fn update_container_limits(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<ContainerLimitsUpdated, RpcError> {
        let lease = self.approvals.lease(machine_id)?;
        update_container_limits_leased(&self.client, machine_id, container_id, spec, lease).await
    }

    async fn update_container_placement(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<ContainerPlacementUpdated, RpcError> {
        let lease = self.approvals.lease(machine_id)?;
        update_container_placement_leased(&self.client, machine_id, container_id, spec, lease).await
    }

    async fn runs_global(
        &self,
        machine_id: &MachineId,
        slot: &SlotKey,
        spec: &ResolvedServiceSpec,
    ) -> Result<bool, RpcError> {
        self.client.runs_global(machine_id, slot, spec).await
    }

    async fn ensure_image(
        &self,
        machine_id: &MachineId,
        spec: &ResolvedServiceSpec,
        auth: Option<SealedLogin>,
        holders: &ImageHolders,
    ) -> Result<ImagePulled, RpcError> {
        self.client
            .ensure_image(machine_id, spec, auth, holders)
            .await
    }
}

trait MachineCallsExt {
    async fn ensure_settled(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
        approvals: Option<&Approvals>,
    ) -> Result<(ContainerNow, Option<HealthVerdict>), RpcError>;

    async fn ensure_created(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
        approvals: Option<&Approvals>,
    ) -> Result<EnsuredContainer, RpcError>;

    async fn ensure_approved<R>(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
        approvals: Option<&Approvals>,
    ) -> Result<EnsuredContainer, RpcError>
    where
        R: ployz_core::Rpc<
                Request = ployz_core::EnsureContainerRequest,
                Response = EnsuredContainer,
            >;

    async fn prepare_new(
        &self,
        machine_id: &MachineId,
        new: &mut ployz_core::NewContainer,
    ) -> Result<(), RpcError>;

    async fn retained_global_key(
        &self,
        machine_id: &MachineId,
        slot: &SlotKey,
        spec: &ResolvedServiceSpec,
    ) -> Result<Option<CreationKey>, RpcError>;
}

impl MachineCallsExt for Client {
    /// [`CopyLifecycle::ensure_container`], carrying what `approvals` hand the Server.
    async fn ensure_settled(
        &self,
        machine_id: &MachineId,
        mut want: ContainerWant,
        approvals: Option<&Approvals>,
    ) -> Result<(ContainerNow, Option<HealthVerdict>), RpcError> {
        if let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &mut want
        {
            self.prepare_new(machine_id, new).await?;
        }
        self.ensure_approved::<op::EnsureContainer>(machine_id, want, approvals)
            .await?
            .into_settled()
    }

    /// [`CopyLifecycle::ensure_new`], carrying what `approvals` hand the Server.
    async fn ensure_created(
        &self,
        machine_id: &MachineId,
        mut want: ContainerWant,
        approvals: Option<&Approvals>,
    ) -> Result<EnsuredContainer, RpcError> {
        let mut pinned = false;
        if let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &mut want
        {
            self.prepare_new(machine_id, new).await?;
            pinned = new.image_id.is_some();
        }
        if pinned {
            self.ensure_approved::<op::EnsurePinnedContainer>(machine_id, want, approvals)
                .await
        } else {
            self.ensure_approved::<op::EnsureContainer>(machine_id, want, approvals)
                .await
        }
    }

    /// Send `want` on route `R` with what `approvals` hand the Server, and keep the
    /// verified build it issued for a Service the change creates.
    async fn ensure_approved<R>(
        &self,
        machine_id: &MachineId,
        mut want: ContainerWant,
        approvals: Option<&Approvals>,
    ) -> Result<EnsuredContainer, RpcError>
    where
        R: ployz_core::Rpc<
                Request = ployz_core::EnsureContainerRequest,
                Response = EnsuredContainer,
            >,
    {
        let created = if let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &mut want
        {
            Some(new.slot.service.clone())
        } else {
            None
        };
        // Boxed as a trait object so the Store and Cloud reads behind a kept version stay
        // out of the type of every Deploy future, which would otherwise outgrow the
        // compiler's recursion limit when the napi SDK checks it is Send.
        if let Some(approvals) = approvals {
            approvals.lease(machine_id)?;
        }
        let carry = async |want: &ContainerWant| match approvals {
            Some(approvals) => {
                let carried: std::pin::Pin<Box<dyn Future<Output = Carried> + Send + '_>> =
                    Box::pin(approvals.carried(machine_id, want));
                carried.await
            }
            None => Carried::default(),
        };
        let ensured = self.ensure::<R>(machine_id, want, carry).await?;
        if let (
            Some(service),
            EnsuredContainer::Ensured {
                verified: Some(verified),
                ..
            },
            Some(approvals),
        ) = (&created, &ensured, approvals)
        {
            approvals.note_issued(service, *verified);
        }
        Ok(ensured)
    }

    /// A retained Global's key for a new creation, so a retry lands on the Container
    /// already there.
    async fn prepare_new(
        &self,
        machine_id: &MachineId,
        new: &mut ployz_core::NewContainer,
    ) -> Result<(), RpcError> {
        if let Some(key) = self
            .retained_global_key(machine_id, &new.slot, &new.resolved_spec)
            .await?
        {
            new.slot.creation_key = key;
        }
        Ok(())
    }

    /// The creation key of a retained Global replacement that a retry replans as a run,
    /// so the run starts that Container rather than making a second one.
    async fn retained_global_key(
        &self,
        machine_id: &MachineId,
        slot: &SlotKey,
        spec: &ResolvedServiceSpec,
    ) -> Result<Option<CreationKey>, RpcError> {
        if !SlotPolicy::of(slot.kind, &spec.mode).keyed_by_spec()
            || slot.creation_key.as_str() != crate::cluster::global_creation_key(spec)
        {
            return Ok(None);
        }
        Ok(self
            .clone()
            .call::<op::ListContainers>(
                ListContainersRequest {
                    observed: None,
                    environment: EnvironmentValues::Included,
                    namespace: Some(slot.namespace.clone()),
                },
                Call::target_read(&MachineTarget::from(machine_id)),
            )
            .await
            .map_err(|error| crate::cluster::answered_by(machine_id, error))?
            .containers
            .into_iter()
            .find_map(|container| {
                (container.machine_id == *machine_id
                    && container.kind == slot.kind
                    && container.namespace == slot.namespace
                    && container.resolved_spec == *spec)
                    .then(|| container.creation_key().map(str::to_owned))
                    .flatten()
            })
            .and_then(|key| CreationKey::try_from(key).ok()))
    }
}

/// How a new Container's slot is keyed. A Global Service Container is keyed by
/// its spec, so a retry or another run lands on the Container already there;
/// every other Container is keyed by the run that creates it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::deploy) enum SlotPolicy {
    BySpec,
    PerRun,
}

impl SlotPolicy {
    pub(in crate::deploy) fn of(kind: ContainerKind, mode: &ployz_core::ServiceMode) -> Self {
        if kind == ContainerKind::ServiceContainer && *mode == ployz_core::ServiceMode::Global {
            Self::BySpec
        } else {
            Self::PerRun
        }
    }

    pub(in crate::deploy) fn keyed_by_spec(self) -> bool {
        self == Self::BySpec
    }

    /// The slot of a new Container of `spec`. `per_run` names it when the spec does not.
    pub(in crate::deploy) fn slot(
        self,
        namespace: &Namespace,
        kind: ContainerKind,
        spec: &ResolvedServiceSpec,
        replacing: Option<ContainerId>,
        per_run: impl FnOnce() -> CreationKey,
    ) -> SlotKey {
        let creation_key = match self {
            Self::BySpec => {
                let key = crate::cluster::global_creation_key(spec);
                // Explicit replacement can overlap even an identical spec.
                let key = match replacing {
                    Some(old) => format!("{key}:replace:{old}"),
                    None => key,
                };
                CreationKey::try_from(key).expect("creation keys stay within 512 bytes")
            }
            Self::PerRun => per_run(),
        };
        SlotKey {
            namespace: namespace.clone(),
            service: spec.name.clone(),
            kind,
            creation_key,
        }
    }
}

/// The Machine that answered `error`, for a failure sentence that names the Server.
pub(in crate::deploy) fn naming_machine(mut error: RpcError, machine_id: &MachineId) -> RpcError {
    if let serde_json::Value::Object(details) = &mut error.details {
        details.insert("machine_id".into(), serde_json::json!(machine_id));
    } else {
        error.details = serde_json::json!({ "machine_id": machine_id });
    }
    error
}

#[cfg(test)]
mod progress_tests;
