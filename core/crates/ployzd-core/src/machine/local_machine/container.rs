//! Machine-local container admission and creation.
//!
//! Creating a Service Container or hook, or preparing its storage, rechecks
//! placement against fresh local evidence and is refused when this Machine is
//! ineligible or unknown. Starting, stopping and removing existing Containers stay
//! available, and editing Machine Labels evicts nothing.

use crate::machine::{LocalMachineRecord, has_cluster_identity};
use ployz_core::ServerPhase;
use ployz_core::authority::MismatchField;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use tracing::Instrument as _;

use ployz_core::{
    AnonymousVolumes, AwaitPeerPullSentRequest, ContainerId, ContainerKind, ContainerLimitsUpdated,
    ContainerLocator, ContainerNow, ContainerObservation, ContainerPlacementUpdated,
    ContainerRefusal, ContainerRefusalReason, ContainerRuntimeObservation, ContainerWant,
    CopyRotation, DockerVolumeName, Drain, EnsuredContainer, ImageIngestOpened, ImageIngestReason,
    ImagePulled, ImagesRemoved, KeptVolumes, KeptVolumesRemoved, ListKeptVolumesRequest,
    LocalMachinePhase, MachineStorageObservation, Namespace, NewContainer, PeerPullSent,
    PruneImagesRequest, PullImageFromMachineRequest, PullImageRequest, QualifiedService,
    RemoveKeptVolumesRequest, ReservedKind, ResolvedServiceSpec, RotationTarget, RpcError,
    RunRotation, RunTarget, Start, StopOptions, VolumeGen, VolumeRemoved,
};
use ployz_core::{
    AnswerWhen, ContainerRun, DeploymentLogId, Gen, HealthFailure, HealthPoll, HealthVerdict,
    HealthcheckSpec, ReadyWait, SETTLE_INSPECT_GRACE, health_monitor, settle_deadline,
};

use super::super::ingress::{admit_door, admit_router, admit_unreserved};
use super::{
    AdmittedSpec, Error, LocalMachine, Scope, SwitchGuard,
    turns::{ExclusiveTurn, Installed, ServiceTurn},
};
use crate::docker::{
    ClusterServices, ContainerCreated, ContainerRequest, ContainerRuntime, Handoff, ImageIngest,
    RotationTurn, SweepPressure, Withdrawal, same_creation,
};
use crate::docker_image::{Credential, ImagePull};
use crate::host_facts::{STORAGE_OBSERVATION_TIMEOUT, local_storage};
use crate::images::DoorSpecs;
use ployz_decide::handoff::{self, RunEffect, StopBy};
use ployz_decide::rotation::{RotationWant, in_rotation, in_rotation_refusal};
use ployz_decide::volume_delete::{Designated, VolumeDelete, volume_delete};

const IMAGE_SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);
const IMAGE_SWEEP_LIMIT: Duration = Duration::from_secs(60);

/// A settle inspects local Docker, so a short poll costs little and sets how late a
/// verdict is seen. Remote health waits keep `HEALTH_POLL_INTERVAL`.
const SETTLE_POLL: Duration = Duration::from_millis(25);

/// Reading a copy's sockets is cheap, so a short poll costs little and sets how late
/// an idle copy is seen.
const DRAIN_POLL: Duration = Duration::from_millis(20);
/// How often a stop Docker's client gave up on reads whether the Container still runs.
const STOP_POLL: Duration = Duration::from_secs(2);
/// How long such a stop keeps its slot at most, so a Docker that never ends the stop
/// can't hold one forever.
const STOP_WAIT: Duration = Duration::from_secs(120);

/// How long an idle copy stays withdrawn before its stop, so every Server's Internal
/// DNS stops answering it first: a withdrawal reached them 0.3 to 0.72 s later on a
/// Boat Cluster (#3688). A lookup before then still gets the old address, and a
/// client that connects to it after the stop hangs until its connect times out.
const WITHDRAWAL_PROPAGATION: Duration = Duration::from_secs(1);

/// How long a stopped container's `json-file` log outlives its stop, so the Collector
/// reads the last lines before removal deletes the file. A container the Collector never
/// opened lost 70 to 90% of its lines at 0 s and none at 1 s or 2 s.
const LOG_READ_GRACE: Duration = Duration::from_secs(2);

fn log_read_remaining(
    exited_at: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> Duration {
    let since_exit = exited_at
        .and_then(|exited_at| (now - exited_at).to_std().ok())
        .unwrap_or(Duration::ZERO);
    LOG_READ_GRACE.saturating_sub(since_exit)
}

fn log_read_wait(
    exited_at: Option<chrono::DateTime<chrono::Utc>>,
    log_path: Option<&std::path::Path>,
    now: chrono::DateTime<chrono::Utc>,
) -> Duration {
    if let Some(path) = log_path
        && let Ok(meta) = std::fs::metadata(path)
        && meta.len() == 0
    {
        let mut rotated = path.as_os_str().to_os_string();
        rotated.push(".1");
        let mut rotated_gz = rotated.clone();
        rotated_gz.push(".gz");
        if !std::path::Path::new(&rotated).exists() && !std::path::Path::new(&rotated_gz).exists() {
            return Duration::ZERO;
        }
    }
    log_read_remaining(exited_at, now)
}

/// Whether the container ran a Service's process, whose last lines a removal must not
/// cut off. A failed start's lines are the ones that say why it did not come up, so the
/// drain does not matter. A hook's output reaches its caller in the reply, and a
/// container Docker never started has no lines.
fn has_logs_to_read(observed: &ContainerObservation) -> bool {
    observed.kind == ContainerKind::ServiceContainer && !never_started(observed)
}

/// Where a test holds an `ensure_container` call so a Leave can run against it.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnsurePausePoint {
    /// Before any Docker work.
    BeforeWork,
    /// After the copy was created and started, before its health settles.
    BeforeSettle,
}

/// A hold on `ensure_container`: the call signals `reached` at `point` and continues
/// once `release` is notified.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
pub struct EnsurePause {
    pub point: EnsurePausePoint,
    pub reached: Arc<tokio::sync::Notify>,
    pub release: Arc<tokio::sync::Notify>,
}

#[cfg(any(test, feature = "test-support"))]
static SETTLES: std::sync::Mutex<std::collections::BTreeMap<ContainerId, usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Each copy a Settled creation found Healthy: the Deploy run that asked, and the
/// Docker run it saw.
#[derive(Clone, Default)]
pub(super) struct SettledCreations(
    Arc<std::sync::Mutex<std::collections::BTreeMap<ContainerId, (DeploymentLogId, ContainerRun)>>>,
);

impl SettledCreations {
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn is_shared_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Why the cut's Container half left the root a writer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CutRefusal {
    Busy,
    /// A newer lane raised the floor above the cut's `gen`.
    Stale(VolumeGen),
    /// The named Container runs on the root beside the one the cut may stop.
    Held(String),
    /// The one Container the cut may stop no longer runs, and no cut at this `gen`
    /// stopped it.
    Stopped,
}

/// This Machine's own copies of the mounted names, in name order, up to the first it
/// couldn't read.
struct MountInspection<'a> {
    held: Vec<(&'a DockerVolumeName, HeldCopy)>,
    unread: Option<Error>,
}

struct HeldCopy {
    copy: Option<ployz_core::VolumeCopy>,
    /// This Machine forgot a copy, so the data lives elsewhere however late the view.
    forgot: bool,
    birth: Option<ployz_core::VolumeBirth>,
}

impl LocalMachine {
    pub(crate) fn inventory_record(&self) -> Result<Arc<LocalMachineRecord>, Error> {
        let record = self.record();
        let assignments = record.assignments();
        if record.phase() != LocalMachinePhase::Participating
            || !assignments.iter().any(|machine| machine.id == record.id())
            || record.conflicts().next().is_some()
            || (assignments.len() == 1
                && record.ever_had_peers()
                && record.removed_members().is_empty())
        {
            return Err(Error::Unavailable("no undisputed active membership"));
        }
        if assignments.len() > 1 {
            let view = self
                .machines
                .as_ref()
                .and_then(crate::owners::MachineView::current)
                .ok_or(Error::Unavailable("peer profiles unavailable"))?;
            if !view.incomplete_ids.is_empty()
                || !view.conflicts.is_empty()
                || assignments.iter().any(|member| {
                    view.get(&member.id).is_none_or(|profile| {
                        profile.id != member.id || !record.accepts_machine(profile)
                    })
                })
            {
                return Err(Error::Unavailable("incomplete peer profiles"));
            }
        }
        Ok(record)
    }

    pub(crate) fn check_inventory_record(&self, before: &LocalMachineRecord) -> Result<(), Error> {
        let now = self.inventory_record()?;
        if now.assignments() != before.assignments()
            || now.removed_members() != before.removed_members()
        {
            return Err(Error::Unavailable(
                "membership changed during peer inspection",
            ));
        }
        Ok(())
    }

    /// Return fresh local storage evidence for container admission and Global reconciliation.
    pub(crate) async fn observe_storage(&self) -> Option<MachineStorageObservation> {
        local_storage(&self.zpool, STORAGE_OBSERVATION_TIMEOUT).await
    }

    /// Recheck the complete local placement and secure all provisioned Volumes before applications start.
    ///
    /// Holds the switch lock, as a Forget does, from before its claims through
    /// provisioning, so no Forget lands between the read of the forgotten record and
    /// the read of the copy.
    pub async fn prepare_volumes(
        &self,
        specs: Vec<ployz_core::ServiceStorageSpec>,
    ) -> Result<ployz_core::PreparedVolumes, Error> {
        use ployz_core::RawVolumeSource;
        let switch = self.lock_switch().await?;
        self.finish_mutation(move |local| async move {
            let _switch = switch;
            let containers = local.docker()?;
            let record = local.record();
            let machine = record.cluster_machine().ok_or(Error::NotParticipating)?;
            let arriving: Vec<_> = specs
                .iter()
                .flat_map(|spec| {
                    spec.volume_graph()
                        .mounted_volumes()
                        .filter_map(|volume| volume.source.managed_docker_volume_name())
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .collect();
            for name in &arriving {
                local.open_preview_arrival(name).await?;
            }
            let storage = local.observe_storage().await;
            let mut requested = std::collections::BTreeMap::new();
            let mut mounted = std::collections::BTreeMap::new();
            for spec in &specs {
                crate::docker::require_eligible(ployz_core::storage_placement_eligibility(
                    spec,
                    machine,
                    storage.as_ref(),
                ))?;
                for volume in spec.volume_graph().mounted_provisioned_volumes() {
                    let RawVolumeSource::Provisioned {
                        name,
                        maximum_bytes,
                        ..
                    } = volume.source.kind()
                    else {
                        unreachable!("provisioned iterator")
                    };
                    mounted.entry(name.clone()).or_insert(volume);
                    if let Some(existing) = requested.insert(name.clone(), *maximum_bytes)
                        && existing != *maximum_bytes
                    {
                        return Err(ployz_core::StorageCapacityError::VolumeSizeConflict {
                            name: name.clone(),
                        }
                        .into_rpc_error()
                        .into());
                    }
                }
            }
            containers
                .volumes()
                .validate_provisioned_volumes(&machine.id, &specs)
                .await?;
            let inspection = local.inspect_mounts(containers, &mounted).await;
            local
                .admit_plain_mounts(&machine.id, inspection, None)
                .await?;
            let names: Vec<ployz_core::DockerVolumeName> = local
                .plugin()
                .call(crate::volume_copy::STORAGE_PREPARE_ROUTE, &requested)
                .await?;
            containers
                .volumes()
                .ensure_provisioned_volumes(&machine.id, &specs)
                .await?;
            Ok(ployz_core::PreparedVolumes { names })
        })
        .await
    }

    async fn inspect_mounts<'a>(
        &self,
        containers: &ContainerRuntime,
        mounted: &'a std::collections::BTreeMap<DockerVolumeName, &ployz_core::ServiceVolume>,
    ) -> MountInspection<'a> {
        let mut inspection = MountInspection {
            held: Vec::new(),
            unread: None,
        };
        for (name, volume) in mounted {
            match self.held_copy(containers, name, volume).await {
                Ok(held) => inspection.held.push((name, held)),
                Err(error) => {
                    inspection.unread = Some(error);
                    break;
                }
            }
        }
        inspection
    }

    async fn held_copy(
        &self,
        containers: &ContainerRuntime,
        name: &DockerVolumeName,
        volume: &ployz_core::ServiceVolume,
    ) -> Result<HeldCopy, Error> {
        let forgot = containers.lifecycle().forgot_here(volume).await?;
        Ok(HeldCopy {
            copy: self.local_copy(name).await?,
            forgot,
            birth: volume.source.birth().cloned(),
        })
    }

    pub(super) async fn local_copy(
        &self,
        name: &DockerVolumeName,
    ) -> Result<Option<ployz_core::VolumeCopy>, Error> {
        let held: ployz_core::VolumeCopyView = self
            .plugin()
            .call(
                crate::volume_copy::VOLUME_INSPECT_ROUTE,
                &ployz_core::InspectVolumeCopyRequest {
                    name: name.clone(),
                    prove: true,
                },
            )
            .await?;
        crate::mesh_peer::proven_copy(held)
    }

