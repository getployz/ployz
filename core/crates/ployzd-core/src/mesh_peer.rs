//! Direct, bounded reads from the owners on the private mesh.

use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use crate::machine::{LocalMachine, LocalMachineError as Error};
use futures_util::{
    StreamExt as _,
    future::{join_all, try_join_all},
    stream::FuturesUnordered,
};
use ployz_core::{
    BranchHead, CodecError, ContainerDetails, ContainerId, ContainerObservation, CopyRotation,
    DockerVolume, DockerVolumeName, FindRuleCopyRequest, InspectContainerRequest,
    InspectVolumeCopyRequest, ListContainersRequest, ListVolumesRequest, MACHINE_API_PORT,
    MACHINE_RPC_MESSAGE_SIZE_LIMIT, Machine, MachineId, MachineName, MachineRpcClient,
    ManagementAddress, PoolRead, QualifiedService, RecallVersionsRequest, RequestedServiceSpec,
    ResolvedServiceSpec, RuleAdmission, SpecChange, VersionMemory, VersionsRecalled, VolumeCopy,
    VolumeCopyView, compare_specs, op,
};
use tonic::transport::{Channel, Endpoint};

const INVENTORY_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
pub(crate) enum PeerError {
    #[error("could not reach the peer")]
    Connect(#[from] tonic::transport::Error),
    #[error("the peer refused the request")]
    Rpc(#[from] tonic::Status),
    #[error("the peer's answer did not decode")]
    Codec(#[from] CodecError),
    #[error("the peer returned incomplete or misowned inventory")]
    Inventory,
}

impl PeerError {
    /// The peer gave no answer, as when its Server is off or cut off.
    fn is_silence(&self) -> bool {
        match self {
            Self::Connect(_) => true,
            Self::Rpc(status) => status.code() == tonic::Code::Unavailable,
            Self::Codec(_) | Self::Inventory => false,
        }
    }
}

/// What the peers that answered hold, and the Servers that didn't answer.
pub(crate) struct PeerAnswers<T> {
    pub(crate) rows: Vec<T>,
    pub(crate) silent: Vec<MachineName>,
}

impl<T> PeerAnswers<T> {
    /// The rows, for a step that is safe only once every Server answered.
    pub(crate) fn require_every_server(self) -> Result<Vec<T>, Error> {
        if self.silent.is_empty() {
            Ok(self.rows)
        } else {
            Err(Error::ServersSilent(self.silent))
        }
    }
}

pub(crate) fn proven_copy(view: VolumeCopyView) -> Result<Option<VolumeCopy>, Error> {
    let proven = match view.read {
        Some(PoolRead::Unheld) => view.copy.is_none(),
        Some(PoolRead::Pool { health, .. }) => health == "ONLINE",
        Some(PoolRead::Unknown | PoolRead::Unproven { .. }) | None => false,
    };
    if !proven || view.pinned.as_deref() != Some(&[]) {
        return Err(Error::Unavailable(
            "Volume copy or restore status is unknown",
        ));
    }
    Ok(view.copy)
}

/// A lazy client for `owner`'s Machine API on the private mesh. Each caller bounds
/// its own read and stops it when the record no longer accepts `owner`.
pub(crate) fn owner_client(
    owner: &Machine,
) -> Result<MachineRpcClient<Channel>, tonic::transport::Error> {
    let address = SocketAddr::new(IpAddr::V6(owner.management_address().0), MACHINE_API_PORT);
    let channel = Endpoint::from_shared(format!("http://{address}"))?.connect_lazy();
    Ok(MachineRpcClient::new(channel).max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT))
}

pub(crate) async fn containers_on(
    owner: &Machine,
    mut client: MachineRpcClient<Channel>,
    request: ListContainersRequest,
) -> Result<Vec<ContainerObservation>, PeerError> {
    let rows = client
        .list_containers(op::ListContainers::into_request(request).encode()?)
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::ListContainers>()?
        .containers;
    if !crate::owners::inspection::containers(owner, &rows) {
        return Err(PeerError::Inventory);
    }
    Ok(rows)
}

pub(crate) async fn volumes_on(
    owner: &Machine,
    mut client: MachineRpcClient<Channel>,
    observed: Option<[u8; 32]>,
) -> Result<Vec<DockerVolume>, PeerError> {
    let inventory = client
        .list_volumes(
            op::ListVolumes::into_request(ListVolumesRequest {
                observed,
                deploy_lease: None,
            })
            .encode()?,
        )
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::ListVolumes>()?;
    if !inventory.failures.is_empty()
        || !crate::owners::inspection::volumes(owner, &inventory.volumes)
    {
        return Err(PeerError::Inventory);
    }
    Ok(inventory.volumes)
}

/// What the other Servers remember, asked of each on its own.
#[derive(Debug, Default)]
pub(crate) struct PeersRecalled {
    pub(crate) answers: Vec<VersionsRecalled>,
    pub(crate) silent: Vec<MachineId>,
    /// A Server from before this memory answered.
    pub(crate) too_old: bool,
}

impl PeersRecalled {
    /// The head each Server that answered knows, with this one's `own`.
    pub(crate) fn heads(&self, own: Option<BranchHead>) -> Vec<BranchHead> {
        let theirs = self.answers.iter().filter_map(|answer| answer.branch?.head);
        theirs.chain(own).collect()
    }
}

async fn rule_copy_on(
    mut client: MachineRpcClient<Channel>,
    request: FindRuleCopyRequest,
) -> Result<Option<RuleAdmission>, PeerError> {
    Ok(client
        .find_rule_copy(op::FindRuleCopy::into_request(request).encode()?)
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::FindRuleCopy>()?
        .admitted)
}

/// `None` from a daemon that doesn't serve the call.
async fn memories_on(
    client: MachineRpcClient<Channel>,
    request: RecallVersionsRequest,
) -> Result<Option<Vec<VersionMemory>>, PeerError> {
    Ok(recall_on(client, request)
        .await?
        .map(|recalled| recalled.versions))
}

/// `None` from a daemon that doesn't serve the call.
async fn recall_on(
    mut client: MachineRpcClient<Channel>,
    request: RecallVersionsRequest,
) -> Result<Option<VersionsRecalled>, PeerError> {
    let asked = request.versions.len();
    let answer = client
        .recall_versions(op::RecallVersions::into_request(request).encode()?)
        .await;
    let answer = match answer {
        Err(status) if status.code() == tonic::Code::Unimplemented => return Ok(None),
        answer => answer?,
    };
    let recalled = answer
        .into_inner()
        .decode_response()?
        .decode::<op::RecallVersions>()?;
    if recalled.versions.len() != asked {
        return Err(PeerError::Inventory);
    }
    Ok(Some(recalled))
}

impl LocalMachine {
    pub(crate) async fn peer_containers(
        &self,
        service: Option<&QualifiedService>,
    ) -> Result<Vec<ContainerObservation>, Error> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(read) = &self.inventory_for_test {
            let (mut rows, silent) = read().await?;
            if let Some(service) = service {
                rows.retain(|row| row.identity() == *service);
            }
            return PeerAnswers { rows, silent }.require_every_server();
        }
        self.peer_inventory(|owner, client| async move {
            let mut rows = containers_on(
                &owner,
                client,
                ListContainersRequest {
                    namespace: service.map(|service| service.namespace.clone()),
                    ..Default::default()
                },
            )
            .await?;
            if let Some(service) = service {
                rows.retain(|row| row.identity() == *service);
            }
            Ok(rows)
        })
        .await?
        .require_every_server()
    }

    /// The answering peers' copies of `service_id` in `namespace`, whatever name each routes under.
    pub(crate) async fn peer_service_copies(
        &self,
        namespace: &ployz_core::Namespace,
        service_id: ployz_core::ServiceId,
    ) -> Result<PeerAnswers<ContainerObservation>, Error> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(read) = &self.inventory_for_test {
            let (mut rows, silent) = read().await?;
            rows.retain(|row| row.namespace == *namespace && row.service_id() == service_id);
            return Ok(PeerAnswers { rows, silent });
        }
        self.peer_inventory(|owner, client| async move {
            let mut rows = containers_on(
                &owner,
                client,
                ListContainersRequest {
                    namespace: Some(namespace.clone()),
                    ..Default::default()
                },
            )
            .await?;
            rows.retain(|row| row.service_id() == service_id);
            Ok(rows)
        })
        .await
    }

