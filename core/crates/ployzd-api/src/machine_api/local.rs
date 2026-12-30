//! Local Machine RPC. Listeners take [`super::MachineApi`], not this type.
#![expect(
    clippy::result_large_err,
    reason = "a handler fails with tonic::Status, the RPC error type"
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use ployz_core::{
    CapabilityAdvertisement, ClientKey, ClusterDoorsDeclared, ClusterNamed, ContainerId,
    ContainerList, ContainerObservation, ContractDescription, EndpointSelected, EnvironmentValues,
    Evidence, Gate, GateReason, LiveLogTarget, LiveRoutesRead, LocalMachinePhase, LogMetadata,
    LogOrigin, MachineRpc, OpaquePayload, PROTOCOL_MAJOR, RegistryLoginSet, RegistryLogins,
    RouteAnswer, RoutedAddresses, RoutedCopies, Rpc, RpcError, RpcErrorCode, RpcRequestBody,
    RpcResponse, SelectEndpointRequest, metrics::MetricsLiveReply, op,
};
use tonic::{Request, Response, Status};

use super::provenance::Provenance;
use ployzd_core::machine::local_machine::deploy_lease::{detached, under};
use ployzd_core::{
    certificates::service::{Certificates, PublishError},
    docker::{ContainerRuntime, ImageIngest},
    live_routes::Heard,
    logs::{RpcStream, open_journal_logs, serve_logs},
    machine::{
        AdmittedSpec, BackupError, Caller, LocalMachine, LocalMachineError, LocalMachineRecord,
        RecoveryError, Scope, SealingError, StoreError, local_machine::deploy_lease::Touches,
    },
    management::build_grant::Minter,
    network::{ChoiceRefused, EndpointChoice},
    owners::MachineView,
    progress::ProgressStream,
    runtime_changes::{RuntimeChanges, RuntimeChangesStream},
    sealed_env::SealedRecord,
};

#[derive(Clone)]
pub struct MachineService {
    local: LocalMachine,
    ingest: Arc<ImageIngest>,
    runtime_changes: Arc<RuntimeChanges>,
    pub(crate) builds: Arc<ployzd_core::build::Runner>,
    pub(crate) grants: Arc<ployzd_core::management::BuildGrants>,
    pub(crate) endpoint_chooser: Option<ployzd_core::network::EndpointChooser>,
    pub(crate) published_routes: ployzd_core::serving::Routes,
    /// Takes operators' certificate pairs. `None` where no certificate service runs.
    pub(crate) certificates: Option<Certificates>,
    pub(crate) paths: ployzd_core::network::PathBook,
    /// The daemon's shared Machines view, which ListMachines answers from.
    pub(crate) machines: Option<MachineView>,
    /// GitHub as a test fixes it, in place of `api.github.com` and its issuer.
    #[cfg(test)]
    pub(crate) github: Option<Arc<ployzd_core::machine::local_machine::rule_grant::FixedGithub>>,
}

impl MachineService {
    /// Run every check of a rule build's grant against GitHub, or `None` when this daemon
    /// cannot reach GitHub at all.
    async fn admit_rule_grant(
        &self,
        grant: &ployz_core::RuleGrant,
        holder: Option<&ployz_core::BuildGrantId>,
        sealed: Option<&ployz_core::SealedRecord>,
    ) -> Option<
        Result<ployzd_core::machine::local_machine::rule_grant::AdmittedRule, LocalMachineError>,
    > {
        let now = ployz_core::authority::Timestamp::now();
        #[cfg(test)]
        if let Some(github) = &self.github {
            return Some(
                self.local
                    .admit_rule_grant(grant, holder, sealed, github.as_ref(), github.now(now))
                    .await,
            );
        }
        let github = ployzd_core::machine::local_machine::rule_grant::GithubOnline::shared()?;
        Some(
            self.local
                .admit_rule_grant(grant, holder, sealed, github, now)
                .await,
        )
    }

    #[cfg(test)]
    #[must_use]
    pub fn new(owner: ployzd_core::machine::RecordOwner) -> Self {
        Self::over(LocalMachine::new(owner))
    }

    #[must_use]
    pub(crate) fn with_machines(mut self, machines: MachineView) -> Self {
        self.local = self.local.with_machine_view(Some(machines.clone()));
        self.machines = Some(machines);
        self
    }

    /// A Machine API service over `local`, with the defaults a builder starts from.
    #[must_use]
    pub fn over(local: LocalMachine) -> Self {
        Self {
            local,
            ingest: ImageIngest::new(None, None),
            runtime_changes: Arc::default(),
            builds: ployzd_core::build::Runner::new(Default::default(), Default::default())
                .expect("default Build policy"),
            grants: Arc::default(),
            endpoint_chooser: None,
            paths: ployzd_core::network::PathBook::default(),
            machines: None,
            #[cfg(test)]
            github: None,
            published_routes: ployzd_core::serving::Routes::unavailable(),
            certificates: None,
        }
    }

    /// Serve the calls of the management connection `remote` authenticated. Until a call's
    /// own marks say otherwise, its work is an Operator's that Cloud routed.
    pub(super) fn with_management_client(mut self, remote: ClientKey) -> Self {
        self.local = self.local.at(ployzd_core::machine::Call::new(
            Caller::Management(remote),
            ployz_core::ManagementScope::Operator,
            true,
        ));
        self
    }

    /// This Machine serving `request`: at the scope and Cloud routing its edge marked, from
    /// this Server's local socket when it came over it, else from the connection this
    /// service serves. A routed call reaches its target over the mesh, so only the Server
    /// the caller sits at sees its local socket.
    fn at<T>(&self, request: &Request<T>) -> LocalMachine {
        let caller = if request
            .extensions()
            .get::<tonic::transport::server::UdsConnectInfo>()
            .is_some()
        {
            Caller::LocalSocket
        } else {
            self.local.call().caller()
        };
        self.local.clone().at(Provenance::of(request).call(caller))
    }

    /// Serve through `local` itself, so everything else cloned from it shares its state.
    #[must_use]
    pub(super) fn with_local(mut self, local: LocalMachine) -> Self {
        self.local = match &self.machines {
            Some(machines) => local.with_machine_view(Some(machines.clone())),
            None => local,
        };
        self
    }

    #[cfg(test)]
    #[must_use]
    pub fn with_optional_containers(mut self, containers: Option<ContainerRuntime>) -> Self {
        self.local = self.local.with_containers(containers);
        self
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_volume_plugin(mut self, plugin: ployzd_core::storage::Plugin) -> Self {
        self.local = self.local.with_plugin(plugin);
        self
    }

    /// Take certificate pairs through `certificates`, and report its status in runtime rows.
    #[must_use]
    pub(crate) fn with_certificates(mut self, certificates: Certificates) -> Self {
        self.runtime_changes = Arc::new(RuntimeChanges::with_certificates(certificates.status()));
        self.certificates = Some(certificates);
        self
    }

    /// Image ingest started on first Ensure and stopped with the daemon.
    #[must_use]
    pub fn with_image_ingest(mut self, ingest: Arc<ImageIngest>) -> Self {
        self.ingest = ingest;
        self
    }

    /// Local Machine used to construct routing from this Machine's record.
    #[must_use]
    pub(crate) fn local(&self) -> LocalMachine {
        self.local.clone()
    }

    fn local_record(&self) -> Arc<LocalMachineRecord> {
        self.local.record()
    }

    fn participating(&self) -> Result<Arc<LocalMachineRecord>, LocalMachineError> {
        let record = self.local_record();
        if record.phase() != LocalMachinePhase::Participating {
            return Err(LocalMachineError::NotParticipating);
        }
        if record.assignments().is_empty() {
            return Err(LocalMachineError::DirectoryUnavailable);
        }
        Ok(record)
    }

    /// Hand an operator's endpoint for a peer to this Machine's WireGuard. Only this
    /// Machine's own route changes; the peer's record does not.
    async fn select(&self, request: SelectEndpointRequest) -> Result<EndpointSelected, RpcError> {
        let SelectEndpointRequest { peer, endpoint } = request;
        if peer == self.local_record().id() {
            return Err(RpcError::invalid_argument(
                "a Server does not choose an endpoint for itself",
            ));
        }
        let chooser = self
            .endpoint_chooser
            .as_ref()
            .ok_or_else(|| RpcError::unavailable("WireGuard is not running on this Server"))?;
        let (applied, outcome) = tokio::sync::oneshot::channel();
        chooser
            .send(EndpointChoice {
                peer,
                endpoint,
                applied,
            })
            .await
            .map_err(|_| RpcError::unavailable("WireGuard is not running on this Server"))?;
        match outcome.await {
            Ok(Ok(())) => Ok(EndpointSelected { peer, endpoint }),
            Ok(Err(refused @ ChoiceRefused::UnknownPeer(_))) => {
                Err(RpcError::caused(RpcErrorCode::NotFound, &refused))
            }
            Ok(Err(refused @ (ChoiceRefused::WireGuard | ChoiceRefused::NotSaved))) => {
                Err(RpcError::caused(RpcErrorCode::Internal, &refused))
            }
            Err(_) => Err(RpcError::unavailable(
                "WireGuard is not running on this Server",
            )),
        }
    }

    async fn sealed_record(&self, id: ContainerId) -> Result<Option<SealedRecord>, Status> {
        self.containers()
            .map_err(|error| Status::unavailable(error.message))?
            .observation()
            .sealed_record(&id)
            .await
            .map_err(|error| Status::unavailable(ployz_core::error_chain::inline(&error)))
    }

    async fn opened_keys(&self, id: ContainerId) -> Result<BTreeSet<String>, Status> {
        Ok(self
            .sealed_record(id)
            .await?
            .iter()
            .flat_map(SealedRecord::keys)
            .map(str::to_owned)
            .collect())
    }

    fn containers(&self) -> Result<&ContainerRuntime, RpcError> {
        self.local
            .containers()
            .ok_or_else(|| RpcError::unavailable("Docker is not available"))
    }
}

/// What a unary handler answers.
type Answer = Result<Response<OpaquePayload>, Status>;

type Progressed = Result<Response<ProgressStream>, Status>;

fn served(
    local: &LocalMachine,
    asked: bool,
    work: impl std::future::Future<Output = Answer> + Send + 'static,
) -> Response<ProgressStream> {
    let (pulse, probe) = local.progress();
    ployzd_core::progress::serve(pulse, probe, asked, ployzd_core::progress::busy(work))
}

macro_rules! catalog_ops {
    (package $package:literal unary { $($variant:ident: ($method:ident, $($row:tt)*),)+ } $($rest:tt)*) => {
        /// The catalog's op for a unary method.
        macro_rules! op_of {
            $(($method) => { op::$variant };)+
        }
    };
}
ployz_core::rpc_catalog!(catalog_ops);

/// Runs `$work` under the Deploy fence `$touches` and `$lease` admit, in its own task so
/// the fence lives as long as the work; or answers the refusal.
macro_rules! fenced {
    ($local:expr, $lease:expr, $touches:expr, $work:expr) => {{
        let fence = $local.deploy_fence($lease, $touches).await;
        match fence {
            // Boxed so a large work future is not moved on the stack.
            Ok(fence) => under(fence, Box::pin($work))
                .await
                .unwrap_or_else(|error| Err(internal_response(error))),
            Err(error) => local_error(error),
        }
    }};
}

/// Written as `async_trait` expands an `async fn`, because the attribute leaves a macro in
/// the impl unexpanded.
macro_rules! pass_through {
    (async: [$($method:ident,)+], sync: [$($sync:ident,)+],) => {
        $(pass_through!(@handler $method .await);)+
        $(pass_through!(@handler $sync);)+
    };
    (@handler $method:ident $($await:tt)*) => {
        fn $method<'life0, 'async_trait>(
            &'life0 self,
            request: Request<OpaquePayload>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Answer> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let local = self.at(&request);
                let request = expect::<op_of!($method)>(request)?;
                finish(local.$method(request)$($await)*)
            })
        }
    };
}