    /// A plain Deploy mounts each name only on its writer: this Machine's writable root,
    /// or nothing at all while no other Machine holds a copy. The copies elsewhere are read
    /// once, after `inspection`, and a refusal answers before a mount left unread.
    async fn admit_plain_mounts(
        &self,
        me: &ployz_core::MachineId,
        MountInspection { held, unread }: MountInspection<'_>,
        admitted_by: Option<&super::AdmittedBy>,
    ) -> Result<(), Error> {
        use ployz_core::{CopyRole, KnownCopy, SwitchError, VolumeCopy};
        if held.is_empty() {
            return unread.map_or(Ok(()), Err);
        }
        let record = self.inventory_record()?;
        let machine_name = |id: &ployz_core::MachineId| {
            record
                .assignments()
                .iter()
                .find(|machine| machine.id == *id)
                .map(|machine| machine.name.clone())
                .ok_or(Error::Unavailable("unknown Volume owner"))
        };
        for (name, held) in held {
            let HeldCopy {
                copy,
                forgot,
                birth,
            } = held;
            let expected = ployz_core::VolumeOrigin::expected(birth.as_ref(), name)
                .map_err(|_| Error::Unavailable("invalid Volume birth"))?;
            if let Some(VolumeCopy::Root { origin, .. }) = &copy
                && origin.unwrap_or_else(|| ployz_core::VolumeOrigin::legacy(name)) != expected
            {
                return Err(Error::Unavailable("local Volume holds a different origin"));
            }
            let mut elsewhere = Vec::new();
            for (owner, other) in self.peer_copies(name).await? {
                let role = match other {
                    VolumeCopy::Root {
                        readonly: false, ..
                    } => CopyRole::Writer,
                    VolumeCopy::Root { readonly: true, .. } => CopyRole::Switching,
                    VolumeCopy::Slot {
                        readonly: true,
                        origin,
                        ..
                    } if origin.unwrap_or_else(|| ployz_core::VolumeOrigin::legacy(name))
                        == expected =>
                    {
                        CopyRole::Slot
                    }
                    VolumeCopy::Slot { readonly: true, .. } => {
                        return Err(Error::Unavailable("a remote slot holds a different origin"));
                    }
                    VolumeCopy::Slot {
                        readonly: false, ..
                    } => return Err(Error::Unavailable("a remote slot may still be writable")),
                };
                elsewhere.push(KnownCopy {
                    machine: machine_name(&owner)?,
                    role,
                });
            }
            self.check_inventory_record(&record)?;
            if matches!(
                copy,
                Some(VolumeCopy::Root {
                    readonly: false,
                    ..
                })
            ) && elsewhere.iter().any(|other| other.role != CopyRole::Slot)
            {
                return Err(Error::Unavailable(
                    "another Server may still write this Volume",
                ));
            }
            let admitted = if copy.is_none() && (forgot || !record.removed_members().is_empty()) {
                Err(SwitchError::NoWriter)
            } else {
                ployz_core::admit_plain_mount(copy.as_ref(), &elsewhere)
            };
            match admitted {
                Ok(()) if copy.is_none() => {
                    if birth.is_none_or(|birth| birth.adopts.is_some()) {
                        return Err(Error::Unavailable(
                            "a new Volume needs an approved fresh birth",
                        ));
                    }
                    if admitted_by.is_none_or(|by| by.admission() != ployz_core::Admission::Signed)
                    {
                        self.scope_now()?.full()?;
                    }
                }
                Ok(()) => {}
                Err(SwitchError::NoWriter) => {
                    // This Server's own slot is a copy Restore can name, beside any elsewhere.
                    let mut copies = elsewhere;
                    if let Some(ployz_core::VolumeCopy::Slot { .. }) = copy {
                        copies.push(KnownCopy {
                            machine: machine_name(me)?,
                            role: CopyRole::Slot,
                        });
                    }
                    return Err(SwitchError::NoWriter
                        .rpc_error(ployz_core::no_writer_observation(
                            ployz_core::Namespace::declared_volume_name(name)
                                .unwrap_or(name.as_str()),
                            &copies,
                        ))
                        .into());
                }
                Err(reason) => {
                    return Err(reason
                        .rpc_error(format!(
                            "Volume {name} is mid-run on this Machine; wait for the run to finish"
                        ))
                        .into());
                }
            }
        }
        unread.map_or(Ok(()), Err)
    }