    /// What each answering peer remembers of the versions `request` names. A peer from before the
    /// ledger remembers nothing.
    pub(crate) async fn peer_version_memories(
        &self,
        request: &RecallVersionsRequest,
    ) -> Result<PeerAnswers<Vec<VersionMemory>>, Error> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(read) = &self.inventory_for_test {
            let (_, silent) = read().await?;
            return Ok(PeerAnswers {
                rows: Vec::new(),
                silent,
            });
        }
        self.peer_inventory(|_, client| async move {
            Ok(memories_on(client, request.clone())
                .await?
                .into_iter()
                .collect())
        })
        .await
    }

    /// What each peer outside `skipped` remembers of the versions and the rule `request`
    /// names. One that doesn't answer is named, not an error.
    pub(crate) async fn peers_recall(
        &self,
        request: &RecallVersionsRequest,
        skipped: &[MachineId],
    ) -> Result<PeersRecalled, Error> {
        #[cfg(any(test, feature = "test-support"))]
        if self.inventory_for_test.is_some() {
            return Ok(PeersRecalled::default());
        }
        let record = self.inventory_record()?;
        let asks = record
            .assignments()
            .iter()
            .filter(|peer| peer.id != record.id() && !skipped.contains(&peer.id))
            .map(|peer| async move {
                let asked = async { recall_on(owner_client(peer)?, request.clone()).await };
                let bounded = tokio::time::timeout(INVENTORY_WAIT, asked);
                (peer.id, crate::progress::remote(bounded).await)
            });
        let mut recalled = PeersRecalled::default();
        for (peer, answer) in join_all(asks).await {
            match answer {
                Ok(Ok(Some(answer))) if answer.branch.is_some() || request.rule.is_none() => {
                    recalled.answers.push(answer)
                }
                Ok(Ok(_)) => recalled.too_old = true,
                Ok(Err(error)) => {
                    tracing::debug!(%peer, error = %ployz_core::error_chain::inline(&error), "could not ask a peer what it remembers");
                    recalled.silent.push(peer);
                }
                Err(_) => recalled.silent.push(peer),
            }
        }
        self.check_inventory_record(&record)?;
        Ok(recalled)
    }

    /// The first answer from a peer that runs the version `request` names under a rule. A
    /// peer that is away, or from before the call, vouches for none.
    pub(crate) async fn peer_rule_copy(
        &self,
        request: &FindRuleCopyRequest,
    ) -> Option<RuleAdmission> {
        let record = self.record();
        let mut asks: FuturesUnordered<_> = record
            .assignments()
            .iter()
            .filter(|peer| peer.id != record.id())
            .map(|peer| async move {
                let client = owner_client(peer).ok()?;
                let asked = rule_copy_on(client, request.clone());
                match crate::progress::remote(tokio::time::timeout(INVENTORY_WAIT, asked)).await {
                    Ok(Ok(admitted)) => admitted,
                    Ok(Err(error)) => {
                        tracing::debug!(peer = %peer.id, error = %ployz_core::error_chain::inline(&error), "could not ask a peer for a rule's copy");
                        None
                    }
                    Err(_) => {
                        tracing::debug!(peer = %peer.id, "timed out asking a peer for a rule's copy");
                        None
                    }
                }
            })
            .collect();
        while let Some(admitted) = asks.next().await {
            if admitted.is_some() {
                return admitted;
            }
        }
        None
    }

    // Docker can omit a mirror slot or a writer that has not registered yet.
    pub(crate) async fn peer_copies(
        &self,
        name: &DockerVolumeName,
    ) -> Result<PeerAnswers<(MachineId, VolumeCopy)>, Error> {
        self.peer_inventory(|owner, mut client| async move {
            let request = InspectVolumeCopyRequest {
                name: name.clone(),
                prove: true,
            };
            let view = client
                .inspect_volume_copy(op::InspectVolumeCopy::into_request(request).encode()?)
                .await?
                .into_inner()
                .decode_response()?
                .decode::<op::InspectVolumeCopy>()?;
            let copy = proven_copy(view).map_err(|_| PeerError::Inventory)?;
            Ok(copy.into_iter().map(|copy| (owner.id, copy)).collect())
        })
        .await
    }

    async fn peer_inventory<T, F>(
        &self,
        read: impl Fn(Machine, MachineRpcClient<Channel>) -> F,
    ) -> Result<PeerAnswers<T>, Error>
    where
        F: Future<Output = Result<Vec<T>, PeerError>>,
    {
        let record = self.inventory_record()?;
        let peers = record
            .assignments()
            .iter()
            .filter(|peer| peer.id != record.id());
        let read = &read;
        let record = &record;
        let asks = peers.map(|peer| async move {
            self.check_inventory_record(record)?;
            let client =
                owner_client(peer).map_err(|_| Error::Unavailable("invalid peer address"))?;
            let result = crate::progress::remote(tokio::time::timeout(
                INVENTORY_WAIT, read(peer.clone(), client),
            )).await;
            self.check_inventory_record(record)?;
            match result {
                Ok(Ok(rows)) => Ok(Ok(rows)),
                Ok(Err(error)) if !error.is_silence() => {
                    tracing::debug!(peer = %peer.id, error = %ployz_core::error_chain::inline(&error), "could not read peer inventory");
                    Err(Error::Unavailable("could not verify peer inventory"))
                }
                Ok(Err(_)) | Err(_) => Ok(Err(peer.name.clone())),
            }
        });
        let answers = try_join_all(asks).await?;
        self.check_inventory_record(record)?;
        let mut heard = PeerAnswers {
            rows: Vec::new(),
            silent: Vec::new(),
        };
        for answer in answers {
            match answer {
                Ok(rows) => heard.rows.extend(rows),
                Err(name) => heard.silent.push(name),
            }
        }
        Ok(heard)
    }
}