#[tonic::async_trait]
impl MachineRpc for MachineService {
    type ExecStream = RpcStream;
    type BuildStream = RpcStream;
    type BuildSourceStream = RpcStream;
    type TailLogsStream = RpcStream;
    type RuntimeChangesStream = RuntimeChangesStream;
    type EnsureContainerStream = ProgressStream;
    type EnsurePinnedContainerStream = ProgressStream;
    type PrepareVolumesStream = ProgressStream;
    type RemoveVolumeStream = ProgressStream;
    type RemoveVolumeExactStream = ProgressStream;
    type PullImageStream = ProgressStream;
    type PullImageFromMachineStream = ProgressStream;
    type RestoreHandoffStream = ProgressStream;

    pass_through! {
        async: [
            enroll,
            enroll_for_recovery,
            recover_sealing_key,
            wrap_recovery_copy,
            recover_with_copy,
            approve_join,
            register,
            set_management_client,
            set_device,
            key_step,
            set_key,
            forget_versions,
            set_push_target,
            update_machine,
            share_sealing_key,
            request_machine_upgrade,
            leave,
            forget,
            prune_images,
            list_kept_volumes,
            list_snapshots,
            set_ingress_doors,
            set_private_access,
            set_backup_bucket,
            change_backups,
            backup_now,
            keep_key_copy,
            read_bucket_key_copy,
            read_bucket_record,
            list_bucket_backups,
            break_deploy_lease,
            list_service_versions,
            recall_versions,
            apply_versions,
            list_deploy_history,
            list_peer_specs,
            drop_peer_specs,
            hold_rule,
            find_rule_copy,
        ],
        sync: [
            prove_cluster,
            acquire_deploy_lease,
            renew_deploy_lease,
            release_deploy_lease,
            list_rules,
        ],
    }

    async fn describe_contract(&self, request: Request<OpaquePayload>) -> Answer {
        expect::<op::DescribeContract>(request)?;
        let record = self.local_record();
        let machine_id = record.id();
        let mut capabilities: BTreeSet<_> =
            CapabilityAdvertisement::Always.capabilities().collect();
        if self.local.containers().is_some() {
            capabilities.extend(CapabilityAdvertisement::Container.capabilities());
        }
        if self.machines.is_some() {
            capabilities.extend(CapabilityAdvertisement::Cluster.capabilities());
        }
        respond(ContractDescription {
            machine_id,
            protocol_major: PROTOCOL_MAJOR,
            daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
            capabilities,
            sealing: self.local.held_sealing(record.phase()),
            attest: self.local.held_attest(record.phase()),
        })
    }

    async fn inspect(&self, request: Request<OpaquePayload>) -> Answer {
        let details = self
            .at(&request)
            .inspect(expect::<op::Inspect>(request)?)
            .await;
        finish(details.map(|mut details| {
            if let Some(ployz_core::TelemetryObservation::Full { host, .. }) =
                &mut details.telemetry
                && details
                    .machine
                    .as_ref()
                    .is_some_and(|machine| machine.accepts_builds)
            {
                host.build_cache_floor_bytes =
                    self.builds.cache_floor_bytes(host.docker_root().total());
            }
            for rtt in &mut details.rtts {
                rtt.path = self.paths.get(&rtt.machine_id);
                rtt.wireguard = self.paths.wireguard(&rtt.machine_id);
            }
            details
        }))
    }

    async fn wrap_sealing_key(&self, request: Request<OpaquePayload>) -> Answer {
        finish(
            self.at(&request)
                .wrap_sealing_key(expect::<op::WrapSealingKey>(request)?),
        )
    }

    async fn pending_joins(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::PendingJoins>(request)?;
        finish(local.pending_joins(request.machine).await)
    }

    async fn confirm_join(&self, request: Request<OpaquePayload>) -> Answer {
        finish(
            self.local
                .confirm_join(expect::<op::ConfirmJoin>(request)?)
                .await,
        )
    }

    async fn select_endpoint(&self, request: Request<OpaquePayload>) -> Answer {
        let request = expect::<op::SelectEndpoint>(request)?;
        match self.select(request).await {
            Ok(selected) => respond(selected),
            Err(error) => respond(error),
        }
    }

    async fn list_machines(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::ListMachines>(request)?;
        let viewed = self.machines.as_ref().and_then(MachineView::current);
        finish(local.list_machines(viewed, request).await.map(|mut list| {
            for machine in &mut list.machines {
                machine.path = self.paths.get(&machine.machine.id);
                machine.wireguard = self.paths.wireguard(&machine.machine.id);
                if let Some(rtt) = self.paths.rtt(&machine.machine.id) {
                    machine.rtt = Some(rtt);
                }
            }
            list
        }))
    }

    async fn list_containers(&self, request: Request<OpaquePayload>) -> Answer {
        let request = expect::<op::ListContainers>(request)?;
        let containers = match self.containers() {
            Ok(containers) => containers,
            Err(error) => return respond(error),
        };
        if let Some(observed) = request.observed {
            if request.namespace.is_some() || request.environment != EnvironmentValues::Redacted {
                return Err(Status::invalid_argument(
                    "Owner scans are complete and redacted",
                ));
            }
            let rows = containers.scans().borrow().containers.clone();
            let rows = ployzd_core::owners::matching(rows, observed)
                .ok_or_else(|| Status::unavailable("Container inspection changed"))?;
            return respond(ContainerList {
                containers: rows.as_ref().clone(),
            });
        }
        let machine_id = self.local_record().id();
        match containers.lifecycle().list_managed(&machine_id).await {
            Ok(mut observations) => {
                if let Some(namespace) = &request.namespace {
                    observations.retain(|observed| observed.namespace == *namespace);
                }
                if request.environment == EnvironmentValues::Redacted {
                    observations
                        .iter_mut()
                        .for_each(ContainerObservation::redact_values);
                }
                respond(ContainerList {
                    containers: observations,
                })
            }
            Err(error) => respond(RpcError::from(&error)),
        }
    }

    async fn inspect_container(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::InspectContainer>(request)?;
        let containers = match self.containers() {
            Ok(containers) => containers,
            Err(error) => return respond(error),
        };
        let machine_id = self.local_record().id();
        match containers
            .observation()
            .inspect_managed_details(&request.container_id, &machine_id)
            .await
        {
            Ok(mut details) => {
                // A read, so the scope as the keys stand now.
                if !matches!(local.scope_now(), Ok(Scope::Full(_))) {
                    match self.opened_keys(request.container_id).await {
                        Ok(opened) => withhold_opened(&mut details.environment, &opened),
                        Err(_) => details.environment = None,
                    }
                }
                respond(details)
            }
            Err(error) => respond(RpcError::from(&error)),
        }
    }

    async fn ensure_container(&self, request: Request<OpaquePayload>) -> Progressed {
        let local = self.at(&request);
        let asked = request.get_ref().asks_progress();
        let request = expect::<op::EnsureContainer>(request)?;
        let refusal = pin_on_ensure(&request.want);
        let service = self.clone();
        Ok(served(&local.clone(), asked, async move {
            match refusal {
                Some(refusal) => respond(refusal),
                None => service.ensure(local, request).await,
            }
        }))
    }

    async fn ensure_pinned_container(&self, request: Request<OpaquePayload>) -> Progressed {
        let local = self.at(&request);
        let asked = request.get_ref().asks_progress();
        let request = expect::<op::EnsurePinnedContainer>(request)?;
        let refusal = pinned_shape(&request.want);
        let service = self.clone();
        Ok(served(&local.clone(), asked, async move {
            match refusal {
                Some(refusal) => respond(refusal),
                None => service.ensure(local, request).await,
            }
        }))
    }

    async fn restore_handoff(&self, request: Request<OpaquePayload>) -> Progressed {
        let local = self.at(&request);
        let asked = request.get_ref().asks_progress();
        let mut request = expect::<op::RestoreHandoff>(request)?;
        Ok(served(&local.clone(), asked, async move {
            let lease = request.deploy_lease.take();
            let service = request.service.clone();
            fenced!(
                local,
                lease.as_ref(),
                Touches::Environment(&service.namespace),
                async move { finish(local.restore_handoff(request).await) }
            )
        }))
    }