    /// Create a container after storage admission and deferred Machine-local validation.
    ///
    /// # Errors
    ///
    /// Returns when local state, networking, storage, or Docker cannot safely create the
    /// requested container.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn create_container(
        &self,
        kind: ContainerKind,
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
        creation_key: Option<String>,
        deployment_id: Option<ployz_core::DeploymentLogId>,
        registry_auth: Option<ployz_core::RegistryAuth>,
    ) -> Result<ContainerCreated, Error> {
        let admitted = AdmittedSpec::test_signed(namespace, spec);
        self.create_container_for_test(
            kind,
            namespace,
            spec,
            creation_key,
            admitted,
            (deployment_id, registry_auth),
        )
        .await
    }

    /// [`Self::create_container`] under `admitted`, for a test that needs a Container
    /// another key made.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn create_container_for_test(
        &self,
        kind: ContainerKind,
        namespace: &Namespace,
        spec: &ResolvedServiceSpec,
        creation_key: Option<String>,
        admitted: AdmittedSpec,
        (deployment_id, registry_auth): (
            Option<ployz_core::DeploymentLogId>,
            Option<ployz_core::RegistryAuth>,
        ),
    ) -> Result<ContainerCreated, Error> {
        let (namespace, spec) = (namespace.clone(), spec.clone());
        let service = QualifiedService::new(namespace.clone(), spec.name.clone());
        self.finish_create(&service, move |local| async move {
            local
                .create_container_admitted(CreationFacts {
                    kind,
                    namespace: &namespace,
                    spec: &spec,
                    creation_key: creation_key
                        .unwrap_or_else(|| format!("test:{}", ployz_core::MachineId::random())),
                    deployment_id,
                    r#gen: Gen::FIRST,
                    image: ImagePull::Policy(Credential::Auth(registry_auth.as_ref())),
                    admitted,
                    replaces: None,
                })
                .await
        })
        .await
    }

    /// Start one local container holding its Service's claim, and `switch` until the start
    /// ends, even when the caller stops waiting.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable, admission is busy, or Docker cannot start the
    /// container.
    pub async fn start_container(
        &self,
        container_id: ContainerId,
        switch: Option<SwitchGuard>,
        acting: Option<DeploymentLogId>,
    ) -> Result<Option<ContainerRefusal>, Error> {
        let service = self.service_of(&container_id).await?;
        self.finish_service(&service.clone(), move |local| async move {
            let _switch = switch;
            if let Some(refusal) =
                restored_start(&local, &service, &container_id, acting.as_ref()).await?
            {
                return Ok(Some(refusal));
            }
            local
                .start_kept(local.docker()?, &container_id, acting.as_ref())
                .await?;
            Ok(None)
        })
        .await
    }

    pub(super) async fn refuse_without_pool(&self) -> Result<(), Error> {
        if !crate::host_facts::held_pool_gone(&self.zpool, STORAGE_OBSERVATION_TIMEOUT).await {
            return Ok(());
        }
        let mut missing = ployz_core::StorageCapacityError::PoolMissing.into_rpc_error();
        "This Server's storage pool is missing, so the Container's Volume can't mount. Reconnect its disk, then start it again".clone_into(&mut missing.message);
        Err(Error::StoragePreparation(missing))
    }

    /// The Service `container_id` is a copy of, as its labels say.
    pub(super) async fn service_of(
        &self,
        container_id: &ContainerId,
    ) -> Result<QualifiedService, Error> {
        Ok(self
            .docker()?
            .observation()
            .inspect_managed(container_id, &self.record().id())
            .await?
            .identity())
    }

    pub(crate) async fn place_holder_image(
        &self,
        spec: ResolvedServiceSpec,
        admitted: AdmittedSpec,
        recorded: Option<String>,
        login: Option<ployz_core::SealedLogin>,
    ) -> Result<PlacedHolder, Error> {
        if !admitted.signed() {
            return Err(crate::docker::Error::Unsigned.into());
        }
        self.finish_shared(move |local| async move {
            let docker = local.docker()?;
            let images = docker.images();
            let (image, policy) = (&spec.container.image, spec.container.pull_policy);
            let id = match (admitted.preview_image(), admitted.pin(), recorded) {
                // A preview's admission pulled and inspected its image once: its checks
                // read that ID, so the Create runs it and nothing pulls the tag again.
                (Some(preview), _, _) => preview.id().to_owned(),
                (None, Some(resolved), Some(recorded)) if resolved.as_str() != recorded => {
                    return Err(crate::docker::Error::PlacedImageDisagrees {
                        recorded,
                        resolved: resolved.as_str().to_owned(),
                    }
                    .into());
                }
                (None, Some(resolved), _) => images.placed(resolved.as_str()).await?,
                (None, None, Some(id)) => images.placed(&id).await?,
                (None, None, None) => {
                    let credential = match &login {
                        Some(login) => Credential::Sealed {
                            login,
                            sealing: docker.sealing(),
                        },
                        None => Credential::Auth(None),
                    };
                    images.place(image, policy, credential).await?
                }
            };
            Ok(PlacedHolder { admitted, id })
        })
        .await
    }

    /// A Writer's start: create its Container when absent, then start it, all under the
    /// create lock, with the start also under its Service's claim. A floor raised above
    /// `gen` starts nothing, since the newer lane may have started its own holder of the
    /// Volume already. A cut takes the create lock too, so one ordered after the check
    /// waits and sees this holder running. A Create runs the image `placed` before the
    /// promote, and pulls nothing.
    ///
    /// # Errors
    ///
    /// Returns when the floor cannot be read, or Docker cannot create or start the
    /// Container.
    pub(crate) async fn start_volume_holder(
        &self,
        start: Start,
        name: DockerVolumeName,
        r#gen: VolumeGen,
        placed: Option<PlacedHolder>,
    ) -> Result<Result<(), VolumeGen>, Error> {
        self.volume_holder(start, name, r#gen, placed, true).await
    }

    /// [`Self::start_volume_holder`]'s create alone: the Container is made and left
    /// stopped. A preview's Writer start makes it before the promote, so whatever refuses
    /// the Container refuses it with the copy as it was.
    ///
    /// # Errors
    ///
    /// As [`Self::start_volume_holder`].
    pub(crate) async fn create_volume_holder(
        &self,
        start: Start,
        name: DockerVolumeName,
        r#gen: VolumeGen,
        placed: Option<PlacedHolder>,
    ) -> Result<Result<(), VolumeGen>, Error> {
        self.volume_holder(start, name, r#gen, placed, false).await
    }

    async fn volume_holder(
        &self,
        start: Start,
        name: DockerVolumeName,
        r#gen: VolumeGen,
        placed: Option<PlacedHolder>,
        run: bool,
    ) -> Result<Result<(), VolumeGen>, Error> {
        let service = match &start {
            Start::Kept { container_id } => self.service_of(container_id).await?,
            Start::Create {
                namespace,
                resolved_spec,
                ..
            } => QualifiedService::new(namespace.clone(), resolved_spec.name.clone()),
        };
        self.finish_create(&service.clone(), move |local| async move {
            let containers = local.docker()?;
            if let Err(floor) = containers
                .lifecycle()
                .floor_turn()
                .await
                .admit(&name, r#gen)
                .await?
            {
                return Ok(Err(floor));
            }
            let container_id = match start {
                Start::Kept { container_id } => {
                    if run {
                        let turn = local.service_turn(&service).await?;
                        turn.start_kept(containers, &container_id, None).await?;
                    }
                    return Ok(Ok(()));
                }
                Start::Create {
                    namespace,
                    resolved_spec,
                    creation_key,
                    r#gen: copy_gen,
                    ..
                } => {
                    let PlacedHolder { admitted, id } = placed.ok_or_else(unadmitted)?;
                    local
                        .create_container_admitted(CreationFacts {
                            kind: ContainerKind::ServiceContainer,
                            namespace: &namespace,
                            spec: &resolved_spec,
                            creation_key: creation_key.as_str().to_owned(),
                            deployment_id: None,
                            r#gen: copy_gen,
                            image: ImagePull::Placed(&id),
                            admitted,
                            replaces: None,
                        })
                        .await?
                        .container_id
                }
            };
            if run {
                let turn = local.service_turn(&service).await?;
                turn.start_checked(containers, &container_id, None).await?;
            }
            Ok(Ok(()))
        })
        .await
    }

    /// Remove one local container while holding Machine mutation admission.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable, admission is busy, or Docker cannot remove the
    /// container.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn remove_container(
        &self,
        container_id: ContainerId,
        volumes: crate::docker::VolumeDisposal,
        force: bool,
    ) -> Result<(), Error> {
        self.finish_mutation(move |local| async move {
            local
                .docker()?
                .lifecycle()
                .remove(&container_id, volumes, force)
                .await?;
            Ok(())
        })
        .await
    }
}

impl Installed {
    /// Take one running managed Container out of ingress, wait `drain`, stop it.
    ///
    /// The helper takes the claims of work that runs alone for the Docker stop itself, so
    /// a caller holding a claim deadlocks, and no other stop or start runs beside it.
    ///
    /// The stopping mark is set without a turn so replication tells every proxy and
    /// Internal DNS during the drain. It is set under the Service's claim, so a removal
    /// that took a replaced copy's anonymous volumes on this Container's word finished
    /// before it. An idle copy ends its drain early, though not
    /// before `WITHDRAWAL_PROPAGATION`, so Internal DNS has heard before the stop. A
    /// drain shorter than that, or a proxy slower to hear, may still dial the stopped
    /// copy and retry another. A daemon restart forgets the mark; a still-running
    /// Container returns to ingress and the resend redoes the drain.
    ///
    /// With a `fence`, the Container holds that Volume and the gen is checked against
    /// its floor once the drain ends, so a floor raised meanwhile returns the copy to
    /// ingress without waiting for a turn, and again under the turn: a Deploy that
    /// raised the floor meanwhile may already have answered Done on this holder, so a
    /// raised floor drops the Withdrawal and stops nothing. The floor lock is held from
    /// that check through the stop, so a floor raised mid-stop waits and its Deploy
    /// reads the holder stopped, not still running. A start ordered after that check
    /// waits for the turn, so it runs after the stop.
    ///
    /// Polls no proxy and reads no other Machine.
    pub(crate) async fn stop_behind_ingress(
        &self,
        container: &ContainerId,
        fence: Option<(&DockerVolumeName, VolumeGen)>,
        drain: Drain,
        stop: &StopOptions,
    ) -> Result<Result<ContainerObservation, VolumeGen>, Error> {
        let guard = Fence {
            containers: self.docker()?,
            container,
            service: self.service_of(container).await?,
            fence,
        };
        Ok(self
            .stop_checked(container, drain, stop, guard)
            .await?
            .map(StopOutcome::observed))
    }

    /// The rotation is read before the withdrawal, so a copy In is never taken out of
    /// routing, and again under the Service's claim shared: an In write that took the
    /// claim since the stop was planned keeps the copy running. Stops of other copies run
    /// beside this one, while the Service's In writes, starts and removals wait for the
    /// claim until it ends.
    async fn stop_out_of_rotation(
        &self,
        service: &QualifiedService,
        container: &ContainerId,
        departure: Departure<'_>,
        drain: Drain,
        stop: &StopOptions,
    ) -> Result<Result<StopOutcome, ContainerRefusal>, Error> {
        let guard = Leaving {
            containers: self.docker()?,
            container,
            service,
            departure,
        };
        self.stop_checked(container, drain, stop, guard).await
    }

    /// Drains before the guard's turn, then stops under it while holding what the
    /// guard's `check` returned. The guard's `drained` may refuse once the drain ends,
    /// so a refusal it can already see returns the copy to ingress before the turn,
    /// which other work may hold long. A refusal from `withdraw`, `drained` or `check`
    /// stops nothing.
    ///
    /// With a guard that `records`, a stop that ended a run records it, so its exit
    /// reads as a stop. The run is read after the stop, under the turn, so it is the
    /// one the stop ended even when the Container restarted during the drain. A run
    /// that exited before the stop was issued ended on its own, so its exit stays a
    /// crash.
    async fn stop_checked<G: StopGuard>(
        &self,
        container: &ContainerId,
        drain: Drain,
        stop: &StopOptions,
        guard: G,
    ) -> Result<Result<StopOutcome, G::Refusal>, Error> {
        let containers = self.docker()?;
        let machine_id = self.record().id();
        let observed = containers
            .observation()
            .inspect_managed(container, &machine_id)
            .await?;
        if !is_running(&observed.runtime) {
            return Ok(Ok(StopOutcome::AlreadyStopped(observed)));
        }
        let _withdrawal = match guard.withdraw(self).await? {
            Ok(withdrawal) => withdrawal,
            Err(refused) => return Ok(Err(refused)),
        };
        let started = tokio::time::Instant::now();
        let (spread, cap) = (
            started + WITHDRAWAL_PROPAGATION,
            started + drain.as_duration(),
        );
        if let Some(service) = guard.fenced_service(&observed) {
            self.fence_once_own_proxy_dropped(containers, container, service, spread, cap)
                .await?;
        }
        let _ = tokio::time::timeout_at(cap, self.until_idle(containers, container, spread)).await;
        if let Err(refused) = guard.drained().await? {
            return Ok(Err(refused));
        }
        let turn = guard.turn(self).await?;
        let held = match guard.check().await? {
            Ok(held) => held,
            Err(refused) => return Ok(Err(refused)),
        };
        let issued = chrono::Utc::now();
        let stopped = containers
            .lifecycle()
            .stop(
                container,
                stop.signal.as_deref(),
                stop.grace_period_seconds.map(i32::from),
            )
            .await;
        if let Err(crate::docker::Error::StopUnanswered) = &stopped {
            // Docker goes on with a stop its client stopped waiting for, so the stop keeps
            // its claims, its slot among them, until the Container no longer runs: a stop
            // sent next would pile onto a disk Docker can't keep up with.
            let _ = tokio::time::timeout(
                STOP_WAIT,
                until_not_running(containers, container, &machine_id),
            )
            .await;
        }
        stopped?;
        let ended = if guard.records() {
            containers
                .observation()
                .run_ended_since(container, issued)
                .await?
        } else {
            None
        };
        drop(held);
        if let Some(run) = ended {
            containers.lifecycle().record_stop(container, &run).await?;
        }
        self.pass_after_stop(containers, container, guard.baton_run())
            .await;
        drop(turn);
        Ok(Ok(StopOutcome::Stopped(
            containers
                .observation()
                .inspect_managed(container, &machine_id)
                .await?,
        )))
    }

    async fn fence_once_own_proxy_dropped(
        &self,
        containers: &crate::docker::ContainerRuntime,
        container: &ContainerId,
        service: &QualifiedService,
        spread: tokio::time::Instant,
        cap: tokio::time::Instant,
    ) -> Result<(), Error> {
        let mut published = self.published_routes.clone();
        let dropped = async {
            tokio::time::sleep_until(spread).await;
            let Some(published) = published.as_mut() else {
                return;
            };
            while !own_proxy_dropped(Some(&mut *published), service, container) {
                #[cfg(test)]
                self.fence_parked.send_modify(|parked| *parked += 1);
                if published.changed().await.is_err() {
                    return;
                }
            }
        };
        if tokio::time::timeout_at(cap, dropped).await.is_err()
            && !own_proxy_dropped(published.as_mut(), service, container)
        {
            tracing::warn!("drain of {container} ended while this Server's proxy still routed it");
        }
        let turn = self.stop_turn(service).await?;
        match containers.lifecycle().fence(&turn, container).await {
            Err(crate::docker::Error::ContainerNotFound(_)) => Ok(()),
            fenced => Ok(fenced?),
        }
    }
}

enum StopOutcome {
    AlreadyStopped(ContainerObservation),
    Stopped(ContainerObservation),
}

impl StopOutcome {
    fn observed(self) -> ContainerObservation {
        match self {
            Self::AlreadyStopped(observed) | Self::Stopped(observed) => observed,
        }
    }
}

fn fences_on_stop(target: &RotationTarget, rotation: &CopyRotation) -> bool {
    *target == RotationTarget::Gone && *rotation == CopyRotation::Out
}

fn own_proxy_dropped(
    published: Option<&mut tokio::sync::watch::Receiver<crate::ingress::PublishedRoutes>>,
    service: &QualifiedService,
    copy: &ContainerId,
) -> bool {
    use ployz_decide::retired_fence::OwnProxy;
    let Some(published) = published else {
        return ployz_decide::retired_fence::own_proxy_dropped(OwnProxy::Absent, service, copy);
    };
    let published = published.borrow_and_update();
    let own = match &published.with_door {
        Some(dials) => OwnProxy::Dials(dials),
        None => OwnProxy::Unconfirmed,
    };
    ployz_decide::retired_fence::own_proxy_dropped(own, service, copy)
}

/// Ends once Docker no longer runs `container`, read every [`STOP_POLL`]. A read that
/// fails is read again.
async fn until_not_running(
    containers: &ContainerRuntime,
    container: &ContainerId,
    machine_id: &ployz_core::MachineId,
) {
    loop {
        match containers
            .observation()
            .inspect_managed(container, machine_id)
            .await
        {
            Ok(observed) if is_running(&observed.runtime) => {}
            Ok(_) | Err(crate::docker::Error::ContainerNotFound(_)) => return,
            Err(_) => {}
        }
        tokio::time::sleep(STOP_POLL).await;
    }
}

impl LocalMachine {
    /// Ends once the copy holds no connection it may still answer, per
    /// `drain_idle::holds_connection`, with the listening ports remembered across the
    /// drain's reads, and no earlier than `not_before`: a client may still connect
    /// until then, so idleness counts only when read at or after it. A copy with no
    /// connection from off its loopback reads idle, so its drain ends at `not_before`.
    /// A copy whose sockets cannot be read never reads idle, so its drain waits the
    /// full cap.
    ///
    /// Every Service copy joins the Ployz network, so its pid's tables list only its
    /// own sockets. A copy in the host's namespace would list the host's, and read
    /// busy until the cap.
    async fn until_idle(
        &self,
        containers: &crate::docker::ContainerRuntime,
        container: &ContainerId,
        not_before: tokio::time::Instant,
    ) {
        let Ok(Some(pid)) = containers.observation().pid(container).await else {
            return std::future::pending().await;
        };
        let mut listening = std::collections::BTreeSet::new();
        loop {
            let late = tokio::time::Instant::now() >= not_before;
            let idle = matches!(
                drain_idle::holds_connection(&self.proc_root, pid, &mut listening),
                Ok(false)
            );
            if late && idle {
                return;
            }
            tokio::time::sleep(DRAIN_POLL).await;
        }
    }
}

impl SwitchGuard {
    /// The cut's Container half: drain and stop every holder of the Volume, then run
    /// `zfs` under the exclusive turn once no holder runs. The holders are listed again
    /// under the turn, so one started during the drain is `Busy` too, as is one the
    /// stop left running. A `Busy` cut leaves the root a writer.
    ///
    /// `gen` is checked against the floor before each holder's drain, after it (see
    /// `stop_behind_ingress`), and again under the floor lock, held from that last
    /// check through `zfs`, so a floor raised during the drain makes the cut `Stale` and
    /// a floor read never sees the flip half done. A `Stale` cut leaves the root a
    /// writer and stops no holder after the raise, since the raiser may have kept that
    /// holder or started it.
    ///
    /// With `only`, another running holder, a hook's or one Ployz didn't make included,
    /// refuses the cut `Held` before it stops anything, so a Move never interrupts a
    /// Container it didn't count, and only `only` is stopped: a stopped holder beside it
    /// stays as it is. When `only` also must run, a holder no longer running refuses
    /// the cut `Stopped`, so a Move doesn't start elsewhere a Service someone stopped.
    /// That cut records its stop before it makes it, so its resend at this `gen` goes
    /// on, and a holder beside it then is `Busy`, not `Held`: the cut stopped something.
    ///
    /// Detached from the RPC with the installation held, so a caller that hangs up
    /// does not abandon a half-stopped Container. Only a request inside the switch cuts,
    /// with its caller checked when it took the switch and again under each turn.
    pub(crate) async fn cut_volume_copy<Z, Fut>(
        &self,
        name: DockerVolumeName,
        r#gen: VolumeGen,
        drain: Drain,
        only: Option<(ContainerId, bool)>,
        zfs: Z,
    ) -> Result<Result<(), CutRefusal>, Error>
    where
        Z: FnOnce() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), Error>> + Send + 'static,
    {
        self.finish_installed(move |local| async move {
            let containers = local.docker()?;
            let stop = StopOptions::default();
            let mut holders = containers.volumes().volume_holder_ids(&name).await?;
            if let Some((only, must_run)) = &only {
                // Only a cut whose holder must run keeps a record of its stop: any other
                // cut naming a holder stops it again on a resend, as before.
                let mut floor = if *must_run {
                    Some(containers.lifecycle().floor_turn().await)
                } else {
                    None
                };
                let resent = match floor.as_mut() {
                    Some(floor) => floor.cut_stopped(&name, r#gen, only).await?,
                    None => false,
                };
                if let Some(other) = containers
                    .volumes()
                    .running_beside(&name, Some(only))
                    .await?
                {
                    return Ok(Err(if resent {
                        CutRefusal::Busy
                    } else {
                        CutRefusal::Held(other)
                    }));
                }
                holders.retain(|holder| holder == only);
                if let Some(floor) = floor.as_mut()
                    && !resent
                {
                    let machine_id = local.record().id();
                    let mut runs = false;
                    for holder in &holders {
                        let observed = containers
                            .observation()
                            .inspect_managed(holder, &machine_id)
                            .await?;
                        runs |= is_running(&observed.runtime);
                    }
                    if !runs {
                        return Ok(Err(CutRefusal::Stopped));
                    }
                    floor.note_cut_stop(&name, r#gen, only).await?;
                }
            }
            for holder in holders {
                if let Err(floor) = containers
                    .lifecycle()
                    .floor_turn()
                    .await
                    .admit(&name, r#gen)
                    .await?
                {
                    return Ok(Err(CutRefusal::Stale(floor)));
                }
                let observed = match local
                    .stop_behind_ingress(&holder, Some((&name, r#gen)), drain, &stop)
                    .await?
                {
                    Ok(observed) => observed,
                    Err(floor) => return Ok(Err(CutRefusal::Stale(floor))),
                };
                if is_running(&observed.runtime) {
                    return Ok(Err(CutRefusal::Busy));
                }
            }
            let _turn = local.exclusive_turn().await?;
            // Every holder, whatever made it: the cut needs the Volume idle.
            if containers
                .volumes()
                .running_beside(&name, None)
                .await?
                .is_some()
            {
                return Ok(Err(CutRefusal::Busy));
            }
            let mut floor = containers.lifecycle().floor_turn().await;
            if let Err(floor) = floor.admit(&name, r#gen).await? {
                return Ok(Err(CutRefusal::Stale(floor)));
            }
            zfs().await.map(Ok)
        })
        .await
    }
}

impl LocalMachine {
    /// The assigned Machine at this address, if unambiguous.
    #[must_use]
    pub fn machine_at(
        &self,
        address: &ployz_core::ManagementAddress,
    ) -> Option<ployz_core::MachineId> {
        self.record().member_at(address).map(|member| member.id)
    }

    /// Refuse a pull whose source is not [`Self::machine_at`] a Machine this one accepts.
    ///
    /// # Errors
    /// Returns [`Error::DeployRefused`] for any other address.
    pub(crate) fn admit_pull_source(
        &self,
        from: &ployz_core::ManagementAddress,
    ) -> Result<(), Error> {
        if self.machine_at(from).is_some() {
            return Ok(());
        }
        tracing::warn!(
            "Volume pull refused: {} is no Machine of this Cluster",
            from.0
        );
        Err(Error::DeployRefused(
            ployz_core::authority::AuthorityRefusal::Mismatch {
                field: MismatchField::SourceServer,
            },
        ))
    }

    /// Refuse to create a Service Container on a Provisioned Volume root it doesn't share
    /// while another Container here runs on it, as [`crate::docker::holder::refuse_beside`]
    /// decides.
    /// Callers hold the switch lock, so no other start through Ployz lands between this
    /// read and Docker's create.
    ///
    /// # Errors
    /// Returns [`crate::docker::Error::VolumeHeld`] naming the running holder, or the
    /// error of a read that failed.
    async fn refuse_second_holder(
        &self,
        kind: ContainerKind,
        spec: &ResolvedServiceSpec,
    ) -> Result<(), Error> {
        if kind != ContainerKind::ServiceContainer {
            return Ok(());
        }
        let containers = self.docker()?;
        for name in crate::docker::holder::exclusive(spec) {
            containers.volumes().refuse_beside(&name).await?;
        }
        Ok(())
    }

    /// Remove one local Docker Volume while holding Machine mutation admission.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable, admission is busy, or Docker cannot remove the
    /// Volume.
    pub async fn remove_volume(
        &self,
        name: DockerVolumeName,
        force: bool,
    ) -> Result<VolumeRemoved, Error> {
        self.finish_mutation(move |local| async move {
            let origin = local.root_origin(&name).await;
            let volumes = local.docker()?.volumes();
            if let Err(error) = volumes.remove_volume(&name, force).await {
                // A root restored from the Trash that no Create took up is hidden from
                // Docker, so only the plugin can move it back to the Trash.
                let orphan = volumes.absent_and_unheld(&name, &error).await
                    && matches!(
                        local.inspect_copy(&name).await,
                        Ok(Some(ployz_core::VolumeCopy::Root { .. }))
                    );
                if !orphan {
                    return Err(error.into());
                }
                local
                    .plugin
                    .remove(&name)
                    .await
                    .map_err(Error::StoragePreparation)?;
            }
            if let Some(origin) = origin {
                local.retire_deleted(origin).await;
            }
            Ok(VolumeRemoved {})
        })
        .await
    }

    pub async fn remove_volume_exact(
        &self,
        name: DockerVolumeName,
        expected: ployz_core::VolumeIncarnation,
        force: bool,
    ) -> Result<VolumeRemoved, Error> {
        self.finish_volume_delete(move |local| async move {
            let volumes = local.docker()?.volumes();
            let found = volumes.designated(&name).await?;
            match volume_delete(&expected, found.as_ref()) {
                VolumeDelete::Gone => Err(RpcError::not_found(format!(
                    "Docker Volume {name} does not exist"
                ))
                .into()),
                VolumeDelete::Changed => Err(RpcError::conflict(format!(
                    "Docker Volume {name} was made again after it was checked, so this Server kept it"
                ))
                .with_details(serde_json::json!({
                    "reason": "volume_changed",
                    "found": match found {
                        Designated::Copy(found) => Some(found),
                        Designated::Absent | Designated::Unreadable => None,
                    },
                }))
                .into()),
                VolumeDelete::Unreadable => Err(RpcError::conflict(format!(
                    "This Server couldn't tell which copy Docker Volume {name} is, so it kept it"
                ))
                .with_details(serde_json::json!({ "reason": "volume_unreadable" }))
                .into()),
                VolumeDelete::Delete => {
                    let origin = local.root_origin(&name).await;
                    volumes.remove_volume(&name, force).await?;
                    if let Some(origin) = origin {
                        local.retire_deleted(origin).await;
                    }
                    Ok(VolumeRemoved {})
                }
            }
        })
        .await
    }

    /// Remove each repository's superseded build images while holding Machine mutation
    /// admission, so no Container is created from a reference as it is removed.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable, admission is busy, or Docker cannot list
    /// images or Containers.
    pub async fn prune_images(&self, request: PruneImagesRequest) -> Result<ImagesRemoved, Error> {
        self.finish_mutation(move |local| async move {
            Ok(local
                .docker()?
                .images()
                .prune_images(&request.repositories)
                .await?)
        })
        .await
    }

    /// Run Image Cleanup within a minute, admission included. Nothing is swept when
    /// `abandon` resolves before admission; once admitted, the sweep runs to its end or
    /// the minute's.
    pub(crate) async fn sweep_images(
        &self,
        pressure: SweepPressure,
        abandon: impl std::future::Future<Output = ()> + Send,
    ) -> Result<ImagesRemoved, Error> {
        let deadline = tokio::time::Instant::now() + IMAGE_SWEEP_LIMIT;
        let abandon = async {
            tokio::select! {
                () = abandon => {}
                () = tokio::time::sleep_until(deadline) => {}
            }
        };
        let swept = self
            .finish_mutation_unless(abandon, move |local| async move {
                let sweep = async {
                    let services = local.cluster_services().await;
                    Ok(local
                        .docker()?
                        .images()
                        .sweep_images(&services, &pressure)
                        .await?)
                };
                tokio::time::timeout_at(deadline, sweep)
                    .await
                    .ok()
                    .transpose()
            })
            .await?;
        let removed = swept.flatten();
        if removed.is_none() && tokio::time::Instant::now() >= deadline {
            tracing::warn!(
                "Image Cleanup did not finish within {}s",
                IMAGE_SWEEP_LIMIT.as_secs()
            );
        }
        Ok(removed.unwrap_or_default())
    }

    async fn cluster_services(&self) -> ClusterServices {
        let names = async {
            let record = self.inventory_record()?;
            let local = self
                .docker()?
                .lifecycle()
                .list_managed(&record.id())
                .await?;
            let remote = self.peer_containers(None).await?;
            self.check_inventory_record(&record)?;
            Ok::<_, Error>(
                local
                    .iter()
                    .chain(&remote)
                    .map(|row| row.service_name().to_string())
                    .collect(),
            )
        };
        match names.await {
            Ok(names) => ClusterServices::Known(names),
            Err(error) => {
                tracing::warn!(
                    error = %ployz_core::error_chain::inline(&error),
                    "Image Cleanup could not read the Cluster's Services; it keeps their images"
                );
                ClusterServices::Unknown
            }
        }
    }

    pub async fn sweep_images_hourly(self, shutdown: tokio_util::sync::CancellationToken) {
        let mut ticks = tokio::time::interval_at(
            tokio::time::Instant::now() + IMAGE_SWEEP_EVERY,
            IMAGE_SWEEP_EVERY,
        );
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticks.tick() => {}
            }
            match self
                .sweep_images(SweepPressure::Fifth, std::future::pending())
                .await
            {
                Ok(removed) => {
                    for removal in &removed.results {
                        if removal.outcome == ployz_core::ImageRemovalOutcome::Removed {
                            tracing::info!(image = %removal.reference, "Image Cleanup removed an image");
                        }
                    }
                }
                Err(Error::DockerUnavailable) => {}
                Err(error) => tracing::warn!(
                    error = %ployz_core::error_chain::inline(&error),
                    "Image Cleanup did not run; it tries again next hour"
                ),
            }
        }
    }

    /// This Machine's Kept Volumes, each measured if there is time.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable or the record can't be read.
    pub async fn list_kept_volumes(
        &self,
        _request: ListKeptVolumesRequest,
    ) -> Result<KeptVolumes, Error> {
        Ok(KeptVolumes {
            volumes: self.docker()?.lifecycle().kept_volumes().await?,
        })
    }

    /// Remove the named Kept Volumes that no Container mounts, holding Machine mutation
    /// admission.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable, admission is busy, or the record or Docker's
    /// Container list can't be read.
    pub async fn remove_kept_volumes(
        &self,
        request: RemoveKeptVolumesRequest,
    ) -> Result<KeptVolumesRemoved, Error> {
        self.finish_mutation(move |local| async move {
            Ok(KeptVolumesRemoved {
                results: local
                    .docker()?
                    .lifecycle()
                    .remove_kept_volumes(request.volumes)
                    .await?,
            })
        })
        .await
    }

    pub fn refuse_departing(&self) -> Result<(), Error> {
        let departing = self
            .containers
            .as_ref()
            .is_some_and(|containers| containers.lifecycle().departing());
        match self.record().machine() {
            Some(machine) if departing => Err(Error::Departing {
                server: machine.name.clone(),
                source: Box::new(crate::docker::Error::WorkNotAccepted.into()),
            }),
            _ => Ok(()),
        }
    }

    /// Start or reconcile image ingest without taking a turn in Machine admission:
    /// a Build Grant mint answers while a Deploy or image transfer runs. The ingest
    /// serializes its own reconciliation, and daemon shutdown removes its helper, so a
    /// Reset racing it leaves at most a disposable helper behind.
    ///
    /// # Errors
    ///
    /// Returns when this Machine is not participating, an installation or upgrade is active,
    /// or the ingest helper cannot start.
    pub async fn ensure_image_ingest(
        &self,
        ingest: Arc<ImageIngest>,
    ) -> Result<ImageIngestOpened, Error> {
        let _installation = self.admit_installation()?;
        let record = self.record();
        let address = record
            .machine()
            .filter(|_| record.phase() == LocalMachinePhase::Participating)
            .map(|machine| machine.management_address())
            .ok_or_else(|| {
                Error::StoragePreparation(
                    ImageIngestReason::NotParticipating.rpc_error("Machine is not participating"),
                )
            })?;
        ingest
            .open(address)
            .await
            .map_err(Error::StoragePreparation)
    }

    /// Pull one image from its registry under shared admission, like a peer pull, as
    /// [`Self::pull_as`] lets the caller: refused before the turn at the scope the caller
    /// holds now, and checked again under it.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable, admission is busy, an Operator names a tag, or
    /// the pull fails.
    pub async fn pull_image(&self, request: PullImageRequest) -> Result<ImagePulled, Error> {
        let request = self.pull_as(self.scope_now()?, request)?;
        self.finish_shared_with_caller(move |local, gone| async move {
            let request = local.pull_as(local.scope(), request)?;
            let docker = local.docker()?;
            let credential = match &request.registry_login {
                Some(login) => Credential::Sealed {
                    login,
                    sealing: docker.sealing(),
                },
                None => Credential::Auth(request.registry_auth.as_ref()),
            };
            let exposed_ports = gone
                .run_until_cancelled(docker.images().pull_image(
                    &request.image,
                    request.policy,
                    credential,
                ))
                .await
                .ok_or(Error::CallerLeft)??;
            Ok(ImagePulled { exposed_ports })
        })
        .await
    }

    /// `request` as a caller at `scope` may pull it. An Operator names the content: a tag
    /// is written only for a Full caller, and an image ID is only looked up.
    fn pull_as(
        &self,
        scope: Scope,
        mut request: PullImageRequest,
    ) -> Result<PullImageRequest, Error> {
        if let Scope::Operator = scope {
            if !ployz_core::authority::deploy::content_addressed(&request.image) {
                return Err(self.tag_refusal(ployz_core::PULL_IMAGE_CAPABILITY));
            }
            if request.image.starts_with("sha256:") {
                // An image ID names no registry to pull from; it is only looked up.
                request.policy = ployz_core::PullPolicy::Never;
            }
        }
        Ok(request)
    }

    /// Pull one image from peer ingest under shared admission: transfers run side by
    /// side, and exclusive work, such as Reset or image removal, waits for them. An
    /// Operator's names its content, so it writes no name, staging or final, that a
    /// creation could run: refused before the turn at the scope the caller holds now, and
    /// checked again under it.
    ///
    /// Unlike other admitted work, a transfer stops once its caller stops waiting, unless
    /// it has begun its tag, which it finishes. Staging names are swept off its turn: a
    /// cancelled Deployment's pull, or a stalled sweep, must not hold up the creates of
    /// the next one.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable, admission is busy, an Operator names a tag, or
    /// the image transfer fails.
    pub async fn pull_image_from_machine(
        &self,
        request: PullImageFromMachineRequest,
    ) -> Result<ImagePulled, Error> {
        self.peer_pull_as(self.scope_now()?, &request)?;
        self.finish_shared_with_caller(move |local, gone| async move {
            local.peer_pull_as(local.scope(), &request)?;
            let containers = local.docker()?;
            if let Err(error) = crate::docker::pull_from_ingest(
                &containers.local_docker(),
                &request.pull,
                request.source,
                &request.platform,
                &gone,
                request.id,
            )
            .await
            {
                return Err(containers.images().pull_failure(error).await.into());
            }
            containers.images().hold(request.pull.image());
            // Every caller discards this reply; a deploy reads ports from its `PullImage`.
            Ok(ImagePulled::default())
        })
        .await
    }

    /// What the peer pull `request` names saw of its transfer. Takes no turn: it reads
    /// what a pull holding one reports, and ends when that pull ends or the caller leaves.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable.
    pub async fn await_peer_pull_sent(
        &self,
        request: AwaitPeerPullSentRequest,
    ) -> Result<PeerPullSent, Error> {
        Ok(self
            .docker()?
            .local_docker()
            .peer_pull_sent(request.pull)
            .await)
    }

    /// Whether a caller at `scope` may pull `request`: an Operator only by its content.
    fn peer_pull_as(
        &self,
        scope: Scope,
        request: &PullImageFromMachineRequest,
    ) -> Result<(), Error> {
        match scope {
            Scope::Operator if !names_content(&request.pull) => {
                Err(self.tag_refusal(ployz_core::PULL_IMAGE_FROM_MACHINE_CAPABILITY))
            }
            Scope::Operator | Scope::Full(_) => Ok(()),
        }
    }

    /// Why this Server writes no tag for an Operator, naming the route's `capability`.
    fn tag_refusal(&self, capability: &str) -> Error {
        Error::PullRefused(
            ployz_core::RpcError::unsupported(
                "This Server writes an image tag only for a caller with Full access.",
            )
            .with_details(serde_json::json!({
                "target": self.record().id().to_string(),
                "capability": capability,
            })),
        )
    }

    /// Apply `spec`'s CPU and memory limits to Container `container_id` in place
    /// under shared admission, like a Container start.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable, admission is busy, or the Machine refuses
    /// or fails the update.
    pub async fn update_container_limits(
        &self,
        container_id: ContainerId,
        spec: ResolvedServiceSpec,
    ) -> Result<ContainerLimitsUpdated, Error> {
        self.finish_shared(move |local| async move {
            Ok(local.docker()?.update_limits(&container_id, &spec).await?)
        })
        .await
    }

    /// Record `spec` as Container `container_id`'s resolved spec under shared
    /// admission, when it differs in placement only and this Machine satisfies it.
    ///
    /// # Errors
    ///
    /// Returns when this Machine is not in a Cluster, Docker is unavailable,
    /// admission is busy, or the Machine refuses or fails the update.
    pub async fn update_container_placement(
        &self,
        container_id: ContainerId,
        spec: ResolvedServiceSpec,
    ) -> Result<ContainerPlacementUpdated, Error> {
        self.finish_shared(move |local| async move {
            let record = local.record();
            let machine = record.cluster_machine().ok_or(Error::NotParticipating)?;
            Ok(local
                .docker()?
                .update_placement(machine, &container_id, &spec, local.observe_storage())
                .await?)
        })
        .await
    }

    /// Make one Container match `want` and answer with what is then observed.
    ///
    /// A Leave stops and removes every copy itself, and this call answers exactly
    /// what it saw: a want that runs a copy ([`ContainerWant::Running`]) waits for
    /// the Leave, which runs alone, and runs as ever, a stop, a remove and a rotation
    /// write run as ever, and a copy the Leave took answers as missing. When a
    /// Running want did not deliver a running copy, by an error or by a verdict that
    /// is not Healthy, and a Leave is under way or has committed as it returns, the
    /// answer carries the Leave as an additive mark so the caller can name the cause:
    /// the error becomes the source of [`Error::Departing`], and the verdict names
    /// the Server under `departing`. A failed Leave leaves no mark. The mark never
    /// replaces anything, so a caller removes the copy an answer names, or the slot
    /// a failed start left, as it would for any failed start.
    ///
    /// # Errors
    ///
    /// Returns when the Container cannot be observed as this Machine's own, Docker
    /// is unavailable, or an effect fails for a reason that is not a refusal.
    pub async fn ensure_container(
        &self,
        want: ContainerWant,
        admitted: Option<AdmittedSpec>,
    ) -> Result<EnsuredContainer, Error> {
        let runs = matches!(want, ContainerWant::Running { .. });
        #[cfg(any(test, feature = "test-support"))]
        self.pause_for_test(EnsurePausePoint::BeforeWork).await;
        let ensured = match want {
            // An older CLI deploys the Caddy spec itself. The doors route places it.
            ContainerWant::Running {
                container: RunTarget::New(new),
                ..
            } if QualifiedService::new(
                new.slot.namespace.clone(),
                new.resolved_spec.name.clone(),
            )
            .is_ingress_door() =>
            {
                self.translate_legacy_door(new).await
            }
            ContainerWant::Out {
                container,
                allow_empty,
                expect,
            } => {
                crate::progress::phase(ServerPhase::Rotating);
                self.rotate(container, RotationWant::Out { allow_empty }, expect, None)
                    .await
            }
            ContainerWant::Held {
                container,
                run,
                expect,
                handoff,
            } => {
                crate::progress::phase(ServerPhase::Rotating);
                self.rotate(container, RotationWant::Held(run), expect, handoff)
                    .await
            }
            ContainerWant::Running {
                container,
                rotation: RunRotation::In { run, expect },
                run: tagged,
            } => {
                crate::progress::phase(ServerPhase::Rotating);
                self.route_in(container, (run, expect), tagged, admitted)
                    .await
            }
            want @ (ContainerWant::Running {
                rotation: RunRotation::Pending,
                ..
            }
            | ContainerWant::Stopped { .. }
            | ContainerWant::Gone { .. }) => self.ensure_docker(want, admitted, None).await,
        };
        if runs
            && self
                .containers
                .as_ref()
                .is_some_and(|containers| containers.lifecycle().departing())
        {
            return self.marked_departing(ensured);
        }
        ensured
    }

    /// `ensured`, marked with the Leave under way when it did not deliver a running
    /// copy: an error becomes the source of [`Error::Departing`], and a verdict that
    /// is not Healthy names the Server. A delivered copy, a refusal and a Machine with
    /// no record answer as they were.
    fn marked_departing(
        &self,
        ensured: Result<EnsuredContainer, Error>,
    ) -> Result<EnsuredContainer, Error> {
        let Some(server) = self.record().machine().map(|machine| machine.name.clone()) else {
            return ensured;
        };
        let departure = ployz_core::Departure { server };
        match ensured {
            Err(source) => Err(Error::Departing {
                server: departure.server,
                source: Box::new(source),
            }),
            Ok(EnsuredContainer::Ensured {
                now,
                health: Some(mut health),
                ..
            }) if health != HealthVerdict::Healthy => {
                if let HealthVerdict::Failed { departing, .. }
                | HealthVerdict::TimedOut { departing, .. } = &mut health
                {
                    *departing = Some(departure);
                }
                Ok(EnsuredContainer::Ensured {
                    now,
                    health: Some(health),
                    verified: None,
                    rotation_written: false,
                })
            }
            other => other,
        }
    }

    /// A legacy Deploy of the Ingress Proxy, answered by placing the daemon's own doors.
    /// The CLI's Caddy spec never reaches Docker: only the daemon's Caddy does, in the
    /// holder's network, under the slot the CLI asked for.
    async fn translate_legacy_door(&self, new: NewContainer) -> Result<EnsuredContainer, Error> {
        let capability = Some(ployz_core::SET_INGRESS_DOORS_CAPABILITY.to_owned());
        let locator = ContainerLocator::Key(new.slot.clone());
        let legacy_caddy = new.slot.namespace == Namespace::system()
            && ployz_core::validate_ingress_service_spec(&new.resolved_spec).ok()
                == Some(ployz_core::IngressWiring::LegacyProxy);
        if !legacy_caddy {
            return Ok(EnsuredContainer::Refused {
                now: self.container_now(&locator).await?,
                refusal: ContainerRefusal {
                    reason: ContainerRefusalReason::InvalidIngress,
                    message: "upgrade the ployz CLI to change this Server's Ingress Proxy".into(),
                    capability,
                    last_in: None,
                },
            });
        }
        let record = self.record();
        let Some(machine) = record.cluster_machine() else {
            return Ok(EnsuredContainer::Refused {
                now: self.container_now(&locator).await?,
                refusal: refuse(
                    ContainerRefusalReason::NotParticipating,
                    "Machine is not participating",
                ),
            });
        };
        if !machine.accepts_ingress {
            return Ok(EnsuredContainer::Refused {
                now: self.container_now(&locator).await?,
                refusal: refuse(
                    ContainerRefusalReason::NotEligible,
                    "this Server does not accept ingress",
                ),
            });
        }
        let set = self
            .converge_doors(
                &DoorSpecs::public(new.resolved_spec.service_id),
                super::ingress_doors::Legacy::Caddy,
                None,
            )
            .await?;
        match (set.proxy, set.failure) {
            (Some(proxy), None) => Ok(EnsuredContainer::Ensured {
                now: ContainerNow::Present(proxy.now),
                health: None,
                verified: None,
                rotation_written: false,
            }),
            (_, failure) => {
                let message = failure.map_or_else(
                    || "the Ingress Proxy was not placed".to_owned(),
                    |failure| {
                        let mut message = format!(
                            "{:?} stage failed: {}",
                            failure.stage, failure.error.message
                        );
                        for cause in &failure.error.cause {
                            message.push_str(": ");
                            message.push_str(cause);
                        }
                        message
                    },
                );
                Ok(EnsuredContainer::Refused {
                    now: self.container_now(&locator).await?,
                    refusal: ContainerRefusal {
                        reason: ContainerRefusalReason::InvalidIngress,
                        message: format!(
                            "{message}; upgrade the ployz CLI to change this Server's Ingress Proxy"
                        ),
                        capability,
                        last_in: None,
                    },
                })
            }
        }
    }

    /// Whether `want` names a reserved identity, an Ingress door or the Private Access
    /// router, which its route may be replacing at the same time.
    async fn wants_reserved(&self, want: &ContainerWant) -> Result<bool, Error> {
        let identity = match want_locator(want) {
            ContainerLocator::Key(slot) => QualifiedService::new(slot.namespace, slot.service),
            ContainerLocator::Id(id) => {
                let containers = self.docker()?;
                match containers
                    .observation()
                    .inspect_managed(&id, &self.record().id())
                    .await
                {
                    Ok(observed) => observed.identity(),
                    Err(_) => return Ok(false),
                }
            }
        };
        Ok(identity.reserved().is_some())
    }

    /// Moves no rotation. An In want only re-checks itself before a start.
    async fn ensure_docker(
        &self,
        want: ContainerWant,
        admitted: Option<AdmittedSpec>,
        replaced: Option<Handoff>,
    ) -> Result<EnsuredContainer, Error> {
        if !self.wants_reserved(&want).await? {
            // Boxed so the reserved check keeps every ensure's future the size it was.
            return Box::pin(self.ensure_unlocked(want, admitted, replaced)).await;
        }
        // A stop or remove of a door or the router waits for its route under way, so the
        // route never finds the Container it just started gone under it. The work is detached
        // with the lock, so a caller that stops waiting cannot free the lock while a
        // stop it began still runs.
        let containers = self.docker()?;
        let doors = containers.doors().hold().await;
        let local = self.clone();
        tokio::spawn(
            crate::progress::carried(async move {
                let _doors = doors;
                local.ensure_unlocked(want, admitted, replaced).await
            })
            .in_current_span(),
        )
        .await?
    }

    async fn ensure_unlocked(
        &self,
        want: ContainerWant,
        admitted: Option<AdmittedSpec>,
        replaced: Option<Handoff>,
    ) -> Result<EnsuredContainer, Error> {
        let settled_spec = if let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &want
            && new.answer == AnswerWhen::Settled
        {
            Some((new.resolved_spec.clone(), new.deployment_id.clone()))
        } else {
            None
        };
        let ensured = self.converge_container(want, admitted, replaced).await?;
        let Some((spec, deploy)) = settled_spec else {
            return Ok(ensured);
        };
        let EnsuredContainer::Ensured {
            now: ContainerNow::Present(observed),
            health: None,
            ..
        } = ensured
        else {
            return Ok(ensured);
        };
        let health = self
            .settle_health(&observed.container_id, &spec, deploy)
            .await?;
        Ok(EnsuredContainer::Ensured {
            now: ContainerNow::Present(observed),
            health: Some(health),
            verified: None,
            rotation_written: false,
        })
    }

    pub(super) async fn settle_health(
        &self,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
        deploy: Option<DeploymentLogId>,
    ) -> Result<HealthVerdict, Error> {
        #[cfg(any(test, feature = "test-support"))]
        {
            *SETTLES
                .lock()
                .expect("settle counts are never poisoned")
                .entry(*container_id)
                .or_default() += 1;
            self.pause_for_test(EnsurePausePoint::BeforeSettle).await;
        }
        let containers = self.docker()?;
        let machine_id = self.record().id();
        let healthcheck = spec.container.healthcheck.as_ref();
        let checked = matches!(
            healthcheck,
            Some(HealthcheckSpec::Configured(_) | HealthcheckSpec::Http(_))
        );
        let monitor = health_monitor(spec);
        let mut wait = ReadyWait::new(healthcheck, monitor);
        let started = tokio::time::Instant::now();
        let limit = settle_deadline(spec);
        let mut first_run = None;
        let mut seen = (None, false);
        loop {
            // Docker can stall an inspect of a Container it OOM-killed, and the
            // verdict still answers by the deadline.
            let Ok(inspected) = tokio::time::timeout_at(
                (started + limit).max(tokio::time::Instant::now() + SETTLE_INSPECT_GRACE),
                containers
                    .observation()
                    .inspect_managed_run(container_id, &machine_id),
            )
            .await
            else {
                let (last_check, oom_killed) = seen;
                if !oom_killed {
                    return Err(ployz_core::RpcError::new(
                        ployz_core::RpcErrorCode::Unavailable,
                        "Docker stopped answering health checks",
                    )
                    .stalled_call(Some(ployz_core::ServerStep::Settling))
                    .into());
                }
                return Ok(HealthVerdict::TimedOut {
                    deadline_millis: u64::try_from(limit.as_millis()).ok(),
                    last_check,
                    oom_killed,
                    departing: None,
                });
            };
            let inspected = inspected?;
            crate::progress::phase(ServerPhase::Settling {
                container_id: *container_id,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                deadline_ms: u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
            });
            seen = (inspected.details.last_check.clone(), inspected.oom_killed);
            first_run = first_run.or_else(|| inspected.details.run.clone());
            let elapsed = started.elapsed();
            let wake = match wait.poll(&inspected.details, elapsed).0 {
                HealthPoll::Complete if checked || elapsed >= monitor => {
                    if let (Some(deploy), Some(run)) = (deploy, first_run) {
                        self.settled
                            .0
                            .lock()
                            .expect("settled creations are never poisoned")
                            .insert(*container_id, (deploy, run));
                    }
                    return Ok(HealthVerdict::Healthy);
                }
                HealthPoll::Complete => monitor,
                HealthPoll::PendingUntil(wake) => wake,
                HealthPoll::Failed(HealthFailure::Runtime {
                    observation,
                    last_check,
                }) => {
                    return Ok(HealthVerdict::Failed {
                        observation,
                        last_check,
                        oom_killed: inspected.oom_killed,
                        last_exit_code: inspected.details.last_exit_code,
                        departing: None,
                    });
                }
                HealthPoll::Failed(HealthFailure::TimedOut {
                    deadline_millis,
                    last_check,
                }) => {
                    return Ok(HealthVerdict::TimedOut {
                        deadline_millis,
                        last_check,
                        oom_killed: inspected.oom_killed,
                        departing: None,
                    });
                }
                HealthPoll::Failed(HealthFailure::Cancelled) => {
                    return Ok(HealthVerdict::TimedOut {
                        deadline_millis: None,
                        last_check: None,
                        oom_killed: false,
                        departing: None,
                    });
                }
            };
            tokio::time::sleep_until(started + (elapsed + SETTLE_POLL).min(wake)).await;
        }
    }

    /// Whether `deploy` found this copy Healthy at creation, in the Docker run it
    /// still runs, and the copy may still serve. Answers once per creation.
    pub(super) async fn settled_by(
        &self,
        container_id: &ContainerId,
        deploy: Option<&DeploymentLogId>,
    ) -> Result<bool, Error> {
        let Some(deploy) = deploy else {
            return Ok(false);
        };
        let settled = self
            .settled
            .0
            .lock()
            .expect("settled creations are never poisoned")
            .remove(container_id);
        let Some((settled_by, settled_run)) = settled else {
            return Ok(false);
        };
        if settled_by != *deploy {
            return Ok(false);
        }
        let containers = self.docker()?;
        let details = containers
            .observation()
            .inspect_managed_details(container_id, &self.record().id())
            .await?;
        Ok(details.run.as_ref() == Some(&settled_run) && details.container.runtime.may_serve())
    }

    /// How many health settles this daemon ran for `container_id`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn settles_for_test(&self, container_id: &ContainerId) -> usize {
        SETTLES
            .lock()
            .expect("settle counts are never poisoned")
            .get(container_id)
            .copied()
            .unwrap_or_default()
    }

    /// Tell the test this call reached `point`, then wait for its release.
    #[cfg(any(test, feature = "test-support"))]
    async fn pause_for_test(&self, point: EnsurePausePoint) {
        if let Some(pause) = &self.ensure_pause
            && pause.point == point
        {
            pause.reached.notify_one();
            pause.release.notified().await;
        }
    }

    async fn converge_container(
        &self,
        want: ContainerWant,
        admitted: Option<AdmittedSpec>,
        replaced: Option<Handoff>,
    ) -> Result<EnsuredContainer, Error> {
        if matches!(
            want,
            ContainerWant::Gone {
                container: ContainerLocator::Key(_),
                ..
            } | ContainerWant::Stopped {
                container: ContainerLocator::Key(_),
                ..
            }
        ) {
            // Detached so a caller that stops waiting still stops or removes what the
            // admitted create puts in the slot.
            let local = self.clone();
            return tokio::spawn(
                crate::progress::carried(async move {
                    local.wait_for_creates().await;
                    local.converge_now(want, admitted, replaced).await
                })
                .in_current_span(),
            )
            .await?;
        }
        Box::pin(self.converge_now(want, admitted, replaced)).await
    }

    fn runs(want: &ContainerWant, admitted: Option<&AdmittedSpec>) -> Runs {
        let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = want
        else {
            return Runs::Spec;
        };
        // A registry rule's pull, admitted already, governs over the caller's pin, which
        // admission refused when it named other content.
        admitted
            .and_then(AdmittedSpec::pin)
            .or(new.image_id.as_ref())
            .map_or(Runs::Spec, |pinned| Runs::Pinned(pinned.clone()))
    }

    fn stop_copy(
        &self,
        service: QualifiedService,
        id: ContainerId,
        (drain, stop): (Drain, StopOptions),
        by: StopBy,
    ) -> BoxFuture<'_, Result<Option<ContainerRefusal>, Error>> {
        Box::pin(async move {
            let (stopping, stopped_by) = (service.clone(), by.clone());
            let stopped = self
                .finish_installed(move |local| async move {
                    local
                        .stop_out_of_rotation(
                            &stopping,
                            &id,
                            Departure::Stop(&stopped_by),
                            drain,
                            &stop,
                        )
                        .await
                })
                .await?;
            match stopped {
                Ok(StopOutcome::AlreadyStopped(_)) => self.hold_stopped(service, id, by).await,
                Ok(StopOutcome::Stopped(_)) => Ok(None),
                Err(refusal) => Ok(Some(refusal)),
            }
        })
    }

    fn hold_stopped(
        &self,
        service: QualifiedService,
        id: ContainerId,
        by: StopBy,
    ) -> BoxFuture<'_, Result<Option<ContainerRefusal>, Error>> {
        Box::pin(async move {
            let claimed = service.clone();
            self.finish_service(&claimed, move |local| async move {
                let containers = local.docker()?;
                let leaving = Leaving {
                    containers,
                    container: &id,
                    service: &service,
                    departure: Departure::Stop(&by),
                };
                let turn = match leaving.leave().await? {
                    Ok(turn) => turn,
                    Err(refusal) => return Ok(Some(refusal)),
                };
                containers.lifecycle().stop(&id, None, None).await?;
                let run = match &by {
                    StopBy::Run(run) => Some(run),
                    StopBy::Person => None,
                };
                local.pass_after_stop(containers, &id, run).await;
                drop(turn);
                Ok(None)
            })
            .await
        })
    }

    async fn converge_now(
        &self,
        want: ContainerWant,
        admitted: Option<AdmittedSpec>,
        replaced: Option<Handoff>,
    ) -> Result<EnsuredContainer, Error> {
        let locator = want_locator(&want);
        let fence = start_fence(&want);
        let acting = match &want {
            ContainerWant::Running { container, run, .. } => acting_run(container, run.as_ref()),
            ContainerWant::Stopped { .. }
            | ContainerWant::Gone { .. }
            | ContainerWant::Out { .. }
            | ContainerWant::Held { .. } => None,
        };
        let replan = (!self.in_switch.held()).then(|| want.clone());
        let mut now = self.container_now(&locator).await?;
        let runs = Self::runs(&want, admitted.as_ref());
        let admission = admitted
            .as_ref()
            .map_or(ployz_core::Admission::Free, AdmittedSpec::admission);
        let mut step = plan_container(want, &now, &self.record().phase(), admission);
        // Planned again under the switch lock, which the start keeps until it ends, so a
        // start never lands inside a switch of that Volume.
        let switch = match replan {
            Some(want) if starts_provisioned_holder(&step, &now) => {
                let guard = self.lock_switch().await?;
                now = self.container_now(&locator).await?;
                step = plan_container(want, &now, &self.record().phase(), admission);
                Some(guard)
            }
            Some(_) | None => None,
        };
        // The Container this request created, adopted or started, which the reply reads back.
        let mut acted = None;
        let refusal = match step {
            ContainerStep::Done => {
                let differs = match (runs.id(), now.present()) {
                    (Some(pin), Some(observed)) => {
                        self.image_differs(&observed.container_id, pin).await?
                    }
                    _ => None,
                };
                return Ok(match differs {
                    None => EnsuredContainer::Ensured {
                        now: redacted(now),
                        health: None,
                        verified: None,
                        rotation_written: false,
                    },
                    Some(refusal) => EnsuredContainer::Refused {
                        now: redacted(now),
                        refusal,
                    },
                });
            }
            ContainerStep::Refuse(refusal) => {
                return Ok(EnsuredContainer::Refused {
                    now: redacted(now),
                    refusal,
                });
            }
            ContainerStep::CreateAndStart(new) => match self
                .create_and_start(
                    new,
                    runs,
                    (fence, acting),
                    admitted.ok_or_else(unadmitted)?,
                    switch,
                )
                .await?
            {
                Made::Refused(refusal) => Some(refusal),
                Made::Acted(id, refusal) => {
                    acted = Some(id);
                    refusal
                }
            },
            ContainerStep::Start(id) => {
                crate::progress::phase(ServerPhase::Starting);
                acted = Some(id);
                match runs.id() {
                    Some(pin) if let Some(refusal) = self.image_differs(&id, pin).await? => {
                        Some(refusal)
                    }
                    Some(_) | None => match fence {
                        Some((run, expect)) => {
                            self.start_routed(service_of(&now)?, id, (run, expect), acting, switch)
                                .await?
                        }
                        None => self.start_container(id, switch, acting).await?,
                    },
                }
            }
            ContainerStep::Stop {
                id,
                drain,
                stop,
                by,
            } => {
                crate::progress::phase(ServerPhase::Stopping);
                self.stop_copy(service_of(&now)?, id, (drain, stop), by)
                    .await?
            }
            ContainerStep::Hold { id, by } => {
                crate::progress::phase(ServerPhase::Stopping);
                self.hold_stopped(service_of(&now)?, id, by).await?
            }
            ContainerStep::StopThenRemove {
                id,
                drain,
                anonymous_volumes,
                logs_to_read,
            } => {
                crate::progress::phase(ServerPhase::Stopping);
                let service = service_of(&now)?;
                self.finish_installed(move |local| async move {
                    match local
                        .stop_out_of_rotation(
                            &service,
                            &id,
                            replaced
                                .as_ref()
                                .map_or(Departure::Removal, Departure::Replaced),
                            drain,
                            &StopOptions::default(),
                        )
                        .await
                    {
                        Ok(Ok(_)) => local.await_log_read(&id, logs_to_read).await,
                        Err(Error::Docker(crate::docker::Error::ContainerNotFound(_))) => {}
                        Ok(Err(refusal)) => return Ok(Some(refusal)),
                        Err(error) => return Err(error),
                    }
                    crate::progress::phase(ServerPhase::Removing);
                    let turn = local.service_turn(&service).await?;
                    let containers = local.docker()?;
                    removed(
                        remove_out_of_rotation(
                            &turn,
                            containers,
                            &id,
                            anonymous_volumes.into(),
                            replaced.as_ref(),
                        )
                        .await,
                    )
                })
                .await?
            }
            ContainerStep::Remove {
                id,
                anonymous_volumes,
                logs_to_read,
            } => {
                crate::progress::phase(ServerPhase::Removing);
                let service = now.present().map(ContainerObservation::identity);
                self.finish_installed(move |local| async move {
                    local.await_log_read(&id, logs_to_read).await;
                    let turn = match &service {
                        Some(service) => local.service_turn(service).await?,
                        // Docker no longer has it, so only its records go.
                        None => local.free_turn().await?,
                    };
                    let containers = local.docker()?;
                    removed(
                        remove_out_of_rotation(
                            &turn,
                            containers,
                            &id,
                            anonymous_volumes.into(),
                            replaced.as_ref(),
                        )
                        .await,
                    )
                })
                .await?
            }
        };
        // Read back the Container acted on, never whatever holds the slot by now: another
        // request may have replaced it there since.
        let read = acted.map_or(locator, ContainerLocator::Id);
        let now = redacted(self.container_now(&read).await?);
        Ok(match refusal {
            None => EnsuredContainer::Ensured {
                now,
                health: None,
                verified: None,
                rotation_written: false,
            },
            Some(refusal) => EnsuredContainer::Refused { now, refusal },
        })
    }

    fn ships_logs(&self) -> bool {
        self.record().push_target().is_some()
    }

    async fn await_log_read(&self, container: &ContainerId, logs_to_read: bool) {
        if !logs_to_read || !self.ships_logs() {
            return;
        }
        let (exited_at, log_path) = match self.docker() {
            Ok(containers) => match containers.observation().exit_log_info(container).await {
                Err(crate::docker::Error::ContainerNotFound(_)) => return,
                Ok(info) => info,
                Err(_) => (None, None),
            },
            Err(_) => (None, None),
        };
        let wait = log_read_wait(exited_at, log_path.as_deref(), chrono::Utc::now());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    /// Why `id` may not serve a request pinned to `pin`: it runs another image.
    async fn image_differs(
        &self,
        id: &ContainerId,
        pin: &ployz_core::ImageDigest,
    ) -> Result<Option<ContainerRefusal>, Error> {
        let runs = self.docker()?.lifecycle().image_of(id).await?;
        Ok((runs.as_deref() != Some(pin.as_str())).then(|| {
            refuse(
                ContainerRefusalReason::ImageDiffers,
                format!(
                    "Container {id} runs image {}, not the pinned {pin}",
                    runs.as_deref().unwrap_or("unknown")
                ),
            )
        }))
    }

    pub(super) async fn container_now(
        &self,
        locator: &ContainerLocator,
    ) -> Result<ContainerNow, Error> {
        let containers = self.docker()?;
        let machine_id = self.record().id();
        let observed = match locator {
            ContainerLocator::Id(id) => match containers
                .observation()
                .inspect_managed(id, &machine_id)
                .await
            {
                Ok(observed) => Some(observed),
                Err(crate::docker::Error::ContainerNotFound(_)) => None,
                Err(error) => return Err(error.into()),
            },
            ContainerLocator::Key(slot) => {
                containers
                    .lifecycle()
                    .inspect_slot(&machine_id, slot)
                    .await?
            }
        };
        Ok(observed.map_or_else(
            || ContainerNow::Absent {
                of: locator.clone(),
            },
            ContainerNow::Present,
        ))
    }

    /// A create may adopt a copy another request made since the slot was read, so an
    /// In want's start is fenced like any start of an existing copy. The create runs under
    /// the create lock, and what follows it under the Service's claim.
    async fn create_and_start(
        &self,
        new: NewContainer,
        runs: Runs,
        (fence, acting): (Option<StartFence>, Option<DeploymentLogId>),
        admitted: AdmittedSpec,
        switch: Option<SwitchGuard>,
    ) -> Result<Made, Error> {
        let service = QualifiedService::new(new.slot.namespace.clone(), new.slot.service.clone());
        let outcome = self
            .finish_create(&service.clone(), move |local| async move {
                crate::progress::phase(ServerPhase::Creating);
                let _switch = switch;
                if let Some(run) = &acting
                    && local
                        .docker()?
                        .observation()
                        .run_refused(run, &service)
                        .await?
                {
                    return Ok(Made::Refused(handoff::refusal(run)));
                }
                let sealing = local.docker()?.sealing().clone();
                let created = local
                    .create_container_admitted(CreationFacts {
                        kind: new.slot.kind,
                        namespace: &new.slot.namespace,
                        spec: &new.resolved_spec,
                        creation_key: new.slot.creation_key.as_str().to_owned(),
                        deployment_id: new.deployment_id,
                        r#gen: new.r#gen,
                        image: match (&runs, new.image_prepared) {
                            (Runs::Pinned(pin), _) => ImagePull::Pinned(pin),
                            (Runs::Spec, true) => ImagePull::Prepared,
                            // A sealed login opens only if this pull reaches a registry.
                            (Runs::Spec, false) => ImagePull::Policy(match &new.registry_login {
                                Some(login) => Credential::Sealed {
                                    login,
                                    sealing: &sealing,
                                },
                                None => Credential::Auth(new.registry_auth.as_ref()),
                            }),
                        },
                        admitted,
                        replaces: new.replaces,
                    })
                    .await;
                let created = match created {
                    Ok(created) => created,
                    // Nothing was made, so the reply reads the slot.
                    Err(error) => return create_refusal(error).map(Made::Refused),
                };
                let acted = |refusal| Made::Acted(created.container_id, refusal);
                let local = local.service_turn(&service).await?;
                crate::progress::phase(ServerPhase::Starting);
                // A create may adopt a Container another request made from the same spec,
                // which may run another image: it never starts for a pinned request.
                if let Some(pin) = runs.id()
                    && let Some(refusal) = local.image_differs(&created.container_id, pin).await?
                {
                    return Ok(acted(Some(refusal)));
                }
                let containers = local.docker()?;
                // A racing create adopted a hook another request already started: never run it twice.
                if new.slot.kind == ContainerKind::PreDeployHook {
                    let adopted = containers
                        .observation()
                        .inspect_managed(&created.container_id, &local.record().id())
                        .await?;
                    if !never_started(&adopted) {
                        return Ok(acted(None));
                    }
                    local
                        .approvals
                        .mark_hook_made(new.slot.creation_key.as_str())
                        .await?;
                }
                if let Some((run, expect)) = fence {
                    let refusal = rotation::start_fenced(
                        &local,
                        &service,
                        &created.container_id,
                        (run, expect.as_ref()),
                        acting.as_ref(),
                    )
                    .await?;
                    return Ok(acted(refusal));
                }
                // A create may adopt a Container another request made, so its start is
                // checked as any other.
                if let Some(refusal) =
                    restored_start(&local, &service, &created.container_id, acting.as_ref()).await?
                {
                    return Ok(acted(Some(refusal)));
                }
                local
                    .start_checked(containers, &created.container_id, acting.as_ref())
                    .await?;
                Ok(acted(None))
            })
            .await?;
        Ok(outcome)
    }

    pub(super) async fn create_container_admitted(
        &self,
        facts: CreationFacts<'_>,
    ) -> Result<ContainerCreated, Error> {
        let CreationFacts {
            kind,
            namespace,
            spec,
            creation_key,
            deployment_id,
            r#gen,
            image,
            admitted,
            replaces,
        } = facts;
        let containers = self.docker()?;
        let record = self.record();
        let machine = record.cluster_machine().ok_or(Error::NotParticipating)?;
        // Before its Volumes are ensured, so a refused preview leaves nothing here.
        ployz_core::authority::admit_preview(
            &machine.id,
            namespace,
            admitted.by().admission(),
            &spec.to_requested(),
        )
        .map_err(Error::PreviewRefused)?;
        if ployz_core::PreviewNamespace::of(namespace).is_some() {
            self.approvals
                .open_preview(namespace)
                .await?
                .map_err(Error::PreviewRefused)?;
        }
        let by = admitted.by().clone();
        let mounted = spec
            .volume_graph()
            .mounted_provisioned_volumes()
            .filter_map(|volume| Some((volume.source.docker_volume_name()?.clone(), volume)))
            .collect();
        let inspection = self.inspect_mounts(containers, &mounted).await;
        Box::pin(self.admit_plain_mounts(&machine.id, inspection, Some(&by))).await?;
        let hook = admitted.hook().cloned();
        containers
            .lifecycle()
            .create_with_admission(
                machine,
                ContainerRequest {
                    creation_key: &creation_key,
                    deployment_id: deployment_id.as_ref(),
                    r#gen,
                    replaces: replaces.as_ref(),
                    image,
                    kind,
                    namespace,
                    spec,
                    admitted,
                    admission: async {
                        let identity = QualifiedService::new(namespace.clone(), spec.name.clone());
                        if let Some(run) = (RunEffect::Create {
                            deployment: deployment_id.as_ref(),
                        })
                        .fenced_run()
                            && containers.observation().run_refused(run, &identity).await?
                        {
                            return Err(Error::RunRestored(run.clone()));
                        }
                        match identity.reserved() {
                            Some(ReservedKind::Router) => {
                                let network = self.cluster_network()?;
                                admit_router(namespace, spec, network)?;
                            }
                            Some(_) => admit_door(namespace, spec)?,
                            None => admit_unreserved(spec)?,
                        }
                        // A deploy's hook runs once: a slot whose hook was made and
                        // is now gone is never made again, so it never reruns.
                        if kind == ContainerKind::PreDeployHook
                            && self.approvals.hook_made(&creation_key).await?
                        {
                            return Err(Error::DeployRefused(
                                ployz_core::authority::AuthorityRefusal::Mismatch {
                                    field: MismatchField::HookRun,
                                },
                            ));
                        }
                        // Boxed: its Volume inspections would otherwise grow every create's
                        // future.
                        Box::pin(
                            containers
                                .volumes()
                                .refuse_managed_external(&machine.id, spec),
                        )
                        .await?;
                        Box::pin(self.refuse_second_holder(kind, spec)).await?;
                        if self.name_refuses(&by, kind, &identity).await? {
                            return Err(Error::DeployRefused(
                                ployz_core::authority::AuthorityRefusal::SignedName {
                                    service: identity,
                                },
                            ));
                        }
                        // Taken last, under the turn that checked the caller, so neither an
                        // admission that never got here nor a create refused above keeps it.
                        if let Some(hook) = &hook {
                            hook.take(&self.approvals).await?;
                        }
                        Ok(())
                    },
                    storage: self.observe_storage(),
                    plugin: &self.plugin,
                },
            )
            .await
            .map_err(|error| {
                let Error::Docker(crate::docker::Error::Unadmitted(refusal)) = error else {
                    return error;
                };
                tracing::warn!(
                    service = %spec.name,
                    "create refused right before Docker made it: {refusal}"
                );
                Error::DeployRefused(refusal)
            })
    }
}

/// What a creation did with the slot.
#[derive(Debug)]
enum Made {
    /// It made nothing, so the reply reads the slot.
    Refused(ContainerRefusal),
    /// It made or adopted this Container, and refused to go on with it when it says why.
    Acted(ContainerId, Option<ContainerRefusal>),
}

/// What a stop checks around its drain and the claims it stops under.
trait StopGuard {
    /// Why the stop is refused.
    type Refusal;
    /// The claims the stop runs under.
    type Turn;
    /// What `check` holds through the stop.
    type Held;

    /// Whether a stop that ended a run records it.
    fn records(&self) -> bool;
    /// The run the stop is for, which the Baton passes to; `None` for a person.
    fn baton_run(&self) -> Option<&DeploymentLogId>;
    fn fenced_service(&self, observed: &ContainerObservation) -> Option<&QualifiedService>;
    /// Takes the copy out of ingress, held until the stop ends.
    async fn withdraw(&self, local: &Installed)
    -> Result<Result<Withdrawal, Self::Refusal>, Error>;
    /// Checked once the drain ends, before the turn.
    async fn drained(&self) -> Result<Result<(), Self::Refusal>, Error>;
    /// Taken once `drained` passes and held through the stop.
    async fn turn(&self, local: &Installed) -> Result<Self::Turn, Error>;
    /// Checked under the turn.
    async fn check(&self) -> Result<Result<Self::Held, Self::Refusal>, Error>;
}

/// A stop of a Container that holds a Volume, refused once that Volume's floor is
/// raised above `gen`.
struct Fence<'a> {
    containers: &'a ContainerRuntime,
    container: &'a ContainerId,
    service: QualifiedService,
    fence: Option<(&'a DockerVolumeName, VolumeGen)>,
}

impl<'a> StopGuard for Fence<'a> {
    type Refusal = VolumeGen;
    type Turn = ExclusiveTurn;
    type Held = Option<crate::docker::FloorTurn<'a>>;

    fn records(&self) -> bool {
        false
    }

    fn baton_run(&self) -> Option<&DeploymentLogId> {
        None
    }

    fn fenced_service(&self, _: &ContainerObservation) -> Option<&QualifiedService> {
        None
    }

    /// Marked under the Service's claim shared, so a removal that took a replaced copy's
    /// anonymous volumes on this Container's word finished first. The claim checks no
    /// access, so a cut the floor already refuses returns its holder before queueing
    /// behind work that runs alone.
    async fn withdraw(&self, local: &Installed) -> Result<Result<Withdrawal, VolumeGen>, Error> {
        let _claim = local.withdrawal_claim(&self.service).await;
        Ok(Ok(self.containers.lifecycle().withdraw(*self.container)))
    }

    async fn drained(&self) -> Result<Result<(), VolumeGen>, Error> {
        let Some((name, r#gen)) = self.fence else {
            return Ok(Ok(()));
        };
        Ok(self
            .containers
            .lifecycle()
            .floor_turn()
            .await
            .admit(name, r#gen)
            .await?)
    }

    async fn turn(&self, local: &Installed) -> Result<ExclusiveTurn, Error> {
        local.exclusive_turn().await
    }

    async fn check(&self) -> Result<Result<Self::Held, VolumeGen>, Error> {
        let Some((name, r#gen)) = self.fence else {
            return Ok(Ok(None));
        };
        let mut floor = self.containers.lifecycle().floor_turn().await;
        Ok(floor.admit(name, r#gen).await?.map(|()| Some(floor)))
    }
}

/// A stop of a Container taken out of routing for `target`, refused while a copy is
/// In.
struct Leaving<'a> {
    containers: &'a ContainerRuntime,
    container: &'a ContainerId,
    service: &'a QualifiedService,
    departure: Departure<'a>,
}

#[derive(Clone, Copy)]
enum Departure<'a> {
    Stop(&'a StopBy),
    Removal,
    Replaced(&'a Handoff),
}

impl Departure<'_> {
    fn target(self) -> RotationTarget {
        match self {
            Self::Stop(_) => RotationTarget::Stopped,
            Self::Removal | Self::Replaced(_) => RotationTarget::Gone,
        }
    }
}

impl<'a> Leaving<'a> {
    async fn rotation_turn(&self) -> Result<Result<RotationTurn<'a>, ContainerRefusal>, Error> {
        if let Departure::Stop(by) = self.departure
            && let Some(run) = (RunEffect::Stop { by }).fenced_run()
            && self
                .containers
                .observation()
                .run_refused(run, self.service)
                .await?
        {
            return Ok(Err(handoff::refusal(run)));
        }
        if let Departure::Replaced(handoff) = self.departure
            && let Some(refusal) = handoff_ended(self.containers, handoff).await?
        {
            return Ok(Err(refusal));
        }
        leave_rotation(self.containers, self.container, &self.departure.target()).await
    }

    async fn leave(&self) -> Result<Result<RotationTurn<'a>, ContainerRefusal>, Error> {
        let turn = match self.rotation_turn().await? {
            Ok(turn) => turn,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if let Departure::Stop(StopBy::Person) = self.departure {
            self.containers
                .lifecycle()
                .release_handoff(self.container)
                .await?;
        }
        Ok(Ok(turn))
    }
}

impl<'a> StopGuard for Leaving<'a> {
    type Refusal = ContainerRefusal;
    type Turn = ServiceTurn;
    type Held = ();

    fn records(&self) -> bool {
        matches!(self.departure, Departure::Stop(_))
    }

    fn baton_run(&self) -> Option<&DeploymentLogId> {
        match self.departure {
            Departure::Stop(StopBy::Run(run)) => Some(run),
            Departure::Replaced(handoff) => Some(&handoff.run),
            Departure::Stop(StopBy::Person) | Departure::Removal => None,
        }
    }

    fn fenced_service(&self, observed: &ContainerObservation) -> Option<&QualifiedService> {
        fences_on_stop(&self.departure.target(), observed.rotation()).then_some(self.service)
    }

    /// Marked under the Service's claim shared, as [`Fence`]'s is.
    async fn withdraw(
        &self,
        local: &Installed,
    ) -> Result<Result<Withdrawal, ContainerRefusal>, Error> {
        let _claim = local.withdrawal_claim(self.service).await;
        Ok(self
            .rotation_turn()
            .await?
            .map(|_turn| self.containers.lifecycle().withdraw(*self.container)))
    }

    async fn drained(&self) -> Result<Result<(), ContainerRefusal>, Error> {
        Ok(Ok(()))
    }

    async fn turn(&self, local: &Installed) -> Result<ServiceTurn, Error> {
        local.stop_turn(self.service).await
    }

    async fn check(&self) -> Result<Result<(), ContainerRefusal>, Error> {
        Ok(self.leave().await?.map(|_turn| ()))
    }
}

/// What a Container is created from: a NewContainer's facts, or those of a door or a
/// Volume holder, which have no NewContainer.
pub(super) struct CreationFacts<'a> {
    pub(super) kind: ContainerKind,
    pub(super) namespace: &'a Namespace,
    pub(super) spec: &'a ResolvedServiceSpec,
    pub(super) creation_key: String,
    pub(super) deployment_id: Option<DeploymentLogId>,
    pub(super) r#gen: Gen,
    pub(super) image: ImagePull<'a>,
    pub(super) admitted: AdmittedSpec,
    /// The copy on this Machine the new Container takes the place of.
    pub(super) replaces: Option<ContainerId>,
}

/// Whether Docker still runs the Container's process. Paused and restarting count as
/// running: both can write the Volume again without a start.
fn is_running(runtime: &ContainerRuntimeObservation) -> bool {
    matches!(
        runtime,
        ContainerRuntimeObservation::Running { .. }
            | ContainerRuntimeObservation::Paused
            | ContainerRuntimeObservation::Restarting
    )
}

/// The observation as it goes on the wire: env and Config values redacted, as
/// ListContainers redacts them unless asked.
fn redacted(now: ContainerNow) -> ContainerNow {
    match now {
        ContainerNow::Present(mut observed) => {
            observed.redact_values();
            ContainerNow::Present(observed)
        }
        absent @ ContainerNow::Absent { .. } => absent,
    }
}

/// Whether Docker created the Container but never ran it. A one-shot hook in any
/// other state has already run, or is running, its command.
fn never_started(observed: &ContainerObservation) -> bool {
    matches!(observed.runtime, ContainerRuntimeObservation::Created)
}

#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a creation step carries the whole resolved spec, as the want it came from does"
)]
enum ContainerStep {
    Done,
    Refuse(ContainerRefusal),
    CreateAndStart(NewContainer),
    Start(ContainerId),
    /// Stops a Container already at rest, so its Server holds it there rather than
    /// restarting a stranded ingress.
    Hold {
        id: ContainerId,
        by: StopBy,
    },
    Stop {
        id: ContainerId,
        drain: Drain,
        stop: StopOptions,
        by: StopBy,
    },
    StopThenRemove {
        id: ContainerId,
        drain: Drain,
        anonymous_volumes: AnonymousVolumes,
        logs_to_read: bool,
    },
    Remove {
        id: ContainerId,
        anonymous_volumes: AnonymousVolumes,
        logs_to_read: bool,
    },
}

/// Whether `step` starts a Container, the one `now` observes, that mounts a Provisioned
/// Volume.
fn starts_provisioned_holder(step: &ContainerStep, now: &ContainerNow) -> bool {
    let spec = match (step, now) {
        (ContainerStep::Start(_), ContainerNow::Present(observed)) => {
            observed.resolved_spec.to_requested()
        }
        (ContainerStep::CreateAndStart(new), _) => new.resolved_spec.to_requested(),
        _ => return false,
    };
    spec.volume_graph().mounted_volumes().any(|volume| {
        matches!(
            volume.source.kind(),
            ployz_core::RawVolumeSource::Provisioned { .. }
        )
    })
}

/// What to do for `want` against `now`. A reserved identity holds only a spec this daemon
/// builds, and none mounts a Provisioned Volume, so a start of one that would is refused
/// here: its ensure holds the doors lock, which a Volume step inside the switch takes too,
/// so it must never wait for the switch.
///
/// `admission` is how this Machine admitted the request. A signed request never adopts a
/// Container it didn't admit signed: that copy answers for no name a signed one keeps, and
/// adopting it would skip the write that keeps the name.
fn plan_container(
    want: ContainerWant,
    now: &ContainerNow,
    phase: &LocalMachinePhase,
    admission: ployz_core::Admission,
) -> ContainerStep {
    let step = plan_docker(want, now, phase, admission);
    let reserved = match (&step, now) {
        (ContainerStep::CreateAndStart(new), _) => {
            QualifiedService::new(new.slot.namespace.clone(), new.slot.service.clone()).reserved()
        }
        (ContainerStep::Start(_), ContainerNow::Present(observed)) => {
            observed.identity().reserved()
        }
        _ => None,
    };
    if reserved.is_some() && starts_provisioned_holder(&step, now) {
        return ContainerStep::Refuse(refuse(
            ContainerRefusalReason::InvalidIngress,
            "a reserved Service mounts no Provisioned Volume",
        ));
    }
    step
}

fn plan_docker(
    want: ContainerWant,
    now: &ContainerNow,
    phase: &LocalMachinePhase,
    admission: ployz_core::Admission,
) -> ContainerStep {
    let present = match now {
        ContainerNow::Present(observed) => Some(observed),
        ContainerNow::Absent { .. } => None,
    };
    match want {
        ContainerWant::Running { .. } if !has_cluster_identity(phase) => {
            ContainerStep::Refuse(refuse(
                ContainerRefusalReason::NotParticipating,
                "Machine is not participating",
            ))
        }
        ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } => match present {
            None => ContainerStep::CreateAndStart(new),
            Some(observed) if admission == ployz_core::Admission::Signed && !observed.signed() => {
                ContainerStep::Refuse(refuse(
                    ContainerRefusalReason::SlotOccupied,
                    "the slot holds a Container this server didn't admit from a signed deploy",
                ))
            }
            Some(observed)
                if same_creation(
                    observed,
                    &new.slot.namespace,
                    new.slot.kind,
                    &new.resolved_spec,
                ) =>
            {
                match new.slot.kind {
                    ContainerKind::ServiceContainer => run_step(observed),
                    // Start an unstarted hook only through the admitted create, which
                    // reinspects it there: another request may have started it since.
                    ContainerKind::PreDeployHook if never_started(observed) => {
                        ContainerStep::CreateAndStart(new)
                    }
                    // A hook that ran once is adopted as it is, so its exit status is the reply.
                    ContainerKind::PreDeployHook => ContainerStep::Done,
                }
            }
            Some(_) => ContainerStep::Refuse(refuse(
                ContainerRefusalReason::SlotOccupied,
                "the slot holds a Container created from another spec",
            )),
        },
        ContainerWant::Running {
            container: RunTarget::Existing(locator),
            ..
        } => present.map_or_else(|| not_found(&locator), run_step),
        ContainerWant::Stopped {
            container,
            drain,
            stop,
            run,
        } => match present {
            None => not_found(&container),
            Some(observed) if in_rotation(observed.rotation(), &RotationTarget::Stopped) => {
                ContainerStep::Refuse(in_rotation_refusal(
                    &observed.container_id,
                    observed.rotation(),
                ))
            }
            Some(observed) if is_running(&observed.runtime) => ContainerStep::Stop {
                id: observed.container_id,
                drain,
                stop,
                by: run.map_or(StopBy::Person, StopBy::Run),
            },
            Some(observed) => ContainerStep::Hold {
                id: observed.container_id,
                by: run.map_or(StopBy::Person, StopBy::Run),
            },
        },
        ContainerWant::Gone {
            container,
            drain,
            anonymous_volumes,
        } => match present {
            // The remove helper deletes a spec Docker no longer has a Container for. A slot
            // names no spec row without Docker, so an absent Key is already gone.
            None => match container {
                ContainerLocator::Id(id) => ContainerStep::Remove {
                    id,
                    anonymous_volumes,
                    logs_to_read: false,
                },
                ContainerLocator::Key(_) => ContainerStep::Done,
            },
            Some(observed) if in_rotation(observed.rotation(), &RotationTarget::Gone) => {
                ContainerStep::Refuse(in_rotation_refusal(
                    &observed.container_id,
                    observed.rotation(),
                ))
            }
            Some(observed) if is_running(&observed.runtime) => ContainerStep::StopThenRemove {
                id: observed.container_id,
                drain,
                anonymous_volumes,
                logs_to_read: has_logs_to_read(observed),
            },
            Some(observed) => ContainerStep::Remove {
                id: observed.container_id,
                anonymous_volumes,
                logs_to_read: has_logs_to_read(observed),
            },
        },
        ContainerWant::Out { .. } | ContainerWant::Held { .. } => {
            unreachable!("a rotation want moves no Docker state")
        }
    }
}

/// The run and rotation an In want's start must still match.
type StartFence = (Option<ployz_core::DeploymentLogId>, Option<CopyRotation>);

fn start_fence(want: &ContainerWant) -> Option<StartFence> {
    match want {
        ContainerWant::Running {
            rotation: RunRotation::In { run, expect },
            ..
        } => Some((run.clone(), expect.clone())),
        ContainerWant::Running {
            rotation: RunRotation::Pending,
            ..
        }
        | ContainerWant::Stopped { .. }
        | ContainerWant::Gone { .. }
        | ContainerWant::Out { .. }
        | ContainerWant::Held { .. } => None,
    }
}

pub(super) fn acting_run(
    container: &RunTarget,
    tagged: Option<&DeploymentLogId>,
) -> Option<DeploymentLogId> {
    match (tagged, container) {
        (Some(run), _) => Some(run.clone()),
        (None, RunTarget::New(new)) => new.deployment_id.clone(),
        (None, RunTarget::Existing(_)) => None,
    }
}

async fn restored_start(
    turn: &ServiceTurn,
    service: &QualifiedService,
    id: &ContainerId,
    acting: Option<&DeploymentLogId>,
) -> Result<Option<ContainerRefusal>, Error> {
    let containers = turn.docker()?;
    let observation = containers.observation();
    if acting.is_none()
        && let Some(run) = observation.open_restore(id).await?
    {
        return Ok(Some(handoff::restoring(&run)));
    }
    Ok(observation
        .restored_start(id, service, acting)
        .await?
        .map(|run| handoff::refusal(&run)))
}

async fn leave_rotation<'a>(
    containers: &'a crate::docker::ContainerRuntime,
    container: &ContainerId,
    target: &RotationTarget,
) -> Result<Result<RotationTurn<'a>, ContainerRefusal>, Error> {
    let turn = containers.lifecycle().rotation_turn(container).await?;
    Ok(if in_rotation(turn.rotation(), target) {
        Err(in_rotation_refusal(container, turn.rotation()))
    } else {
        Ok(turn)
    })
}