/// `container` as the Machine `peer` at `address` observes it, asked over the mesh
/// within `bound`. The answer keeps the environment and Config content a store row
/// drops. `None` when it didn't answer.
pub(crate) async fn inspect_peer(
    peer: &MachineName,
    address: ManagementAddress,
    container: ContainerId,
    bound: Duration,
) -> Option<ContainerDetails> {
    let address = SocketAddr::new(IpAddr::V6(address.0), MACHINE_API_PORT);
    match crate::progress::remote(tokio::time::timeout(bound, inspect_on(address, container))).await
    {
        Ok(Ok(copy)) => Some(copy),
        Ok(Err(error)) => {
            tracing::debug!(error = %ployz_core::error_chain::inline(&error), "could not inspect {container} on {peer}");
            None
        }
        Err(_) => {
            tracing::debug!("timed out inspecting {container} on {peer}");
            None
        }
    }
}

/// Only a targeted inspection returns environment and Config content.
async fn inspect_on(
    address: SocketAddr,
    container_id: ContainerId,
) -> Result<ContainerDetails, PeerError> {
    let channel = Endpoint::from_shared(format!("http://{address}"))?
        .connect()
        .await?;
    let request = InspectContainerRequest { container_id };
    Ok(MachineRpcClient::new(channel)
        .max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT)
        .inspect_container(op::InspectContainer::into_request(request).encode()?)
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::InspectContainer>()?)
}