    async fn update_container_limits(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::UpdateContainerLimits>(request)?;
        fenced!(
            local,
            request.deploy_lease.as_ref(),
            Touches::Container(&request.container_id),
            {
                let local = local.clone();
                async move {
                    finish(
                        local
                            .update_container_limits(request.container_id, request.spec)
                            .await,
                    )
                }
            }
        )
    }

    async fn update_container_placement(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::UpdateContainerPlacement>(request)?;
        fenced!(
            local,
            request.deploy_lease.as_ref(),
            Touches::Container(&request.container_id),
            {
                let local = local.clone();
                async move {
                    finish(
                        local
                            .update_container_placement(request.container_id, request.spec)
                            .await,
                    )
                }
            }
        )
    }

    async fn inspect_storage(&self, request: Request<OpaquePayload>) -> Answer {
        expect::<op::InspectStorage>(request)?;
        match self
            .local
            .plugin()
            .call::<ployz_core::StorageCapacity>(
                ployzd_core::volume_copy::STORAGE_INSPECT_ROUTE,
                &(),
            )
            .await
        {
            Ok(capacity) => respond(capacity),
            Err(error) => respond(error),
        }
    }

    async fn prepare_volumes(&self, request: Request<OpaquePayload>) -> Progressed {
        let local = self.at(&request);
        let asked = request.get_ref().asks_progress();
        let request = expect::<op::PrepareVolumes>(request)?;
        Ok(served(&local.clone(), asked, async move {
            let names: Vec<_> = request
                .specs
                .iter()
                .flat_map(|spec| spec.volume_graph().mounted_volumes())
                .filter_map(|volume| volume.source.managed_docker_volume_name())
                .cloned()
                .collect();
            let touched: Vec<_> = names.iter().collect();
            fenced!(
                local,
                request.deploy_lease.as_ref(),
                Touches::Volumes(&touched),
                {
                    let local = local.clone();
                    async move {
                        ployzd_core::progress::phase(ployz_core::ServerPhase::PreparingVolumes);
                        finish(local.prepare_volumes(request.specs).await)
                    }
                }
            )
        }))
    }

    async fn list_volumes(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::ListVolumes>(request)?;
        let service = self.clone();
        fenced!(
            local,
            request.deploy_lease.as_ref(),
            Touches::Listing,
            async move { service.listed_volumes(request).await }
        )
    }

    async fn remove_volume(&self, request: Request<OpaquePayload>) -> Progressed {
        let local = self.at(&request);
        let asked = request.get_ref().asks_progress();
        let request = expect::<op::RemoveVolume>(request)?;
        Ok(served(&local.clone(), asked, async move {
            let name = request.name.clone();
            fenced!(
                local,
                request.deploy_lease.as_ref(),
                Touches::Volumes(&[&name]),
                {
                    let local = local.clone();
                    async move {
                        ployzd_core::progress::phase(ployz_core::ServerPhase::Removing);
                        finish(
                            local
                                .remove_volume(request.name, request.force, request.approval)
                                .await,
                        )
                    }
                }
            )
        }))
    }

    async fn remove_volume_exact(&self, request: Request<OpaquePayload>) -> Progressed {
        let local = self.at(&request);
        let asked = request.get_ref().asks_progress();
        let request = expect::<op::RemoveVolumeExact>(request)?;
        Ok(served(&local.clone(), asked, async move {
            let name = request.name.clone();
            fenced!(
                local,
                request.deploy_lease.as_ref(),
                Touches::Volumes(&[&name]),
                {
                    let local = local.clone();
                    async move {
                        ployzd_core::progress::phase(ployz_core::ServerPhase::Removing);
                        finish(
                            local
                                .remove_volume_exact(
                                    request.name,
                                    request.incarnation,
                                    request.force,
                                    request.approval,
                                )
                                .await,
                        )
                    }
                }
            )
        }))
    }

    async fn inspect_volume_copy(&self, request: Request<OpaquePayload>) -> Answer {
        let request = expect::<op::InspectVolumeCopy>(request)?;
        finish(
            self.local
                .volume_verb::<ployz_core::VolumeCopyView>(
                    "InspectVolumeCopy",
                    ployzd_core::volume_copy::VOLUME_INSPECT_ROUTE,
                    &request,
                )
                .await,
        )
    }

    async fn seed_volume(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let mut request = expect::<op::SeedVolume>(request)?;
        let lease = request.deploy_lease.take();
        let names = [request.name.clone(), request.into.clone()];
        let touched: Vec<_> = names.iter().collect();
        fenced!(local, lease.as_ref(), Touches::Volumes(&touched), {
            let local = local.clone();
            async move { finish(local.seed_volume(&request).await) }
        })
    }

    async fn seed_copy(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let mut request = expect::<op::SeedCopy>(request)?;
        let lease = request.seed.deploy_lease.take();
        let names = [request.seed.name.clone(), request.seed.into.clone()];
        let touched: Vec<_> = names.iter().collect();
        let fence = match local
            .deploy_fence(lease.as_ref(), Touches::Volumes(&touched))
            .await
        {
            Ok(fence) => fence,
            Err(error) => return local_error(error),
        };
        // The fence goes with the step, into a restore from a backup that outlives it.
        detached(Box::pin(async move {
            finish(local.seed_copy(request, fence).await)
        }))
        .await
        .unwrap_or_else(|error| Err(internal_response(error)))
    }

    async fn set_volume_size(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let mut request = expect::<op::SetVolumeSize>(request)?;
        let lease = request.deploy_lease.take();
        let names = [request.name.clone()];
        let touched: Vec<_> = names.iter().collect();
        fenced!(local, lease.as_ref(), Touches::Volumes(&touched), {
            let local = local.clone();
            async move { finish(local.set_volume_size(&request).await) }
        })
    }

    async fn snapshot_volume(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let mut request = expect::<op::SnapshotVolume>(request)?;
        let lease = request.deploy_lease.take();
        let names = [request.name.clone()];
        let touched: Vec<_> = names.iter().collect();
        fenced!(local, lease.as_ref(), Touches::Volumes(&touched), {
            let local = local.clone();
            async move { finish(local.snapshot_volume(request).await) }
        })
    }

    async fn mirror_volume(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let mut request = expect::<op::MirrorVolume>(request)?;
        let lease = request.deploy_lease.take();
        let names = match &request.ask {
            ployz_core::MirrorAsk::Land { into, .. } => vec![request.name.clone(), into.clone()],
            ployz_core::MirrorAsk::Start { .. }
            | ployz_core::MirrorAsk::Stop { .. }
            | ployz_core::MirrorAsk::Pull { .. }
            | ployz_core::MirrorAsk::Forget { .. }
            | ployz_core::MirrorAsk::List
            | ployz_core::MirrorAsk::Fence { .. } => vec![request.name.clone()],
        };
        let touched: Vec<_> = names.iter().collect();
        fenced!(local, lease.as_ref(), Touches::Volumes(&touched), {
            let local = local.clone();
            async move { finish(local.mirror_volume(request).await) }
        })
    }

    async fn remove_kept_volumes(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let mut request = expect::<op::RemoveKeptVolumes>(request)?;
        let lease = request.deploy_lease.take();
        let names = request.volumes.clone();
        let fence = match local
            .deploy_fence(lease.as_ref(), Touches::KeptVolumes(&names))
            .await
        {
            Ok(fence) => fence,
            Err(error) => return local_error(error),
        };
        // A Volume kept only after the fence admitted the step is checked again against
        // what the fence covers, inside the removal's mutation.
        let covers = fence.as_ref().map(|fence| fence.covers().clone());
        under(
            fence,
            Box::pin(async move { finish(local.remove_kept_volumes(request, covers).await) }),
        )
        .await
        .unwrap_or_else(|error| Err(internal_response(error)))
    }

    async fn list_trash(&self, request: Request<OpaquePayload>) -> Answer {
        let request = expect::<op::ListTrash>(request)?;
        finish(
            self.local
                .volume_verb::<ployz_core::TrashList>(
                    "ListTrash",
                    ployzd_core::volume_copy::TRASH_LIST_ROUTE,
                    &request,
                )
                .await,
        )
    }

    async fn restore_trash(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let mut request = expect::<op::RestoreTrash>(request)?;
        let lease = request.deploy_lease.take();
        // The restore fences the Volume its entry was once its approval passed and it read
        // the entry, and holds the fence in the detached restore.
        detached(Box::pin(async move {
            finish(local.restore_trash(&request, lease.as_ref()).await)
        }))
        .await
        .unwrap_or_else(|error| Err(internal_response(error)))
    }

    async fn restore_trash_into(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let mut request = expect::<op::RestoreTrashInto>(request)?;
        let lease = request.deploy_lease.take();
        let names = [request.into.clone()];
        let touched: Vec<_> = names.iter().collect();
        fenced!(local, lease.as_ref(), Touches::Volumes(&touched), {
            let local = local.clone();
            async move { finish(local.restore_trash_into(&request).await) }
        })
    }

    async fn empty_trash(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::EmptyTrash>(request)?;
        finish(local.empty_trash(&request).await)
    }

    async fn close_preview(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::ClosePreview>(request)?;
        let namespace = request.namespace.clone();
        fenced!(
            local,
            request.deploy_lease.as_ref(),
            Touches::Environment(&namespace),
            {
                let local = local.clone();
                async move { finish(local.close_preview(request.namespace).await) }
            }
        )
    }

    async fn list_previews(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        expect::<op::ListPreviews>(request)?;
        finish(local.list_previews().await)
    }

    async fn build(
        &self,
        request: Request<tonic::Streaming<OpaquePayload>>,
    ) -> Result<Response<Self::BuildStream>, Status> {
        let containers = self
            .containers()
            .map_err(|error| Status::unavailable(error.message))?;
        Ok(Response::new(ployzd_core::build::start(
            self.at(&request),
            request.into_inner(),
            self.builds.clone(),
            containers.sealing().clone(),
            ployzd_core::build::Caller::Full,
        )))
    }