/// A Container Docker no longer has serves nothing, so only its records go.
async fn remove_out_of_rotation(
    _turn: &ServiceTurn,
    containers: &crate::docker::ContainerRuntime,
    container: &ContainerId,
    volumes: crate::docker::VolumeDisposal,
    replaced: Option<&Handoff>,
) -> Result<Option<ContainerRefusal>, Error> {
    if let Some(handoff) = replaced
        && let Some(refusal) = handoff_ended(containers, handoff).await?
    {
        return Ok(Some(refusal));
    }
    match leave_rotation(containers, container, &RotationTarget::Gone).await {
        Ok(Ok(turn)) => turn.remove(volumes, false).await?,
        Ok(Err(refusal)) => return Ok(Some(refusal)),
        Err(Error::Docker(crate::docker::Error::ContainerNotFound(_))) => {
            containers
                .lifecycle()
                .remove(container, volumes, false)
                .await?;
        }
        Err(error) => return Err(error),
    }
    Ok(None)
}

async fn handoff_ended(
    containers: &crate::docker::ContainerRuntime,
    handoff: &Handoff,
) -> Result<Option<ContainerRefusal>, Error> {
    let now = containers.observation().handoff(&handoff.old).await?;
    Ok((now.as_ref() != Some(handoff)).then(|| {
        refuse(
            ContainerRefusalReason::RotationMismatch,
            "the hand-off ended before the Restore removed the replacement",
        )
    }))
}