/// `row`'s full spec as its owner `answer`s for it. `None` unless the answer
/// comes from the row's owner, which still reports the copy In at the gen the
/// row shows.
pub(crate) fn confirmed_row(
    row: &ContainerObservation,
    answer: ContainerObservation,
) -> Option<ResolvedServiceSpec> {
    (answer.machine_id == row.machine_id
        && answer.container_id == row.container_id
        && answer.identity() == row.identity()
        && answer.kind == row.kind
        && *answer.rotation() == CopyRotation::In
        && answer.copy_gen() == row.copy_gen())
    .then(|| answer.into_parts().resolved_spec)
}

/// What a Deploy asked of a copy. The planner resolves each copy's update order on
/// its own: a replacement whose predecessor holds a host port stops first, while a
/// new copy starts first. So copies one Deploy started can differ there alone.
pub(crate) fn deploy_input(spec: &ResolvedServiceSpec) -> RequestedServiceSpec {
    let mut requested = spec.to_requested();
    requested.update.order = None;
    requested
}

/// Whether a Deploy of `wanted` would make a new Container in place of `current`.
/// A copy that differs in placement alone is not one: a Deploy keeps it wherever
/// its Machine satisfies the new placement, and a copy the update missed serves
/// the same content as the ones it reached.
pub(crate) fn recreates(wanted: &RequestedServiceSpec, current: &ResolvedServiceSpec) -> bool {
    compare_specs(current, wanted) == SpecChange::NeedsRecreate
}