    async fn build_source(
        &self,
        request: Request<tonic::Streaming<OpaquePayload>>,
    ) -> Result<Response<Self::BuildSourceStream>, Status> {
        let containers = self
            .containers()
            .map_err(|error| Status::unavailable(error.message))?;
        Ok(Response::new(ployzd_core::build::source::start(
            self.at(&request),
            request.into_inner(),
            self.builds.clone(),
            containers.sealing().clone(),
        )))
    }

    async fn exec(
        &self,
        request: Request<tonic::Streaming<OpaquePayload>>,
    ) -> Result<Response<Self::ExecStream>, Status> {
        let containers = self
            .containers()
            .map_err(|error| Status::unavailable(error.message))?;
        let bound = self
            .at(&request)
            .bind_full(ployzd_core::machine::Work::Exec)
            .map_err(local_status)?;
        containers
            .exec(request.into_inner(), bound)
            .await
            .map(Response::new)
    }

    async fn metrics_live(&self, request: Request<OpaquePayload>) -> Answer {
        let request = expect::<op::MetricsLive>(request)?;
        let containers = self
            .containers()
            .map_err(|error| Status::unavailable(error.message))?
            .local_docker()
            .live_stats(&request.scope)
            .await
            .map_err(|error| Status::unavailable(ployz_core::error_chain::inline(&error)))?;
        respond(MetricsLiveReply { containers })
    }

    async fn check_container(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::CheckContainer>(request)?;
        if !matches!(
            request.want,
            ployz_core::ContainerWant::Running {
                container: ployz_core::RunTarget::New(_),
                ..
            }
        ) {
            return respond(RpcError::invalid_argument(
                "a check names a new Container to create",
            ));
        }
        if let Some(refusal) = pin_on_ensure(&request.want) {
            return respond(refusal);
        }
        match local
            .admit_spec(
                &request.want,
                request.rule.as_deref(),
                &request.versions,
                ployzd_core::machine::Admit::CheckWithoutPull,
            )
            .await
        {
            Ok(_) => {
                if let ployz_core::ContainerWant::Running {
                    container: ployz_core::RunTarget::New(new),
                    ..
                } = &request.want
                    && let Err(error) = local.require_confirmable_routes(&new.resolved_spec).await
                {
                    return local_error(error);
                }
                respond(ployz_core::ContainerAdmitted {})
            }
            Err(error) => local_error(error),
        }
    }