fn removed(
    outcome: Result<Option<ContainerRefusal>, Error>,
) -> Result<Option<ContainerRefusal>, Error> {
    match outcome {
        Err(Error::Docker(crate::docker::Error::ContainerNotFound(_))) => Ok(None),
        outcome => outcome,
    }
}

/// The Service of the copy a step acts on, which the plan found present.
fn service_of(now: &ContainerNow) -> Result<QualifiedService, Error> {
    now.present()
        .map(ContainerObservation::identity)
        .ok_or(Error::Docker(crate::docker::Error::NotManaged))
}

fn run_step(observed: &ContainerObservation) -> ContainerStep {
    if is_running(&observed.runtime) {
        ContainerStep::Done
    } else {
        ContainerStep::Start(observed.container_id)
    }
}

fn not_found(locator: &ContainerLocator) -> ContainerStep {
    ContainerStep::Refuse(not_found_refusal(locator))
}

fn not_found_refusal(locator: &ContainerLocator) -> ContainerRefusal {
    let message = match locator {
        ContainerLocator::Id(id) => format!("Container {id} does not exist on this Machine"),
        ContainerLocator::Key(slot) => format!(
            "no Container of {} holds slot {}",
            slot.namespace,
            slot.creation_key.as_str()
        ),
    };
    refuse(ContainerRefusalReason::NotFound, message)
}