/// A newer copy supersedes `current` when a Deploy of the newer copy's spec would
/// make a new Container in its place. A Deploy that only scales up keeps the older
/// copies, so they are not superseded.
pub(crate) fn supersedes(newer: &ResolvedServiceSpec, current: &ResolvedServiceSpec) -> bool {
    recreates(&deploy_input(newer), current)
}

#[cfg(test)]
mod answer_tests {
    use super::proven_copy;
    use ployz_core::{PoolBy, PoolRead, VolumeCopyView};

    #[test]
    fn absence_needs_a_proven_pool_and_no_restore_in_progress() {
        let empty = VolumeCopyView {
            read: Some(PoolRead::Unheld),
            pinned: Some(Vec::new()),
            copy: None,
        };
        assert_eq!(proven_copy(empty.clone()).unwrap(), None);
        assert!(proven_copy(VolumeCopyView::of(None)).is_err());
        assert!(
            proven_copy(VolumeCopyView {
                pinned: None,
                ..empty.clone()
            })
            .is_err()
        );
        let pool = |health: &str| VolumeCopyView {
            read: Some(PoolRead::Pool {
                name: "test".into(),
                health: health.into(),
                by: PoolBy::File,
            }),
            ..empty.clone()
        };
        assert_eq!(proven_copy(pool("ONLINE")).unwrap(), None);
        assert!(proven_copy(pool("FAULTED")).is_err());
    }
}

#[cfg(test)]
mod inventory_tests {
    use super::{PeerError, containers_on, memories_on};
    use crate::machine::test_support::ApprovingCluster;
    use ployz_core::{
        ContainerAddress, ContainerId, ContainerList, ContainerObservation, Machine,
        MachineRpcClient, MachineRpcServer, OpaquePayload, RecallVersionsRequest,
        ResolvedServiceSpec, VersionMemory, VersionsRecalled,
    };
    use ployz_testkit::fake_machine::{Fake, FakeMachine, reply};
    use std::net::Ipv4Addr;
    use tonic::{
        Request, Response, Status,
        transport::{Channel, Server},
    };

    struct Owner(Vec<ContainerObservation>);

    #[tonic::async_trait]
    impl FakeMachine for Owner {
        async fn list_containers(
            &self,
            _request: Request<OpaquePayload>,
        ) -> Result<Response<OpaquePayload>, Status> {
            reply(ContainerList {
                containers: self.0.clone(),
            })
        }
    }