    async fn tail_logs(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<Self::TailLogsStream>, Status> {
        let request =
            op::TailLogs::from_request_body(request_body(request)?).map_err(invalid_request)?;
        let record = self.local_record();
        let machine = record
            .machine()
            .ok_or_else(|| Status::unavailable("Machine is not participating"))?;
        let stream = match request.target {
            LiveLogTarget::Container(container_id) => {
                self.containers()
                    .map_err(|error| Status::unavailable(error.message))?
                    .container_logs(&record.id(), &machine.name, container_id, &request.options)
                    .await?
            }
            LiveLogTarget::Machine(service) => {
                let source = open_journal_logs(service.as_str(), &request.options).await?;
                let metadata = LogMetadata {
                    origin: LogOrigin::Machine { service },
                    machine_id: record.id(),
                    machine_name: machine.name.clone(),
                };
                serve_logs(source, metadata, request.options.follow)
            }
        };
        Ok(Response::new(stream))
    }

    async fn runtime_changes(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<Self::RuntimeChangesStream>, Status> {
        let request = op::RuntimeChanges::from_request_body(request_body(request)?)
            .map_err(invalid_request)?;
        let entry_id = self.participating().map_err(local_status)?.id();
        let stream = self
            .runtime_changes
            .subscribe(self.machines.clone(), self.local.clone(), entry_id, request)
            .await?;
        Ok(Response::new(stream))
    }

    async fn install_sealing_key(&self, request: Request<OpaquePayload>) -> Answer {
        sealing_refused(
            self.at(&request)
                .install_sealing_key(expect::<op::InstallSealingKey>(request)?)
                .await,
            ployz_core::INSTALL_SEALING_KEY_CAPABILITY,
        )
    }

    async fn list_images(&self, request: Request<OpaquePayload>) -> Answer {
        let request = expect::<op::ListImages>(request)?;
        let containers = match self.containers() {
            Ok(containers) => containers,
            Err(error) => return respond(error),
        };
        let images = containers
            .images()
            .list_images(request.reference.as_deref(), request.last_tagged)
            .await
            .map_err(|error| ployz_core::caused_status(tonic::Code::Internal, &error))?;
        respond(images)
    }

    async fn ensure_image_ingest(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        expect::<op::EnsureImageIngest>(request)?;
        finish(local.ensure_image_ingest(Arc::clone(&self.ingest)).await)
    }

    async fn pull_image(&self, request: Request<OpaquePayload>) -> Progressed {
        let local = self.at(&request);
        let asked = request.get_ref().asks_progress();
        let request = expect::<op::PullImage>(request)?;
        Ok(served(&local.clone(), asked, async move {
            if request.image.is_empty() {
                return respond(RpcError::invalid_argument("image is required"));
            }
            finish(local.pull_image(request).await)
        }))
    }

    async fn pull_image_from_machine(&self, request: Request<OpaquePayload>) -> Progressed {
        let local = self.at(&request);
        let asked = request.get_ref().asks_progress();
        let request = expect::<op::PullImageFromMachine>(request)?;
        Ok(served(&local.clone(), asked, async move {
            if request.pull.image().is_empty() {
                return respond(RpcError::invalid_argument("image is required"));
            }
            finish(local.pull_image_from_machine(request).await)
        }))
    }

    async fn await_peer_pull_sent(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::AwaitPeerPullSent>(request)?;
        finish(local.await_peer_pull_sent(request).await)
    }

    async fn mint_build_grant(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::MintBuildGrant>(request)?;
        // Refused before the mint, which opens the Sealed record to check it. A rule
        // build's grant passes enforcement only once every check of its proof passed.
        let scope = match local.scope_now() {
            Ok(scope) => scope,
            Err(error) => return local_error(error),
        };
        let minter = match (&request.rule, scope) {
            (None, Scope::Operator) => {
                return local_error(LocalMachineError::BuildRefused {
                    capability: ployz_core::MINT_BUILD_GRANT_CAPABILITY,
                });
            }
            // Bound before the mint opens the Sealed record, which it does only while a key
            // change would wait for it. A key change once it opened leaves the grant serving
            // nothing.
            (None, Scope::Full(_)) => match local
                .refuse_departing()
                .and_then(|()| local.bind_full(ployzd_core::machine::Work::BuildGrant))
            {
                Ok(bound) => Minter::Full(bound),
                Err(error) => return local_error(error),
            },
            (Some(grant), _) => {
                if let Err(error) = local.refuse_departing() {
                    return local_error(error);
                }
                let admitted =
                    self.admit_rule_grant(grant, request.holder.as_ref(), request.sealed.as_ref());
                let Some(admitted) = admitted.await else {
                    return respond(RpcError::unavailable(
                        "This Server cannot reach GitHub to check a rule build",
                    ));
                };
                match admitted {
                    Ok(admitted) => Minter::Rule(admitted),
                    Err(error) => {
                        return leave_refusal(&local).unwrap_or_else(|| local_error(error));
                    }
                }
            }
        };
        match ployzd_core::management::build_grant::mint(
            &self.grants,
            &local,
            Arc::clone(&self.ingest),
            request,
            minter,
        )
        .await
        {
            Ok(Ok(minted)) => respond(minted),
            Ok(Err(refused)) => leave_refusal(&local).unwrap_or_else(|| respond(refused)),
            Err(error) => leave_refusal(&local).unwrap_or_else(|| local_error(error)),
        }
    }

    async fn inspect_build_grant(&self, request: Request<OpaquePayload>) -> Answer {
        let request = expect::<op::InspectBuildGrant>(request)?;
        match self.grants.inspect(&request.id) {
            Ok(inspected) => respond(inspected),
            Err(error) => respond(error),
        }
    }

    async fn publish_certificate_material(&self, request: Request<OpaquePayload>) -> Answer {
        let caller = self.at(&request);
        let request = expect::<op::PublishCertificateMaterial>(request)?;
        if let Err(error) = self.participating() {
            return local_error(error);
        }
        let Some(certificates) = &self.certificates else {
            return local_error(LocalMachineError::Unavailable(
                "Certificate publication is unavailable.",
            ));
        };
        match certificates.publish(caller, request).await {
            Ok(published) => respond(published),
            Err(PublishError::Policy(error)) => local_error(error),
            Err(error @ PublishError::Material(_)) => {
                respond(RpcError::invalid_argument(error.to_string()))
            }
            Err(error @ PublishError::NotHolder) => respond(RpcError::conflict(error.to_string())),
            Err(error @ PublishError::Io(_)) => {
                respond(RpcError::caused(RpcErrorCode::Internal, &error))
            }
            Err(error @ PublishError::Unavailable) => {
                respond(RpcError::unavailable(error.to_string()))
            }
        }
    }

    async fn read_live_routes(&self, request: Request<OpaquePayload>) -> Answer {
        if !self.published_routes.available() {
            return local_error(LocalMachineError::Unavailable(
                "Route publication is unavailable.",
            ));
        }
        let request = expect::<op::ReadLiveRoutes>(request)?;
        let Some(waits) = self.local.route_waits() else {
            return respond(RpcError::unavailable(
                "This Server can't read its proxies' routes yet.",
            ));
        };
        let membership = match self.local.viewed_route_membership().await {
            Ok(membership) => membership,
            Err(error) => return local_error(error),
        };
        let roster: BTreeSet<_> = membership.ackers.listed().collect();
        let services: Vec<_> = request
            .questions
            .iter()
            .map(|question| {
                let listed = if question.proxies.is_empty() {
                    roster.clone()
                } else {
                    question.proxies.clone()
                };
                (question.service.clone(), listed)
            })
            .collect();
        let heard = waits
            .read(
                request.questions,
                &membership.proxies(),
                Duration::from_millis(u64::from(request.within_ms)),
            )
            .await;
        let answers = heard
            .into_iter()
            .zip(services)
            .map(|((token, mut heard), (service, listed))| RouteAnswer {
                token,
                routes: listed
                    .iter()
                    .map(|machine| {
                        let routes = match heard.remove(machine) {
                            Some(Heard::Answered(mut answer)) => {
                                Some(answer.remove(&service).unwrap_or_default())
                            }
                            _ => None,
                        };
                        (*machine, routes)
                    })
                    .collect(),
            })
            .collect();
        respond(LiveRoutesRead {
            answers,
            complete: membership.ackers.complete(),
            held_up_by: (self.local.holding_up_routes().into_iter())
                .map(|(id, _)| id)
                .collect(),
        })
    }

    async fn read_routed_addresses(&self, request: Request<OpaquePayload>) -> Answer {
        if !self.published_routes.available() {
            return local_error(LocalMachineError::Unavailable(
                "Route publication is unavailable.",
            ));
        }
        expect::<op::ReadRoutedAddresses>(request)?;
        respond(RoutedAddresses {
            routes: self.published_routes.read(None, None).await.addresses,
        })
    }

    async fn read_routed_copies(&self, request: Request<OpaquePayload>) -> Answer {
        if !self.published_routes.available() {
            return local_error(LocalMachineError::Unavailable(
                "Route publication is unavailable.",
            ));
        }
        let request = expect::<op::ReadRoutedCopies>(request)?;
        let published = self
            .published_routes
            .read(request.wait_for_change_ms, request.after_revision)
            .await;
        let routes = published.evidence.answer(&request.asked);
        respond(RoutedCopies {
            machine: self.local.record().id(),
            routes,
            revision: Some(published.count),
        })
    }

    async fn read_cluster_name(&self, request: Request<OpaquePayload>) -> Answer {
        expect::<op::ReadClusterName>(request)?;
        match self.participating() {
            Ok(record) => respond(ClusterNamed {
                name: record.cluster_name(),
            }),
            Err(error) => local_error(error),
        }
    }

    async fn set_cluster_name(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::SetClusterName>(request)?;
        if let Err(error) = self.participating() {
            return local_error(error);
        }
        match local.set_cluster_name(request.name.clone()).await {
            Ok(_) => respond(ClusterNamed {
                name: Some(request.name),
            }),
            Err(error) => local_error(error),
        }
    }

    async fn set_cluster_doors(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::SetClusterDoors>(request)?;
        if !request.doors.is_known() {
            return respond(
                RpcError::invalid_argument(
                    "This Server declares only the Public and Tunnel Doors.",
                )
                .with_details(serde_json::json!({
                    "capability": ployz_core::SET_CLUSTER_DOORS_CAPABILITY,
                })),
            );
        }
        if let Err(error) = self.participating() {
            return local_error(error);
        }
        match local.set_cluster_doors(Some(request.doors.clone())).await {
            Ok(_) => respond(ClusterDoorsDeclared {
                doors: request.doors,
            }),
            Err(error) => local_error(error),
        }
    }

    async fn set_registry_login(&self, request: Request<OpaquePayload>) -> Answer {
        let local = self.at(&request);
        let request = expect::<op::SetRegistryLogin>(request)?;
        if let Err(error) = self.participating() {
            return local_error(error);
        }
        let host = request.change.host().to_owned();
        match local.set_registry_login(request).await {
            Ok(changed) => respond(RegistryLoginSet { host, changed }),
            Err(error) => local_error(error),
        }
    }

    async fn list_registry_logins(&self, request: Request<OpaquePayload>) -> Answer {
        expect::<op::ListRegistryLogins>(request)?;
        match self.participating() {
            Ok(_) => respond(RegistryLogins {
                hosts: self.local.registry_logins(),
            }),
            Err(error) => local_error(error),
        }
    }

    async fn resolve_image(&self, request: Request<OpaquePayload>) -> Answer {
        let image = expect::<op::ResolveImage>(request)?.image;
        if let Err(error) = self.participating() {
            return local_error(error);
        }
        if image.contains('@') || !ployz_core::is_image_reference(&image) {
            return respond(RpcError::invalid_argument(
                "Name the image by its tag, like ghcr.io/acme/web:1.4.",
            ));
        }
        finish(self.local.resolve_image(&image).await)
    }
}

impl MachineService {
    async fn listed_volumes(&self, request: ployz_core::ListVolumesRequest) -> Answer {
        let machine_id = self.local_record().id();
        let containers = match self.containers() {
            Ok(containers) => containers,
            Err(error) => return respond(error),
        };
        if let Some(observed) = request.observed {
            let rows = containers.scans().borrow().volumes.clone();
            let rows = ployzd_core::owners::matching(rows, observed)
                .ok_or_else(|| Status::unavailable("Volume inspection changed"))?;
            return respond(ployz_core::VolumeInventory {
                volumes: rows.as_ref().clone(),
                ..Default::default()
            });
        }
        match containers.volumes().list_volumes(&machine_id).await {
            Ok(inventory) => respond(inventory),
            Err(error) => respond(RpcError::from(&error)),
        }
    }

    /// Admit and converge one Container, for ensure.v1 and the pinned route alike. Admission
    /// reads the spec alone, never the pin.
    async fn ensure(
        &self,
        local: LocalMachine,
        request: ployz_core::EnsureContainerRequest,
    ) -> Answer {
        let want = request.want.clone();
        fenced!(
            local,
            request.deploy_lease.as_ref(),
            Touches::Want(&want),
            {
                let local = local.clone();
                async move { Self::ensure_admitted(local, request).await }
            }
        )
    }

    async fn ensure_admitted(
        local: LocalMachine,
        request: ployz_core::EnsureContainerRequest,
    ) -> Answer {
        let creation = Creation::of(&request.want);
        let admitted = match local
            .admit_ensure(&request.want, request.rule.as_deref(), &request.versions)
            .await
        {
            Ok(admitted) => admitted,
            Err(error) => return local_error(error),
        };
        let issued = admitted.as_ref().and_then(AdmittedSpec::verified);
        let ensured = Box::pin(local.ensure_container(request.want, admitted)).await;
        if let Some(creation) = creation {
            let outcome =
                ployzd_core::docker::outcome_of(ensured.as_ref().map_err(ToString::to_string));
            creation.record(&local, outcome).await;
        }
        finish(ensured.map(|ensured| match ensured {
            ployz_core::EnsuredContainer::Ensured {
                now,
                health,
                rotation_written,
                ..
            } => ployz_core::EnsuredContainer::Ensured {
                now,
                health,
                verified: issued,
                rotation_written,
            },
            refused @ ployz_core::EnsuredContainer::Refused { .. } => refused,
        }))
    }
}

/// A new Service copy an ensure asks for, which leaves a row in its Service's deploy
/// history however the ensure ends once admission let it through. A refused caller
/// leaves none, so it can't push a Service's real rows out.
struct Creation {
    service_id: ployz_core::ServiceId,
    deployment_id: Option<ployz_core::DeploymentLogId>,
    digest: Option<ployz_core::authority::PayloadDigest>,
}

impl Creation {
    fn of(want: &ployz_core::ContainerWant) -> Option<Self> {
        let ployz_core::ContainerWant::Running {
            container: ployz_core::RunTarget::New(new),
            ..
        } = want
        else {
            return None;
        };
        if new.slot.kind != ployz_core::ContainerKind::ServiceContainer {
            return None;
        }
        // A version signs a source build's source, so its digest is the source's.
        let mut spec = new.resolved_spec.to_requested();
        if let Some(Ok(image)) = new.source_built.as_ref().map(|built| built.source.image()) {
            spec.container.image = image;
        }
        Some(Self {
            service_id: new.resolved_spec.service_id,
            deployment_id: new.deployment_id.clone(),
            digest: ployz_core::authority::PayloadDigest::of(&spec, &new.slot.namespace).ok(),
        })
    }

    /// A failed write only warns: the ensure's answer stands.
    async fn record(self, local: &LocalMachine, outcome: ployz_core::CreationOutcome) {
        let Some(containers) = local.containers() else {
            return;
        };
        let record = ployz_core::DeployRecord {
            at: ployz_core::authority::Timestamp::now(),
            deployment_id: self.deployment_id,
            digest: self.digest,
            outcome,
        };
        if let Err(error) = containers
            .specs()
            .record_deploy(self.service_id, record)
            .await
        {
            tracing::warn!(
                error = %ployz_core::error_chain::inline(&error),
                "could not record a creation in its Service's deploy history"
            );
        }
    }
}

/// ensure.v1 refuses a pin, now and later: a daemon from before the pinned route ignores
/// one, so a pin travels only on the route that requires it.
fn pin_on_ensure(want: &ployz_core::ContainerWant) -> Option<RpcError> {
    let ployz_core::ContainerWant::Running {
        container: ployz_core::RunTarget::New(new),
        ..
    } = want
    else {
        return None;
    };
    new.image_id
        .is_some()
        .then(|| pinned_refusal("ensure.v1 takes no image ID; send it on the pinned route"))
}

/// Why the pinned route refuses `want` before admission, if it does. It takes one
/// Pending Service Container whose spec names its image by tag, with the image ID it
/// must run, answered once health settles, and nothing a Deploy's pull would carry.
fn pinned_shape(want: &ployz_core::ContainerWant) -> Option<RpcError> {
    let ployz_core::ContainerWant::Running {
        container: ployz_core::RunTarget::New(new),
        rotation: ployz_core::RunRotation::Pending,
        ..
    } = want
    else {
        return Some(pinned_refusal(
            "the pinned route only creates a new Pending Container",
        ));
    };
    let spec = &new.resolved_spec;
    let why = if new.image_id.is_none() {
        "a pinned creation names the image ID it runs"
    } else if ployz_core::authority::deploy::content_addressed(&spec.container.image) {
        "the spec's image already names its content; send it on ensure.v1"
    } else if new.slot.kind != ployz_core::ContainerKind::ServiceContainer {
        "the pinned route creates only Service Containers"
    } else if new.answer != ployz_core::AnswerWhen::Settled {
        "a pinned creation answers once its health settles"
    } else if new.slot.service != spec.name {
        "the slot names another Service than the spec"
    } else if ployz_core::QualifiedService::new(new.slot.namespace.clone(), spec.name.clone())
        .reserved()
        .is_some()
    {
        "the pinned route creates no reserved Service"
    } else if new.registry_auth.is_some() || new.registry_login.is_some() || !new.image_prepared {
        "a pinned creation pulls nothing for the caller"
    } else {
        return None;
    };
    Some(pinned_refusal(why))
}

/// Whether every name `pull` writes is the retention name of the content it copies, which
/// the copy checks against the content before writing. Image Cleanup alone reads those
/// names, so an Operator may write them; any other name a Full creation may run.
fn pinned_refusal(message: &str) -> RpcError {
    RpcError::invalid_argument(message).with_details(
        serde_json::json!({ "capability": ployz_core::ENSURE_PINNED_CONTAINER_CAPABILITY }),
    )
}

fn local_error(error: LocalMachineError) -> Answer {
    respond(local_failure(error)?)
}

fn local_status(error: LocalMachineError) -> Status {
    match local_failure(error) {
        Ok(error) if error.code == RpcErrorCode::Unavailable => Status::unavailable(error.message),
        Ok(error) => Status::internal(error.message),
        Err(status) => status,
    }
}

/// The directories a write that ran out of room may have gone to.
fn full_dirs(error: &LocalMachineError) -> Option<Vec<std::path::PathBuf>> {
    let data = ployz_core::MachineLayout::production()
        .data_dir()
        .to_path_buf();
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = source {
        if let Some(sqlite) = error.downcast_ref::<rusqlite::Error>()
            && sqlite.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)
        {
            return Some(vec![data]);
        }
        let io_full = error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::StorageFull);
        let docker_full = error
            .downcast_ref::<bollard::errors::Error>()
            .is_some_and(|docker| {
                docker
                    .to_string()
                    .contains(ployzd_core::docker::OUT_OF_SPACE)
            });
        if io_full || docker_full {
            return Some(vec![
                ployzd_core::docker::CONTAINERD_ROOT.into(),
                "/var/lib/docker".into(),
                data,
            ]);
        }
        source = error.source();
    }
    None
}