fn refuse(reason: ContainerRefusalReason, message: impl Into<String>) -> ContainerRefusal {
    ContainerRefusal {
        reason,
        message: message.into(),
        capability: None,
        last_in: None,
    }
}

#[derive(Debug)]
enum Runs {
    Spec,
    Pinned(ployz_core::ImageDigest),
}

impl Runs {
    fn id(&self) -> Option<&ployz_core::ImageDigest> {
        match self {
            Self::Spec => None,
            Self::Pinned(id) => Some(id),
        }
    }
}

fn want_locator(want: &ContainerWant) -> ContainerLocator {
    match want {
        ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } => ContainerLocator::Key(new.slot.clone()),
        ContainerWant::Running {
            container: RunTarget::Existing(locator),
            ..
        }
        | ContainerWant::Stopped {
            container: locator, ..
        }
        | ContainerWant::Gone {
            container: locator, ..
        }
        | ContainerWant::Out {
            container: locator, ..
        }
        | ContainerWant::Held {
            container: locator, ..
        } => locator.clone(),
    }
}

/// A creation reached Docker with no admission of its spec. Every caller's spec passes
/// [`LocalMachine::admit_spec`] first, so this is a path that skipped it.
fn unadmitted() -> Error {
    Error::Docker(crate::docker::Error::NotAdmitted)
}