    fn row(machine: &Machine, id: u8, address: Ipv4Addr) -> ContainerObservation {
        let resolved_spec: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
            "service_id": "a".repeat(32), "name": "api",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "example.test/image", "pull_policy": "missing" },
        }))
        .unwrap();
        ContainerObservation::try_from(ployz_core::ContainerObservationParts {
            rotation: None,
            r#gen: None,
            container_id: ContainerId::parse(format!("{id:x}").repeat(64)).unwrap(),
            display_name: format!("api-{id}"),
            created_at_unix_nanos: 0,
            machine_id: machine.id,
            namespace: ployz_core::Namespace::parse("app").unwrap(),
            kind: ployz_core::ContainerKind::ServiceContainer,
            runtime: ployz_core::ContainerRuntimeObservation::Created,
            effective_healthcheck: None,
            resolved_spec,
            address: Some(ContainerAddress(address)),
            labels: Default::default(),
            stopped: false,
            run: None,
            log_driver: None,
            admission: None,
            replaced_by: None,
            handed_off: None,
        })
        .unwrap()
    }

    async fn connected(
        peer: impl FakeMachine,
    ) -> (MachineRpcClient<Channel>, tokio::task::AbortHandle) {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let served = tokio::spawn(
            Server::builder()
                .add_service(MachineRpcServer::new(Fake(peer)))
                .serve_with_incoming(tokio_stream::once(Ok::<_, std::io::Error>(server))),
        );
        let mut client = Some(client);
        let channel = tonic::transport::Endpoint::from_static("http://owner.invalid")
            .connect_with_connector(tower::service_fn(move |_| {
                let stream = client.take().map(hyper_util::rt::TokioIo::new);
                async move { stream.ok_or_else(|| std::io::Error::other("one connection")) }
            }))
            .await
            .unwrap();
        (MachineRpcClient::new(channel), served.abort_handle())
    }

    async fn listed(
        machine: &Machine,
        rows: Vec<ContainerObservation>,
    ) -> Result<usize, PeerError> {
        let (client, served) = connected(Owner(rows)).await;
        let answer = containers_on(machine, client, Default::default())
            .await
            .map(|rows| rows.len());
        served.abort();
        answer
    }

    #[tokio::test]
    async fn an_owner_answer_must_be_its_own_distinct_rows_inside_its_subnet() {
        let machine = ApprovingCluster::new(1).admitting;
        let mut hosts = machine.subnet.container_hosts();
        let (first, second) = (hosts.next().unwrap(), hosts.next().unwrap());
        let healthy = vec![row(&machine, 1, first), row(&machine, 2, second)];
        assert_eq!(listed(&machine, healthy).await.unwrap(), 2);
        let other = ApprovingCluster::new(2).admitting;
        let bad = [
            vec![row(&other, 1, first)],
            vec![row(&machine, 1, first), row(&machine, 1, second)],
            vec![row(&machine, 1, first), row(&machine, 2, first)],
            vec![row(&machine, 1, Ipv4Addr::new(192, 0, 2, 9))],
        ];
        for rows in bad {
            assert!(matches!(
                listed(&machine, rows).await,
                Err(PeerError::Inventory)
            ));
        }
    }

    /// What a peer answers when it is asked for its memory of versions.
    struct Remembering(Option<usize>);

    #[tonic::async_trait]
    impl FakeMachine for Remembering {
        async fn recall_versions(
            &self,
            _request: Request<OpaquePayload>,
        ) -> Result<Response<OpaquePayload>, Status> {
            match self.0 {
                Some(answers) => reply(VersionsRecalled {
                    versions: vec![VersionMemory::default(); answers],
                    branch: None,
                    serving: Vec::new(),
                }),
                None => Err(Status::unavailable("starting")),
            }
        }
    }

    #[tokio::test]
    async fn only_a_peer_too_old_to_remember_versions_is_passed_over() {
        let request = RecallVersionsRequest {
            namespace: ployz_core::Namespace::parse("app").unwrap(),
            service: ployz_core::ServiceName::parse("api").unwrap(),
            service_id: ployz_core::ServiceId::parse("a".repeat(32)).unwrap(),
            versions: vec![ployz_core::authority::VersionId::from_bytes([1; 32])],
            rule: None,
        };
        let (old, _served) = connected(Owner(Vec::new())).await;
        assert_eq!(memories_on(old, request.clone()).await.unwrap(), None);
        let (current, _served) = connected(Remembering(Some(1))).await;
        let remembered = memories_on(current, request.clone()).await.unwrap();
        assert_eq!(remembered, Some(vec![VersionMemory::default()]));
        for broken in [Some(0), None] {
            let (peer, _served) = connected(Remembering(broken)).await;
            assert!(memories_on(peer, request.clone()).await.is_err());
        }
    }
}