fn disk_full(error: &LocalMachineError) -> Option<RpcError> {
    if let LocalMachineError::Departing { .. }
    | LocalMachineError::Docker(
        ployzd_core::docker::Error::DiskFull { .. }
        | ployzd_core::docker::Error::ImagePull(_)
        | ployzd_core::docker::Error::PeerPull(_),
    ) = error
    {
        return None;
    }
    let (dir, free_bytes) = full_dirs(error)?
        .into_iter()
        .filter_map(|dir| {
            dir.ancestors().find_map(|on| {
                let (_, free_bytes) = ployzd_core::host_capacity::filesystem_space(on).ok()?;
                Some((on.to_path_buf(), free_bytes))
            })
        })
        .min_by_key(|(_, free_bytes)| *free_bytes)?;
    Some(
        RpcError::caused(RpcErrorCode::Internal, error).with_evidence(&ployz_core::DiskFull {
            dir: dir.display().to_string(),
            free_bytes,
        }),
    )
}

/// `error` as the [`RpcError`] it answers, or the [`Status`] it fails the call with.
fn local_failure(error: LocalMachineError) -> Result<RpcError, Status> {
    if matches!(error, LocalMachineError::DockerUnavailable)
        && ployzd_core::docker::unix_socket_down()
    {
        return Ok(RpcError::docker_down());
    }
    if let Some(full) = disk_full(&error) {
        return Ok(full);
    }
    match error {
        // A source that fails the call outright has no details to mark.
        LocalMachineError::Departing { server, source } => {
            Ok(local_failure(*source)?.overlapping_leave(&server))
        }
        LocalMachineError::ManagementRevoked => Err(ployz_core::caused_status(
            tonic::Code::Unauthenticated,
            &error,
        )),
        LocalMachineError::ReadOnly => Err(ployz_core::hinted_status(
            tonic::Code::PermissionDenied,
            &error,
            serde_json::json!({ "capability": ployz_core::MANAGEMENT_SCOPE_CAPABILITY }),
        )),
        LocalMachineError::OnlyCloudManagesSlots | LocalMachineError::NeedsFullScope => Err(
            ployz_core::caused_status(tonic::Code::PermissionDenied, &error),
        ),
        LocalMachineError::DeployRefused(ployz_core::authority::AuthorityRefusal::VolumeNotGranted {
            code, ref named, ..
        }) => {
            let gate = Gate::new(ployz_core::SIGNED_VERSION_CAPABILITY)
                .because(ployz_core::GateReason::VolumeNotGranted);
            let gate = match named {
                Some(named) => gate.next(&named.scope_line(code)),
                None => gate,
            };
            Err(gated(tonic::Code::PermissionDenied, &error, &gate))
        }
        LocalMachineError::DeployRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::SIGNED_VERSION_CAPABILITY).next("ployz deploy from an approved device"),
        )),
        LocalMachineError::RuleDeployRefused(ref refusal) => {
            let gate = Gate::new(ployz_core::DEPLOY_RULE_CAPABILITY);
            let gate = match refusal.next() {
                Some(next) => gate.next(next),
                None => gate,
            };
            let gate = match refusal.reason() {
                Some(reason) => gate.because(reason),
                None => gate,
            };
            Err(gated(tonic::Code::PermissionDenied, &error, &gate))
        }
        LocalMachineError::BuildRefused { capability } => Err(build_refused(&error, capability)),
        LocalMachineError::PrivateAccessRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::PRIVATE_ACCESS_APPROVAL_CAPABILITY).next(
                "ployz private-access on from an approved device, or Connect in the dashboard with your passkey",
            ),
        )),
        LocalMachineError::TrashRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::TRASH_APPROVAL_CAPABILITY).next(
                "ployz volume trash on the Server, or the Server's Trash in the dashboard with your passkey",
            ),
        )),
        LocalMachineError::TrashIntoRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::RESTORE_TRASH_INTO_CAPABILITY).next(
                "the Server's Trash in the dashboard with your passkey, or the full-access CLI",
            ),
        )),
        LocalMachineError::VolumeDeleteRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::VOLUME_DELETE_APPROVAL_CAPABILITY).next(
                "ployz login on this computer, or update ployz on it if it's already approved",
            ),
        )),
        LocalMachineError::RemovalRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::FORGET_MACHINE_CAPABILITY).next(
                "ployz server rm from an approved device, or remove the Server in the dashboard with your passkey",
            ),
        )),
        LocalMachineError::MirrorStopRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::MIRROR_VOLUME_CAPABILITY).next(
                "ployz volume mirror rm from the full-access CLI, or Remove in the dashboard with your passkey",
            ),
        )),
        LocalMachineError::RuleGrantRefused(_)
        | LocalMachineError::RuleProofRefused(_)
        | LocalMachineError::RuleRunnerRefused(_)
        | LocalMachineError::RuleHeadUnread(_) => Err(build_refused(
            &error,
            ployz_core::BUILD_GRANT_RULE_CAPABILITY,
        )),
        LocalMachineError::KeyRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::KEY_STEP_CAPABILITY),
        )),
        LocalMachineError::CopyRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::SEED_COPY_CAPABILITY),
        )),
        LocalMachineError::PreviewRefused(_)
        | LocalMachineError::Docker(ployzd_core::docker::Error::PreviewRefused(_)) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::PREVIEW_HOME_CAPABILITY),
        )),
        LocalMachineError::ForgetRefused(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::FORGET_VERSIONS_CAPABILITY),
        )),
        LocalMachineError::MemberRemoved(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::JOIN_APPROVAL_CAPABILITY)
                .because(GateReason::MemberRemoved)
                .next(
                    "ployz server add --reset with a new token; reinstall first if it never finished joining",
                ),
        )),
        LocalMachineError::JoinConsumed(_) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::JOIN_APPROVAL_CAPABILITY)
                .because(GateReason::JoinAlreadyAdmitted)
                .inspecting(&["ployz server ls"]),
        )),
        LocalMachineError::Store(StoreError::FirstKeySpent) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::ENROLL_MACHINE_CAPABILITY)
                .because(GateReason::FirstKeySpent)
                .next("sudo ployz key add LINE on this Server, with the key line from your install command"),
        )),
        LocalMachineError::Store(StoreError::NoFirstKey) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::ENROLL_MACHINE_CAPABILITY)
                .because(GateReason::NoFirstKey)
                .next("ployz server add --command, then run the line it prints on this Server"),
        )),
        LocalMachineError::Store(StoreError::JoinUnanchored) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::JOIN_APPROVAL_CAPABILITY).next(
                "copy the install command again, or run sudo ployz key add LINE on this Server",
            ),
        )),
        LocalMachineError::Store(StoreError::JoinTrustMissing { .. }) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::JOIN_TRUST_CAPABILITY),
        )),
        LocalMachineError::JoinRefused(_)
        | LocalMachineError::Store(StoreError::JoinRefused(_) | StoreError::NotFirstKey { .. }) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::JOIN_APPROVAL_CAPABILITY)
                .next("ployz device approve --join CODE from an approved device"),
        )),
        LocalMachineError::Store(error) => Ok(store_error(error)),
        LocalMachineError::JoinRecord(_) => Err(internal_response(error)),
        LocalMachineError::ApprovalRecord(_) => Err(internal_response(error)),
        LocalMachineError::NotParticipating => {
            Ok(RpcError::unavailable("Machine is not participating"))
        }
        LocalMachineError::Unavailable(reason) => Ok(RpcError::unavailable(reason)),
        LocalMachineError::DirectoryUnavailable
        | LocalMachineError::ClusterNetworkPending
        | LocalMachineError::ServersSilent(_)
        | LocalMachineError::ApprovalWaits(_)
        | LocalMachineError::RoutesHeldUp(_) => {
            Ok(RpcError::unavailable(error.to_string()))
        }
        // A lagging Server gets the declaration on its next members offer, so the caller
        // asks again.
        LocalMachineError::DoorNotDeclared(_) => Ok(RpcError::unavailable(error.to_string())),
        LocalMachineError::WorkNotStopped(_) => {
            Ok(RpcError::caused(RpcErrorCode::Internal, &error))
        }
        LocalMachineError::DockerUnavailable => {
            Ok(RpcError::unavailable("Docker is not available"))
        }
        LocalMachineError::PasskeyIsDevice(_)
        | LocalMachineError::SettingConflict(_)
        | LocalMachineError::DeviceIsPasskey(_)
        | LocalMachineError::KeyHeld { .. }
        | LocalMachineError::KeyIsClient(_)
        | LocalMachineError::CredentialHeld { .. }
        | LocalMachineError::RunRestored(_) => {
            Ok(RpcError::caused(RpcErrorCode::Conflict, &error))
        }
        LocalMachineError::DeployLeaseLost => Ok(RpcError::caused(RpcErrorCode::Conflict, &error)
            .with_details(serde_json::json!({
                "reason": ployz_core::DEPLOY_LEASE_LOST,
                "capability": ployz_core::ACQUIRE_DEPLOY_LEASE_CAPABILITY,
            }))),
        LocalMachineError::DeployLeaseHeld => Ok(RpcError::caused(RpcErrorCode::Conflict, &error)
            .with_details(serde_json::json!({
                "reason": ployz_core::DEPLOY_LEASE_HELD,
                "capability": ployz_core::BREAK_DEPLOY_LEASE_CAPABILITY,
            }))),
        LocalMachineError::JoinerCannotFollowDoors { ref joiner } => Ok(RpcError::unsupported(
            error.to_string(),
        )
        .with_details(serde_json::json!({
            "target": joiner.to_string(),
            "capability": ployz_core::SET_CLUSTER_DOORS_CAPABILITY,
            "next": "upgrade ployz where the join runs, then rerun it",
        }))),
        LocalMachineError::JoinerCannotReadLogins { .. } => Ok(RpcError::unsupported(
            error.to_string(),
        )
        .with_details(serde_json::json!({
            "capability": ployz_core::SET_REGISTRY_LOGIN_CAPABILITY,
            "next": "upgrade Ployz on the joining Server and where the join runs, then rerun it",
        }))),
        LocalMachineError::ServersCannotReadLogins(ref servers) => Ok(RpcError::unsupported(
            error.to_string(),
        )
        .with_details(serde_json::json!({
            "servers": servers,
            "capability": ployz_core::SET_REGISTRY_LOGIN_CAPABILITY,
            "next": "upgrade each one with ployz server upgrade, or if it's gone, remove it with ployz server rm, then save the login again",
        }))),
        LocalMachineError::ServersNotHeard(ref servers) => Ok(RpcError::unavailable(
            error.to_string(),
        )
        .with_details(serde_json::json!({
            "servers": servers,
            "next": "start each one, or remove it with ployz server rm, then save the login again",
        }))),
        LocalMachineError::NotARegistry(_) => Ok(RpcError::invalid_argument(error.to_string())),
        LocalMachineError::RegistryNotVouched(_) => Ok(RpcError::new(
            RpcErrorCode::ConfirmationRequired,
            error.to_string(),
        )),
        LocalMachineError::LoginNotSaved(ref refused) => {
            Ok(RpcError::caused(refused.rpc_code(), &error))
        }
        LocalMachineError::DomainKeepsLogin(ref host) => {
            let next = format!("ployz registry logout {host}");
            Ok(RpcError::new(RpcErrorCode::Conflict, error.to_string())
                .with_details(serde_json::json!({ "next": next })))
        }
        // Once this Server holds the key again, the same join goes through.
        LocalMachineError::JoinNeedsClusterKey { ref joiner } => Ok(RpcError::unavailable(
            error.to_string(),
        )
        .with_details(serde_json::json!({
            "target": joiner.to_string(),
            "next": "run ployz recover for this Server, or wait while a Server that holds the key shares it, then rerun the same command",
        }))),
        LocalMachineError::CallerLeft
        | LocalMachineError::ApprovalRecordUnavailable(_) => {
            Ok(RpcError::caused(RpcErrorCode::Unavailable, &error))
        }
        LocalMachineError::MissingAssignment
        | LocalMachineError::DeviceSlot
        | LocalMachineError::InvalidPushTarget(_)
        | LocalMachineError::Seal(_) => Ok(RpcError::caused(RpcErrorCode::InvalidArgument, &error)),
        LocalMachineError::Enrollment(error) => {
            Ok(RpcError::caused(RpcErrorCode::Conflict, &error))
        }
        LocalMachineError::EmptyUpdate => Ok(RpcError::invalid_argument(
            "at least one Machine update is required",
        )),
        LocalMachineError::RecordOwner(error) => Err(ployz_core::caused_status(
            tonic::Code::Internal,
            &error,
        )),
        LocalMachineError::OperationTask(error) => Err(ployz_core::caused_status(
            tonic::Code::Internal,
            &error,
        )),
        LocalMachineError::IngressProxyServiceSpec(error) => {
            Ok(RpcError::caused(RpcErrorCode::InvalidArgument, &error))
        }
        LocalMachineError::PrivateAccessRouterSpec | LocalMachineError::PrivateAccessKey(_) => {
            Ok(RpcError::invalid_argument(error.to_string()))
        }
        LocalMachineError::PrivateAccessKeyMissing => {
            Ok(RpcError::invalid_argument(error.to_string()).with_details(
                serde_json::json!({ "capability": ployz_core::SET_PRIVATE_ACCESS_CAPABILITY }),
            ))
        }
        LocalMachineError::Backup(BackupError::Refused(_)) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::SET_BACKUP_BUCKET_CAPABILITY)
                .next("add the backup bucket in the dashboard as an owner or admin"),
        )),
        LocalMachineError::Backup(BackupError::ChangeRefused(_)) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(ployz_core::CHANGE_BACKUPS_CAPABILITY)
                .next("change backups in the dashboard as an owner or admin"),
        )),
        LocalMachineError::Backup(
            BackupError::Insecure(_) | BackupError::Credentials | BackupError::TooManyVolumes,
        ) => {
            Ok(RpcError::invalid_argument(error.to_string()))
        }
        LocalMachineError::Backup(
            BackupError::Older { .. }
            | BackupError::Forked(_)
            | BackupError::NoSealingKey
            | BackupError::NotWritten
            | BackupError::OtherRecord
            | BackupError::OtherCluster
            | BackupError::RestoreRunning
            | BackupError::Restore(_)
            | BackupError::KeyCopyNewer
            | BackupError::BucketInUse { .. }
            | BackupError::ChangeOlder
            | BackupError::KeyCopyMissed { .. }
            | BackupError::NoKeyCopyInBucket
            | BackupError::NotThisCluster,
        ) => Ok(RpcError::caused(RpcErrorCode::Conflict, &error)),
        LocalMachineError::Backup(
            BackupError::NoBucket
            | BackupError::NoBackup
            | BackupError::UnknownBucket(_)
            | BackupError::NoOtherKeyCopy,
        ) => {
            Ok(RpcError::caused(RpcErrorCode::NotFound, &error))
        }
        LocalMachineError::Backup(BackupError::CloudRouted) => {
            Ok(RpcError::caused(RpcErrorCode::Unsupported, &error))
        }
        LocalMachineError::Backup(
            BackupError::Bucket(_) | BackupError::Catalog(_) | BackupError::Upload(_),
        ) => {
            Ok(RpcError::caused(RpcErrorCode::Unavailable, &error))
        }
        LocalMachineError::Backup(BackupError::File(_)) => {
            Ok(RpcError::caused(RpcErrorCode::Internal, &error))
        }
        LocalMachineError::PrivateAccessKeyFile(_)
        | LocalMachineError::PrivateAccessState(_)
        | LocalMachineError::PrivateAccessRouterStays { .. } => {
            Ok(RpcError::caused(RpcErrorCode::Internal, &error))
        }
        LocalMachineError::Network(error) => Err(ployz_core::caused_status(
            tonic::Code::Internal,
            &error,
        )),
        // Both ask the caller for the doors route, so its capability is named.
        LocalMachineError::UnsupportedDoors
        | LocalMachineError::Docker(
            ployzd_core::docker::Error::IngressHolderNotRunning
            | ployzd_core::docker::Error::TunnelOriginNotRunning,
        ) => Ok(RpcError::invalid_argument(error.to_string()).with_details(
            serde_json::json!({ "capability": ployz_core::SET_INGRESS_DOORS_CAPABILITY }),
        )),
        LocalMachineError::TunnelTokenMissing => Ok(RpcError::invalid_argument(error.to_string())
            .with_details(
                serde_json::json!({ "capability": ployz_core::SET_INGRESS_TUNNEL_CAPABILITY }),
            )),
        LocalMachineError::TunnelToken(_) => Ok(RpcError::invalid_argument(error.to_string())),
        LocalMachineError::DoorNotRunning { .. }
        | LocalMachineError::TunnelTokenFile(_)
        | LocalMachineError::TunnelDoorMarker(_) => {
            Ok(RpcError::caused(RpcErrorCode::Internal, &error))
        }
        LocalMachineError::Docker(error) => Ok(RpcError::from(&error)),
        LocalMachineError::StoragePreparation(error)
        | LocalMachineError::PullRefused(error) => Ok(error),
        LocalMachineError::Cleanup(message) => Ok(RpcError::internal(message)),
        LocalMachineError::Admission(ployzd_core::mutation::Error::Busy) => Ok(RpcError::conflict(
            "a Ployz installation or upgrade is active",
        )),
        LocalMachineError::Admission(ployzd_core::mutation::Error::Io(error)) => Err(
            ployz_core::caused_status(tonic::Code::Internal, &error),
        ),
        LocalMachineError::Upgrade(error) => upgrade_error(error),
        LocalMachineError::Sealing(error) => Ok(sealing_error(error)),
        LocalMachineError::Recovery(RecoveryError::Refused { capability, .. }) => Err(gated(
            tonic::Code::PermissionDenied,
            &error,
            &Gate::new(capability),
        )),
        LocalMachineError::Recovery(error) => Ok(recovery_error(error)),
    }
}