fn create_refusal(error: Error) -> Result<ContainerRefusal, Error> {
    use crate::{docker::Error as Docker, docker_image::LoginRefused, sealed_env::OpenError};
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only create-path errors a driver can act on become refusals"
    )]
    let reason = match &error {
        Error::RunRestored(run) => return Ok(handoff::refusal(run)),
        Error::NotParticipating => ContainerRefusalReason::NotParticipating,
        Error::IngressProxyServiceSpec(_) => ContainerRefusalReason::InvalidIngress,
        Error::Docker(
            Docker::IngressHolderNotRunning
            | Docker::TunnelOriginNotRunning
            | Docker::UnrecognizedNetwork,
        ) => {
            return Ok(ContainerRefusal {
                reason: ContainerRefusalReason::InvalidIngress,
                message: ployz_core::error_chain::inline(&error),
                capability: Some(ployz_core::SET_INGRESS_DOORS_CAPABILITY.to_owned()),
                last_in: None,
            });
        }
        Error::Docker(
            Docker::WorkNotAccepted
            | Docker::ServicePlacementMismatch
            | Docker::ProvisionedStorageUnsupported
            | Docker::StorageUnobservable,
        ) => ContainerRefusalReason::NotEligible,
        Error::Docker(Docker::SlotNameOccupied(_)) => ContainerRefusalReason::SlotOccupied,
        Error::Docker(
            Docker::ImagePull(_)
            | Docker::ImageAbsent { .. }
            | Docker::PlacedImageGone { .. }
            | Docker::PlacedImageDisagrees { .. }
            | Docker::Unsigned
            | Docker::DiskFull { .. }
            | Docker::RegistryLogin(
                LoginRefused::Uppercase(_)
                | LoginRefused::OtherHost { .. }
                | LoginRefused::Insecure(_)
                | LoginRefused::Mirrored,
            ),
        ) => ContainerRefusalReason::ImagePullFailed,
        Error::Docker(
            Docker::ExternalVolumeNotFound(_)
            | Docker::VolumeShapeMismatch { .. }
            | Docker::VolumeNotWritable(_)
            | Docker::VolumeHeld { .. }
            | Docker::BatonRefused(_),
        ) => ContainerRefusalReason::VolumesNotPrepared,
        Error::Docker(Docker::ForeignVolume { .. }) => ContainerRefusalReason::ForeignVolume,
        Error::Docker(Docker::Sealed(open)) => match open {
            OpenError::KeyMissing => ContainerRefusalReason::SealingKeyMissing,
            OpenError::KeyUnreadable(_) => return Err(error),
            OpenError::MissingIdentity(_)
            | OpenError::SealedPort
            | OpenError::BadName(_)
            | OpenError::Unbound(_)
            | OpenError::Unopenable(_)
            | OpenError::TunnelToken
            | OpenError::PrivateAccessKey
            | OpenError::BucketCredentials
            | OpenError::RegistryLogin(_)
            | OpenError::ShortLine(_)
            | OpenError::Unsigned(_)
            | OpenError::OutOfReach(_) => ContainerRefusalReason::SealedValueUnopenable,
        },
        _ => return Err(error),
    };
    Ok(refuse(reason, ployz_core::error_chain::inline(&error)))
}

/// Whether a peer pull names its content: an image by digest, kept under no tag or only
/// the tag Ployz keeps for that digest.
#[must_use]
pub fn names_content(pull: &ployz_core::PeerImagePull) -> bool {
    let Some(digest) = ployz_core::ImageRef::new(pull.image()).digest else {
        return false;
    };
    pull.tag().is_none_or(|tag| {
        ployz_core::retained_digest(tag).is_some_and(|kept| kept.as_str() == digest)
    })
}

/// A Writer start's Create, admitted, with the ID of the image it placed before its
/// promote, so the Create after the promote reaches no registry.
#[derive(Clone)]
pub struct PlacedHolder {
    admitted: AdmittedSpec,
    id: String,
}

impl PlacedHolder {
    /// The record a promote to `epoch` writes, so a resend after it at that epoch, for
    /// the same admitted spec, takes the same image.
    pub(crate) fn record(&self, epoch: ployz_core::WriterEpoch) -> Option<ployz_core::PlacedImage> {
        ployz_core::PlacedImage::new(epoch, self.admitted.placement(), &self.id).ok()
    }
}

#[path = "drain_idle.rs"]
mod drain_idle;
#[path = "restore.rs"]
mod restore;
#[path = "rotation.rs"]
mod rotation;

#[cfg(test)]
#[path = "container_tests.rs"]
mod tests;