fn sealing_error(error: SealingError) -> RpcError {
    use ployz_core::SealingRefusal as Refusal;
    let (code, refusal) = match &error {
        SealingError::Unreadable(_) | SealingError::Unwritable(_) => {
            (RpcErrorCode::Internal, Refusal::Unreadable)
        }
        SealingError::Published(_) => (RpcErrorCode::Conflict, Refusal::Published),
        SealingError::NotHeld => (RpcErrorCode::Conflict, Refusal::NotHeld),
        SealingError::HeldAnother { .. } => (RpcErrorCode::Conflict, Refusal::HeldAnother),
        SealingError::UnknownMachine(_) => (RpcErrorCode::NotFound, Refusal::UnknownMachine),
        SealingError::WireGuardKeyMismatch(_) => {
            (RpcErrorCode::Conflict, Refusal::WireGuardKeyMismatch)
        }
        SealingError::Unopenable { .. } => (RpcErrorCode::InvalidArgument, Refusal::Unopenable),
        SealingError::SealedAnother { .. } => {
            (RpcErrorCode::InvalidArgument, Refusal::SealedAnother)
        }
    };
    RpcError::caused(code, &error).with_evidence(&refusal)
}

/// A refusal that keeps a second Sealing Key out of the Cluster also names the route's
/// capability, as every refusal the coverage table expects does.
fn sealing_refused(
    result: Result<ployz_core::SealingKeyHeld, LocalMachineError>,
    capability: &'static str,
) -> Answer {
    match result {
        Err(LocalMachineError::Sealing(
            error @ (SealingError::Published(_)
            | SealingError::Unopenable { .. }
            | SealingError::SealedAnother { .. }),
        )) => {
            let refused = sealing_error(error);
            let mut details = refused.details.clone();
            if let Some(details) = details.as_object_mut() {
                details.insert("capability".into(), serde_json::json!(capability));
            }
            respond(refused.with_details(details))
        }
        result => finish(result),
    }
}

/// Refusals name themselves in `details` so the CLI tells a wrong code from a
/// wrong backup; a key file this Machine cannot use is its own fault.
fn recovery_error(error: RecoveryError) -> RpcError {
    use ployz_core::RecoveryRefusal as Refusal;
    let (code, refusal) = match &error {
        RecoveryError::Unreadable(_) | RecoveryError::Unwritable(_) => {
            return RpcError::caused(RpcErrorCode::Internal, &error);
        }
        RecoveryError::CloudRouted => (RpcErrorCode::Unsupported, Refusal::CloudRouted),
        RecoveryError::NotHeld => (RpcErrorCode::Conflict, Refusal::NotHeld),
        RecoveryError::NothingAwaited => (RpcErrorCode::Conflict, Refusal::NothingAwaited),
        RecoveryError::NoBackup => (RpcErrorCode::Conflict, Refusal::NoBackup),
        RecoveryError::Malformed => (RpcErrorCode::InvalidArgument, Refusal::Malformed),
        RecoveryError::OtherKey(_) => (RpcErrorCode::InvalidArgument, Refusal::OtherKey),
        RecoveryError::WrongCode => (RpcErrorCode::InvalidArgument, Refusal::WrongCode),
        RecoveryError::HeldAnother { .. } => (RpcErrorCode::Conflict, Refusal::HeldAnother),
        RecoveryError::Refused { capability, .. } => {
            return RpcError::caused(RpcErrorCode::from(ployz_core::FORBIDDEN_CODE), &error)
                .with_details(serde_json::json!({ "capability": capability }));
        }
        RecoveryError::Superseded => (RpcErrorCode::Conflict, Refusal::Superseded),
        RecoveryError::LowOrderRecipient => (RpcErrorCode::InvalidArgument, Refusal::Malformed),
        RecoveryError::HandOffUnopenable(_) => (RpcErrorCode::InvalidArgument, Refusal::Unopenable),
    };
    RpcError::caused(code, &error).with_evidence(&refusal)
}

fn upgrade_error(error: ployzd_core::installer::upgrade::Error) -> Result<RpcError, Status> {
    use ployzd_core::{installer::upgrade::Error, mutation};
    let code = match &error {
        Error::OffChannel { .. } => {
            return Err(ployz_core::hinted_status(
                tonic::Code::PermissionDenied,
                &error,
                serde_json::json!({
                    "capability": ployz_core::UPGRADE_EXACT_CAPABILITY,
                    "next": "ployz login",
                }),
            ));
        }
        Error::NotFound => RpcErrorCode::NotFound,
        Error::AttemptConflict(_) | Error::Busy | Error::Admission(mutation::Error::Busy) => {
            RpcErrorCode::Conflict
        }
        Error::Resolve(_) | Error::NonstandardPaths(_) | Error::Downgrade { .. } => {
            RpcErrorCode::InvalidArgument
        }
        Error::Read(_)
        | Error::Decode(_)
        | Error::Write(_)
        | Error::Encode(_)
        | Error::Launch(_)
        | Error::InspectWorker(_)
        | Error::WorkerEvidence(_)
        | Error::MachineState(_)
        | Error::NotActive(_)
        | Error::Upgrade(_)
        | Error::Admission(mutation::Error::Io(_)) => RpcErrorCode::Internal,
    };
    Ok(RpcError::caused(code, &error))
}

fn finish(result: Result<impl Into<RpcResponse>, LocalMachineError>) -> Answer {
    match result {
        Ok(value) => respond(value),
        Err(error) => local_error(error),
    }
}

fn store_error(error: StoreError) -> RpcError {
    if let StoreError::GrantMoved(key) = &error {
        let details = serde_json::json!({ ployz_core::authority::GRANT_MOVED: key });
        return RpcError::caused(RpcErrorCode::Conflict, &error).with_details(details);
    }
    let code = match error {
        StoreError::JoinRefused(_)
        | StoreError::NotFirstKey { .. }
        | StoreError::FirstKeySpent
        | StoreError::NoFirstKey
        | StoreError::JoinUnanchored
        | StoreError::JoinTrustMissing { .. } => RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
        StoreError::JoinRestrictionsPending | StoreError::JoinAssignmentPending => {
            RpcErrorCode::Conflict
        }
        StoreError::FirstKey(_) => RpcErrorCode::Internal,
        StoreError::KeyRemoved(_)
        | StoreError::GrantRemoved(_)
        | StoreError::LastKey(_)
        | StoreError::AmbiguousCode(_)
        | StoreError::CodeHeld(_)
        | StoreError::GrantKind { .. }
        | StoreError::GrantHeld(_)
        | StoreError::GrantMoved(_)
        | StoreError::NotGrant(_) => RpcErrorCode::Conflict,
        StoreError::SettingsFull
        | StoreError::RuleEndsFull
        | StoreError::AlreadyResetting
        | StoreError::AlreadyInitialized
        | StoreError::NotParticipating
        | StoreError::NotResetting
        | StoreError::NotJoining
        | StoreError::AlreadyRunning(_) => RpcErrorCode::Conflict,
        StoreError::MissingEndpoints
        | StoreError::RecoveryWithoutFounding
        | StoreError::MissingPeers
        | StoreError::IdentityMismatch
        | StoreError::KeyMismatch
        | StoreError::SealingKey(_)
        | StoreError::InvalidNetwork(_) => RpcErrorCode::InvalidArgument,
        StoreError::MachineUpdate(ployz_core::MachineUpdateError::DuplicateName) => {
            RpcErrorCode::Conflict
        }
        StoreError::MachineUpdate(ployz_core::MachineUpdateError::MissingEndpoints) => {
            RpcErrorCode::InvalidArgument
        }
        StoreError::Io(_)
        | StoreError::IncompatibleRecord
        | StoreError::Json(_)
        | StoreError::UnsafeDataDirectory(_)
        | StoreError::UnownedDataDirectory(_)
        | StoreError::OwnershipLost(_)
        | StoreError::ResetPreparationLost(_)
        | StoreError::ResetInterrupted(_) => RpcErrorCode::Internal,
    };
    RpcError::caused(code, &error)
}

fn respond(response: impl Into<RpcResponse>) -> Answer {
    Ok(Response::new(
        response.into().encode().map_err(internal_response)?,
    ))
}

pub(super) fn invalid_request(error: impl std::error::Error + 'static) -> Status {
    ployz_core::caused_status(tonic::Code::InvalidArgument, &error)
}

fn request_body(request: Request<OpaquePayload>) -> Result<RpcRequestBody, Status> {
    request
        .into_inner()
        .decode_request()
        .map(|request| request.body)
        .map_err(invalid_request)
}

fn leave_refusal(local: &LocalMachine) -> Option<Answer> {
    local.refuse_departing().err().map(local_error)
}

/// The refusal an enforcing Machine answers an Operator's `Build` or `MintBuildGrant` with.
pub(super) fn build_refused(error: &LocalMachineError, capability: &'static str) -> Status {
    gated(tonic::Code::PermissionDenied, error, &Gate::new(capability))
}

/// `error` as the status a gate answers with: its message and causes, and `gate` as the
/// details.
fn gated(code: tonic::Code, error: &LocalMachineError, gate: &Gate) -> Status {
    ployz_core::hinted_status(code, error, gate.to_details())
}

fn withhold_opened(environment: &mut Option<BTreeMap<String, String>>, opened: &BTreeSet<String>) {
    if let Some(environment) = environment {
        environment.retain(|key, _| !opened.contains(key));
    }
}

fn expect<T: Rpc>(request: Request<OpaquePayload>) -> Result<T::Request, Status> {
    T::from_request_body(request_body(request)?).map_err(invalid_request)
}

fn internal_response(error: impl std::error::Error + 'static) -> Status {
    ployz_core::caused_status(tonic::Code::Internal, &error)
}

#[cfg(test)]
#[path = "authorization_tests.rs"]
mod authorization_tests;
#[cfg(test)]
#[path = "gate_tests.rs"]
mod gate_tests;
#[cfg(test)]
#[path = "rotation_fleet_tests.rs"]
mod rotation_fleet_tests;
#[cfg(test)]
#[path = "local_tests.rs"]
mod tests;
