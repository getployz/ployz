use std::collections::BTreeMap;

use axum::{Json, extract::State};
use ployz_core::{
    DockerVolumeName, PullState, RpcError, SendSource, SendStream, Snapshot, SnapshotName,
    SwitchError, VolumeCopy, error_chain::inline,
};

use super::{
    Dataset, PluginError, Result, VolumeName, VolumeStorage,
    inspect::answering,
    marks::{Mark, Write},
    pool::UnlabeledBacking,
    storage::{FirstPool, Holds},
    transfer::{Busy, ReceiveFailure, STOP_DEADLINE, Stop},
};
use crate::{
    dataset_layout::DatasetLayout,
    machine_pool::MachinePool,
    volume_copy::{
        FenceRequest, MIRROR_HOLD_PREFIX as HOLD_PREFIX, MirrorHold, MirrorHoldRequest,
        MirrorHoldsRequest, MirrorPointRequest, MirrorPullRequest, MirrorSeen, MirrorStartRequest,
        MirrorStarted, MirrorStopRequest, PullRequest, VolumeUsageRequest,
    },
    volume_send::protocol,
};

pub(super) async fn start(
    State(storage): State<VolumeStorage>,
    Json(request): Json<MirrorStartRequest>,
) -> Json<std::result::Result<MirrorStarted, RpcError>> {
    Json(storage.mirror_start(&request).await)
}

pub(super) async fn stop(
    State(storage): State<VolumeStorage>,
    Json(request): Json<MirrorStopRequest>,
) -> Json<std::result::Result<(), RpcError>> {
    Json(storage.mirror_stop(&request).await)
}

pub(super) async fn pull(
    State(storage): State<VolumeStorage>,
    Json(request): Json<MirrorPullRequest>,
) -> Json<std::result::Result<MirrorSeen, RpcError>> {
    Json(storage.mirror_pull(&request).await)
}

pub(super) async fn point(
    State(storage): State<VolumeStorage>,
    Json(request): Json<MirrorPointRequest>,
) -> Json<std::result::Result<Snapshot, RpcError>> {
    Json(storage.mirror_point(&request).await)
}

pub(super) async fn hold(
    State(storage): State<VolumeStorage>,
    Json(request): Json<MirrorHoldRequest>,
) -> Json<std::result::Result<(), RpcError>> {
    Json(storage.mirror_hold(&request).await.map_err(RpcError::from))
}

pub(super) async fn fence(
    State(storage): State<VolumeStorage>,
    Json(request): Json<FenceRequest>,
) -> Json<std::result::Result<(), RpcError>> {
    Json(storage.volume_fence(&request).await)
}

pub(super) async fn land(
    State(storage): State<VolumeStorage>,
    Json(request): Json<ployz_core::mirror::Landing>,
) -> Json<std::result::Result<(), RpcError>> {
    Json(storage.mirror_land(&request).await)
}

pub(super) async fn usage(
    State(storage): State<VolumeStorage>,
    Json(request): Json<VolumeUsageRequest>,
) -> Json<std::result::Result<ployz_core::mirror::VolumeUsage, RpcError>> {
    Json(storage.volume_usage(&request.name).await)
}

pub(super) async fn holds(
    State(storage): State<VolumeStorage>,
    Json(request): Json<MirrorHoldsRequest>,
) -> Json<std::result::Result<Vec<MirrorHold>, RpcError>> {
    Json(storage.mirror_holds(&request).await.map_err(RpcError::from))
}

pub(super) struct Admitted {
    held: super::storage::HeldMutation,
    pub(super) name: VolumeName,
}

pub(super) struct Scope {
    held: super::storage::HeldMutation,
    pub(super) pool: MachinePool,
    pub(super) datasets: Vec<Dataset>,
    pub(super) name: VolumeName,
    restoring: Option<String>,
}

impl Scope {
    pub(super) fn not_restoring(&self) -> std::result::Result<(), RpcError> {
        match self.restoring {
            Some(_) => Err(refused(format!(
                "Volume {} is being restored from a backup; only that restore may change it",
                self.name
            ))),
            None => Ok(()),
        }
    }

    pub(super) fn root(&self) -> std::result::Result<Option<&Dataset>, RpcError> {
        VolumeStorage::dataset(&self.datasets, &self.pool, &self.name).map_err(RpcError::from)
    }

    pub(super) fn slot(&self) -> Option<&Dataset> {
        VolumeStorage::slot(&self.datasets, &self.pool, &self.name)
    }

    pub(super) fn fs(&self) -> Option<&Dataset> {
        VolumeStorage::slot_fs(&self.datasets, &self.pool, &self.name)
    }

    fn fenced(&self) -> Option<&Dataset> {
        VolumeStorage::fenced(&self.datasets, &self.pool, &self.name)
    }
}

fn refused(message: String) -> RpcError {
    SwitchError::Precondition.rpc_error(message)
}

fn busy(error: &RpcError) -> bool {
    matches!(error.evidence::<SwitchError>(), Some(SwitchError::Busy))
}

fn no_room(bound: u64, name: &VolumeName, error: &PluginError) -> RpcError {
    SwitchError::NoCapacity.rpc_error(format!(
        "this Machine has no room for a {} copy of {name}{}",
        ployz_core::Bytes(bound),
        error.trash_note()
    ))
}

impl VolumeStorage {
    pub(super) async fn admit(
        &self,
        wire: &DockerVolumeName,
    ) -> std::result::Result<Admitted, RpcError> {
        let name = VolumeName::try_from(wire)?;
        let held = self.admit_mutation().await?;
        Ok(Admitted { held, name })
    }

    pub(super) async fn enter(
        &self,
        admitted: Admitted,
        pool: MachinePool,
    ) -> std::result::Result<Scope, RpcError> {
        let datasets = self.datasets(&pool).await?;
        let restoring = match VolumeStorage::slot(&datasets, &pool, &admitted.name) {
            Some(slot) => self.marks(&slot.name).local(Mark::BackupRestore).await?,
            None => None,
        };
        Ok(Scope {
            held: admitted.held,
            pool,
            datasets,
            name: admitted.name,
            restoring,
        })
    }

    pub(super) async fn scope(
        &self,
        wire: &DockerVolumeName,
    ) -> std::result::Result<Option<Scope>, RpcError> {
        let admitted = self.admit(wire).await?;
        match self.pool.one_usable().await? {
            Some(pool) => self.enter(admitted, pool).await.map(Some),
            None if self.pool.has_held_a_pool()? => Err(PluginError::HeldPoolNotImported.into()),
            None => Ok(None),
        }
    }

    pub(super) async fn first_pool(
        &self,
        bound: u64,
        name: &VolumeName,
    ) -> std::result::Result<MachinePool, RpcError> {
        let _pool_guard = self.pool.lock_mutation().await?;
        let gate = match self.pool_or_gate(UnlabeledBacking::Remove).await? {
            FirstPool::Exists(pool) => return Ok(pool),
            FirstPool::Absent(gate) => gate,
        };
        match self.pool.create(gate, bound).await {
            Ok(created) => {
                self.trash_new_pool(&created).await;
                self.one_pool().await.map_err(RpcError::from)
            }
            Err(error @ PluginError::Capacity(..)) => Err(no_room(bound, name, &error)),
            Err(error) => Err(RpcError::from(error)),
        }
    }

    async fn copy_now(&self, scope: &Scope) -> std::result::Result<Option<VolumeCopy>, RpcError> {
        self.current_copy(&scope.pool, &scope.name)
            .await
            .map_err(RpcError::from)
    }

    async fn written_since(
        &self,
        dataset: &str,
        snapshot: &SnapshotName,
    ) -> std::result::Result<bool, RpcError> {
        let written = self
            .zfs(&[
                "get",
                "-Hp",
                "-o",
                "value",
                &format!("written@{snapshot}"),
                dataset,
            ])
            .await?;
        let bytes: u64 = written.trim().parse().map_err(|error| {
            RpcError::internal(format!(
                "ZFS returned an unreadable written byte count {written:?} for {dataset}@{snapshot}: {error}"
            ))
        })?;
        Ok(bytes > 0)
    }

    /// Fences the Volume for `request.to`: stamps `ployz:fenced-for` on the root, then one
    /// atomic `zfs rename` into `<pool>/ployz-fenced/`, so the fenced copy carries its one
    /// destination from the moment it exists. A resend for the same Server answers the fence
    /// already made; one for any other Server, or a fenced copy naming none, is refused.
    async fn volume_fence(&self, request: &FenceRequest) -> std::result::Result<(), RpcError> {
        let scope = self.scope(&request.name).await?.ok_or_else(|| {
            RpcError::from(PluginError::from(
                "this Server has no Machine Pool".to_owned(),
            ))
        })?;
        let to = request.to.to_string();
        let layout = DatasetLayout::of(&scope.pool);
        if let Some(root) = scope.root()? {
            let root = root.name.clone();
            let fenced = layout.fenced(&scope.name);
            // The daemon checked before it asked, but a start may have come since. Docker
            // mounts through this plugin under the lock `scope` holds, so a start after this
            // check finds no root to mount.
            let running = self.mount_busy(&request.name).await.map_err(|unheld| {
                SwitchError::Busy.rpc_error(format!(
                    "Volume {} isn't fenced: Docker didn't say which Containers run with it ({unheld:?})",
                    scope.name
                ))
            })?;
            if running {
                return Err(SwitchError::Busy.rpc_error(format!(
                    "Volume {} isn't fenced: a Container on this Server still runs with it",
                    scope.name
                )));
            }
            self.ensure_fenced_parent(&scope.datasets, &layout.fenced_parent())
                .await?;
            self.set_verified(&root, Mark::FencedFor.name(), &to)
                .await?;
            // Inherits readonly=on and mountpoint=none from `<pool>/ployz-fenced`, unmounts,
            // and refuses while any process still holds a file open.
            self.zfs(&["rename", &root, &fenced]).await?;
            crate::faults::kill_inside(crate::faults::Point::Verb("Volume.Fenced"));
            return Ok(());
        }
        let Some(fenced) = scope.fenced() else {
            return Err(SwitchError::NoWriter.rpc_error(format!(
                "Volume {} has no writer root on this Server to fence",
                scope.name
            )));
        };
        match self.marks(&fenced.name).local(Mark::FencedFor).await? {
            Some(fenced_for) if fenced_for == to => Ok(()),
            Some(fenced_for) => Err(refused(format!(
                "Volume {} is already fenced on this Server for a move to {fenced_for}, not {to}",
                scope.name
            ))),
            None => Err(refused(format!(
                "Volume {} is fenced on this Server for no named move, so it moves nowhere",
                scope.name
            ))),
        }
    }

    async fn mirror_start(
        &self,
        request: &MirrorStartRequest,
    ) -> std::result::Result<MirrorStarted, RpcError> {
        let admitted = self.admit(&request.name).await?;
        let (scope, fetched) = match self.pool.one_usable().await? {
            Some(pool) => (self.enter(admitted, pool).await?, None),
            None => {
                let bound = self.fetch_bound(&request.name, request.home).await?;
                let pool = self.first_pool(bound, &admitted.name).await?;
                (self.enter(admitted, pool).await?, Some(bound))
            }
        };
        scope.not_restoring()?;
        let name = &scope.name;
        let parent = DatasetLayout::of(&scope.pool).slot_parent(name);
        if self
            .started_elsewhere(&scope, &parent, &request.request)
            .await?
        {
            return Ok(MirrorStarted::Stopped);
        }
        if scope.root()?.is_some() {
            return Err(refused(format!(
                "Volume {name} is written on this Server, so it can't hold its own Mirror"
            )));
        }
        if scope.slot().is_some() {
            if self
                .marks(&parent)
                .local(Mark::MirrorRequest)
                .await?
                .is_none()
            {
                return Err(refused(format!(
                    "this Server already holds another copy of Volume {name}; delete it before mirroring here"
                )));
            }
            return Ok(MirrorStarted::Slot {
                slot: self.slot_id(&parent).await?,
            });
        }
        let bound = match fetched {
            Some(bound) => bound,
            None => self.fetch_bound(&request.name, request.home).await?,
        };
        if let Err(error) = self
            .ensure_commitment(&scope.pool, &scope.datasets, bound)
            .await
        {
            return Err(if error.is_capacity() {
                no_room(bound, name, &error)
            } else {
                RpcError::from(error)
            });
        }
        self.ensure_mirror_root(&scope.pool, &scope.datasets)
            .await?;
        self.create_marked_slot(
            &parent,
            bound,
            &[
                (Mark::MirrorRequest, request.request.clone()),
                (Mark::MirrorHome, request.home.0.to_string()),
            ],
        )
        .await?;
        Ok(MirrorStarted::Slot {
            slot: self.slot_id(&parent).await?,
        })
    }

    async fn started_elsewhere(&self, scope: &Scope, parent: &str, request: &str) -> Result<bool> {
        let output = self
            .zfs(&[
                "get",
                "-H",
                "-s",
                "local",
                "-o",
                "name,value",
                "-r",
                Mark::MirrorRequest.name(),
                scope.pool.name(),
            ])
            .await?;
        Ok(output
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .any(|(dataset, value)| value == request && dataset != parent))
    }

    async fn mirror_scope(
        &self,
        wire: &DockerVolumeName,
        slot: ployz_core::SlotId,
    ) -> std::result::Result<Option<(Scope, String)>, RpcError> {
        let Some(scope) = self.scope(wire).await? else {
            return Ok(None);
        };
        scope.not_restoring()?;
        let parent = DatasetLayout::of(&scope.pool).slot_parent(&scope.name);
        if scope.slot().is_none() || self.slot_id(&parent).await? != slot {
            return Ok(None);
        }
        Ok(Some((scope, parent)))
    }

    async fn mirror_stop(&self, request: &MirrorStopRequest) -> std::result::Result<(), RpcError> {
        let Some((scope, _)) = self.mirror_scope(&request.name, request.slot).await? else {
            return Ok(());
        };
        let name = scope.name.clone();
        drop(scope);
        self.receives.stop(&name, STOP_DEADLINE).await;
        let Some((scope, parent)) = self.mirror_scope(&request.name, request.slot).await? else {
            return Ok(());
        };
        if self.receives.status(&name).busy() {
            return Err(SwitchError::Busy.rpc_error(format!(
                "Volume {name}'s Mirror is still stopping its pull; try again"
            )));
        }
        drop(scope);
        self.discard_slot(&parent, &name).await?;
        self.receives.forget(&name);
        Ok(())
    }

    async fn mirror_pull(
        &self,
        request: &MirrorPullRequest,
    ) -> std::result::Result<MirrorSeen, RpcError> {
        let Some((scope, parent)) = self.mirror_scope(&request.name, request.slot).await? else {
            return Ok(MirrorSeen::Gone);
        };
        let home = self.marks(&parent).local(Mark::MirrorHome).await?;
        if home.as_deref() != Some(request.from.0.to_string().as_str()) {
            return Err(refused(format!(
                "this Mirror of {} pulls only from the Server that started it",
                scope.name
            )));
        }
        let Some(upto) = &request.upto else {
            return self.seen(&scope, &parent).await;
        };
        if let Ok(Some(failure)) = self.receives.take_failure(&scope.name, Some(upto)) {
            self.lagging(&scope, &parent, &failure).await?;
        }
        let pull = PullRequest {
            name: request.name.clone(),
            from: request.from,
            target: upto.clone(),
        };
        let pulled = self.pull_into(scope, &pull).await;
        let Some((scope, parent)) = self.mirror_scope(&request.name, request.slot).await? else {
            return Ok(MirrorSeen::Gone);
        };
        let failure = match pulled {
            Err(error) if busy(&error) => None,
            Err(error) => Some(error.message),
            Ok(copy) => match copy {
                Some(VolumeCopy::Slot {
                    pull_state: Some(PullState::Failed { failure, .. }),
                    ..
                }) => Some(failure),
                _ => None,
            },
        };
        if let Some(failure) = failure {
            self.lagging(&scope, &parent, &failure).await?;
        }
        self.seen(&scope, &parent).await
    }

    async fn pull_into(
        &self,
        scope: Scope,
        request: &PullRequest,
    ) -> std::result::Result<Option<VolumeCopy>, RpcError> {
        let name = &scope.name;
        if scope.root()?.is_some() {
            return Err(refused(format!(
                "Volume {name} is the writer on this Machine; it does not pull"
            )));
        }
        let parent = DatasetLayout::of(&scope.pool).slot_parent(name);
        let target = request.target.to_string();
        let pulling = match scope.slot() {
            Some(_) => self.marks(&parent).get(Mark::Pull).await?,
            None => None,
        };
        if pulling.as_deref() == Some(target.as_str()) {
            match self.receives.take_failure(name, Some(&request.target)) {
                Err(Busy) => return self.copy_now(&scope).await,
                Ok(Some(failure)) => {
                    return self
                        .copy_now(&scope)
                        .await
                        .map(|copy| answering(copy, failure));
                }
                Ok(None) => {}
            }
        } else if self.receives.status(name).busy() {
            return Err(SwitchError::Busy
                .rpc_error(format!("Volume {name} is still receiving another pull")));
        }
        let bound = match scope.slot() {
            Some(slot) => slot.refquota,
            None => {
                return Err(refused(format!("Volume {name} has no Mirror slot")));
            }
        };
        if bound == 0 {
            return Err(RpcError::internal(format!(
                "slot {parent} carries no bound"
            )));
        }
        let fs = DatasetLayout::of(&scope.pool).slot_fs(name);
        let newest = match scope.fs() {
            Some(_) => self.snapshots(&fs).await?.into_iter().next(),
            None => None,
        };
        if let Some(newest) = &newest
            && newest.name == request.target
        {
            self.finish_copy(&fs, bound).await?;
            let snapshots = self.snapshots(&fs).await?;
            self.destroy_snapshots(&fs, snapshots.get(1..).unwrap_or_default())
                .await?;
            self.complete(&parent, &fs).await?;
            if pulling.is_some() {
                self.marks(&parent).clear_pull().await?;
            }
            self.receives.forget(name);
            return self.copy_now(&scope).await;
        }
        let retarget = pulling.as_deref() != Some(target.as_str());
        let bound = self
            .raise_slot_bound(&scope, &parent, bound, request)
            .await?;
        let token = match scope.fs() {
            Some(_) => self.marks(&fs).get(Mark::ResumeToken).await?,
            None => None,
        };
        let source = match (token, newest) {
            (Some(token), _) => SendSource::Resume {
                token,
                target: request.target.clone(),
            },
            (None, Some(base)) => SendSource::Incremental {
                base: base.guid,
                target: request.target.clone(),
            },
            (None, None) => SendSource::Full {
                target: request.target.clone(),
            },
        };
        let stream = SendStream {
            name: request.name.clone(),
            source,
        };
        if retarget {
            self.marks(&parent).set_pull(&target).await?;
        }
        let storage = self.clone();
        let (from, pulled) = (request.from, name.clone());
        let spawned = self
            .receives
            .spawn(&scope.held, name, &request.target, |stop| async move {
                let pull = storage.pull_stream(from, stream, (&parent, &fs, &pulled), bound, &stop);
                let result = match stop.watch_source((storage.disconnected)(from), pull).await {
                    Ok(()) => storage
                        .complete(&parent, &fs)
                        .await
                        .map_err(|error| error.to_string()),
                    Err(error) => Err(error),
                };
                if let Err(error) = &result {
                    tracing::warn!(%fs, %error, "Volume pull failed");
                }
                result
            });
        if spawned.is_err() {
            return Err(SwitchError::Busy
                .rpc_error(format!("Volume {name} is still receiving another pull")));
        }
        self.copy_now(&scope).await
    }

    async fn pull_stream(
        &self,
        from: ployz_core::ManagementAddress,
        stream: SendStream,
        (parent, fs, name): (&str, &str, &VolumeName),
        bound: u64,
        stop: &Stop,
    ) -> std::result::Result<(), String> {
        match self.receive(from, &stream, (parent, fs), bound, stop).await {
            Ok(()) => return Ok(()),
            Err(failure @ (ReceiveFailure::Failed(_) | ReceiveFailure::Storage(_))) => {
                return Err(failure.to_string());
            }
            Err(ReceiveFailure::NoStream(_)) => {}
        }
        let (target, resumed) = match &stream.source {
            SendSource::Full { .. } => {
                return Err(format!(
                    "{} has no snapshot {} to send",
                    from.0, stream.name
                ));
            }
            SendSource::Resume { target, .. } => (target.clone(), true),
            SendSource::Incremental { target, .. } => (target.clone(), false),
        };
        let full = SendStream {
            name: stream.name,
            source: SendSource::Full { target },
        };
        let opened = self
            .open_stream(from, &full, stop)
            .await
            .map_err(|failure| failure.to_string())?;
        self.admit_origin(parent, fs, &opened)
            .await
            .map_err(|failure| failure.to_string())?;
        stop.check()?;
        if resumed {
            self.zfs(&["receive", "-A", fs])
                .await
                .map_err(|error| error.to_string())?;
        }
        if self.exists(fs).await.map_err(|error| error.to_string())? {
            stop.check()?;
            self.discard_copy(parent, fs, name, Some(stop))
                .await
                .map_err(|error| error.to_string())?;
        }
        self.receive_opened(opened, fs, bound, stop)
            .await
            .map_err(|failure| failure.to_string())
    }

    async fn raise_slot_bound(
        &self,
        scope: &Scope,
        parent: &str,
        bound: u64,
        request: &PullRequest,
    ) -> std::result::Result<u64, RpcError> {
        let writer = self.fetch_bound(&request.name, request.from).await?;
        if writer <= bound {
            return Ok(bound);
        }
        match self
            .grow_bound(&scope.pool, &scope.datasets, parent, bound, writer)
            .await
        {
            Ok(()) => Ok(writer),
            Err(error @ PluginError::Capacity(..)) => Err(no_room(writer, &scope.name, &error)),
            Err(error) => Err(RpcError::from(error)),
        }
    }

    pub(super) async fn fetch_bound(
        &self,
        name: &DockerVolumeName,
        from: ployz_core::ManagementAddress,
    ) -> std::result::Result<u64, RpcError> {
        tokio::select! {
            biased;
            reason = (self.disconnected)(from) => Err(RpcError::unavailable(format!(
                "the request to {} was stopped ({reason})", from.0
            ))),
            bound = self.request_bound(name, from) => bound,
        }
    }

    async fn request_bound(
        &self,
        name: &DockerVolumeName,
        from: ployz_core::ManagementAddress,
    ) -> std::result::Result<u64, RpcError> {
        let url = protocol::bound_url(from, self.send_port, name);
        let client = ployz_core::http_client_builder()
            .connect_timeout(self.receive_stall)
            .timeout(self.receive_stall)
            .build()
            .map_err(|error| {
                RpcError::internal(format!(
                    "could not build the bound client: {}",
                    inline(&error)
                ))
            })?;
        let response = client
            .get(&url)
            .send()
            .await
            .map_err(|error| RpcError::internal(format!("GET {url}: {}", inline(&error))))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            let reason = response.text().await.unwrap_or_default();
            return Err(refused(format!(
                "Volume {name} has no copy on {}: {reason}",
                from.0
            )));
        }
        let body = response
            .error_for_status()
            .map_err(|error| RpcError::internal(format!("GET {url}: {}", inline(&error))))?
            .text()
            .await
            .map_err(|error| RpcError::internal(format!("GET {url}: {}", inline(&error))))?;
        protocol::parse_bound(&body)
            .map_err(|error| RpcError::internal(format!("GET {url} answered {body:?}: {error}")))
    }

    async fn mirror_land(
        &self,
        landing: &ployz_core::mirror::Landing,
    ) -> std::result::Result<(), RpcError> {
        let into = VolumeName::try_from(&landing.into)?;
        let scope = self.scope(&landing.source).await?.ok_or_else(|| {
            RpcError::from(PluginError::from(
                "this Server has no Machine Pool".to_owned(),
            ))
        })?;
        scope.not_restoring()?;
        let layout = DatasetLayout::of(&scope.pool);
        let parent = layout.slot_parent(&scope.name);
        let root = layout.root(&into);
        if let Some(landed) = VolumeStorage::dataset(&scope.datasets, &scope.pool, &into)? {
            let origin = self.local_origin(&landed.name, Mark::Origin).await?;
            let newest = self.newest_snapshot(&landed.name).await?;
            if origin != Some(landing.origin)
                || newest.map(|newest| newest.guid) != Some(landing.point)
            {
                return Err(refused(format!(
                    "Volume {into} already holds other data on this Server"
                )));
            }
            if scope.slot().is_some()
                && VolumeStorage::slot_fs(&scope.datasets, &scope.pool, &scope.name).is_none()
                && self.slot_id(&parent).await? == landing.slot
            {
                self.destroy(&parent, Holds::Nothing).await?;
            }
            return Ok(());
        }
        if scope.slot().is_none() || self.slot_id(&parent).await? != landing.slot {
            return Err(refused(format!(
                "this Server holds no Mirror of {} to land as {into}",
                scope.name
            )));
        }
        if self
            .marks(&parent)
            .local(Mark::MirrorRequest)
            .await?
            .is_none()
        {
            return Err(refused(format!(
                "Volume {}'s copy on this Server isn't a Mirror, so it can't land as {into}",
                scope.name
            )));
        }
        if self.receives.status(&scope.name).busy() {
            return Err(SwitchError::Busy.rpc_error(format!(
                "Volume {}'s Mirror is still pulling; try again",
                scope.name
            )));
        }
        let Some(fs) = VolumeStorage::slot_fs(&scope.datasets, &scope.pool, &scope.name)
            .map(|fs| fs.name.clone())
        else {
            return Err(refused(format!(
                "the Mirror of {} here holds no copy yet",
                scope.name
            )));
        };
        if self.marks(&fs).is_set(Mark::ResumeToken).await? {
            self.zfs(&["receive", "-A", &fs]).await?;
        }
        self.complete(&parent, &fs).await?;
        let newest = self.newest_snapshot(&fs).await?.map(|newest| newest.guid);
        if newest != Some(landing.point) {
            return Err(refused(format!(
                "the Mirror of {} here isn't at snapshot {} yet",
                scope.name, landing.point
            )));
        }
        if let Some(expected_origin) = landing.expected_origin {
            let actual = self.local_origin(&fs, Mark::Origin).await?;
            if actual != Some(expected_origin) {
                return Err(refused(format!(
                    "the Mirror of {} here doesn't carry the expected origin {expected_origin}",
                    scope.name
                )));
            }
        }
        self.admit_holders(&landing.into, Some(landing.origin))
            .await
            .map_err(|unheld| match unheld {
                super::holders::Unheld::Foreign => {
                    refused(super::holders::copy_held_for_other_data(&landing.into))
                }
                super::holders::Unheld::Unlisted(cause) => SwitchError::DockerUnavailable
                    .rpc_error(super::holders::copy_unlisted(&landing.into, &cause)),
            })?;
        self.set_verified(&fs, Mark::Origin.name(), &landing.origin.to_string())
            .await?;
        self.marks(&fs)
            .apply(&[Write::Set(Mark::Restored, "on".to_owned())])
            .await?;
        self.ensure_root(&scope.datasets, &layout.root_parent())
            .await?;
        self.zfs(&["rename", &fs, &root]).await?;
        crate::faults::kill_inside(crate::faults::Point::Verb("Mirror.Landed"));
        self.destroy(&parent, Holds::Nothing).await?;
        Ok(())
    }

    async fn lagging(
        &self,
        scope: &Scope,
        parent: &str,
        failure: &str,
    ) -> std::result::Result<(), RpcError> {
        let newest = match self.copy_now(scope).await? {
            Some(VolumeCopy::Slot {
                newest: Some(newest),
                ..
            }) => newest.name.to_string(),
            _ => "-".to_owned(),
        };
        self.marks(parent)
            .apply(&[Write::Set(Mark::MirrorLag, format!("{newest} {failure}"))])
            .await?;
        Ok(())
    }

    async fn seen(&self, scope: &Scope, parent: &str) -> std::result::Result<MirrorSeen, RpcError> {
        let Some(VolumeCopy::Slot {
            newest, pull_state, ..
        }) = self.copy_now(scope).await?
        else {
            return Ok(MirrorSeen::Gone);
        };
        let (pulling, failed) = match pull_state {
            Some(PullState::Receiving { target, .. }) => (Some(target), None),
            Some(PullState::Failed { failure, .. }) => (None, Some(failure)),
            _ => (None, None),
        };
        let failure = match failed {
            Some(failure) => Some(failure),
            None => self
                .marks(parent)
                .local(Mark::MirrorLag)
                .await?
                .and_then(|lag| {
                    let (held, failure) = lag.split_once(' ')?;
                    let now = newest.as_ref().map_or("-", |newest| newest.name.as_str());
                    (now == held).then(|| failure.to_owned())
                }),
        };
        let size_bytes = VolumeStorage::slot_fs(&scope.datasets, &scope.pool, &scope.name)
            .map(|fs| fs.referenced_bytes);
        Ok(MirrorSeen::Here {
            newest,
            pulling,
            failure,
            size_bytes,
        })
    }

    async fn volume_usage(
        &self,
        wire: &DockerVolumeName,
    ) -> std::result::Result<ployz_core::mirror::VolumeUsage, RpcError> {
        let (_, root) = self.mirror_root(wire).await?;
        let output = self
            .zfs(&[
                "get",
                "-Hp",
                "-o",
                "value",
                "referenced,usedbysnapshots,refquota,written",
                &root,
            ])
            .await?;
        let mut values = output.lines().map(|line| line.trim().parse::<u64>().ok());
        let (Some(Some(used_bytes)), Some(Some(snapshot_bytes)), Some(limit), Some(written)) =
            (values.next(), values.next(), values.next(), values.next())
        else {
            return Err(RpcError::from(PluginError::from(format!(
                "{root}'s space doesn't read: {output:?}"
            ))));
        };
        Ok(ployz_core::mirror::VolumeUsage {
            used_bytes,
            snapshot_bytes,
            limit_bytes: limit.filter(|limit| *limit > 0),
            written_bytes: written.unwrap_or(0),
            running: None,
        })
    }

    /// The dataset Mirrors of `wire` send from: its writer root, or the root a Move fenced,
    /// which sends the Move's final point. While the scope lives, no other change runs, so a
    /// full Pool can't take a point a Mirror is about to hold.
    async fn mirror_root(
        &self,
        wire: &DockerVolumeName,
    ) -> std::result::Result<(Scope, String), RpcError> {
        let scope = self.scope(wire).await?.ok_or_else(|| {
            RpcError::from(PluginError::from(
                "this Server has no Machine Pool".to_owned(),
            ))
        })?;
        let root = match scope.root()? {
            Some(root) => Some(root.name.clone()),
            None => scope.fenced().map(|fenced| fenced.name.clone()),
        };
        match root {
            Some(root) => Ok((scope, root)),
            None => Err(refused(format!(
                "Volume {} has no writer on this Server, so it sends no Mirror",
                scope.name
            ))),
        }
    }

    async fn mirror_point(
        &self,
        request: &MirrorPointRequest,
    ) -> std::result::Result<Snapshot, RpcError> {
        if !request.tag.starts_with(HOLD_PREFIX) {
            return Err(refused(format!("{:?} isn't a Mirror's hold", request.tag)));
        }
        let (_scope, root) = self.mirror_root(&request.name).await?;
        let seconds = chrono::Utc::now().timestamp();
        let snapshot: SnapshotName = format!("w-0-{seconds}")
            .parse()
            .map_err(|error| RpcError::from(PluginError::from(format!("{error}"))))?;
        let snapshots = self.snapshots(&root).await?;
        if !snapshots.iter().any(|existing| existing.name == snapshot) {
            let take = match snapshots.first() {
                None => true,
                Some(newest) => self.written_since(&root, &newest.name).await?,
            };
            if take {
                self.zfs(&["snapshot", &format!("{root}@{snapshot}")])
                    .await?;
            }
        }
        let snapshots = self.snapshots(&root).await?;
        self.destroy_snapshots(&root, snapshots.get(2..).unwrap_or_default())
            .await?;
        let newest = self
            .snapshots(&root)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| refused(format!("{root} took no point to send")))?;
        self.bookmark(&root, &request.tag, &newest).await?;
        let held = self.holds_on(&root, std::slice::from_ref(&newest)).await?;
        if !held.iter().any(|(_, tag)| *tag == request.tag) {
            self.zfs(&["hold", &request.tag, &format!("{root}@{}", newest.name)])
                .await?;
        }
        Ok(newest)
    }

    async fn mirror_hold(&self, request: &MirrorHoldRequest) -> Result<()> {
        if !request.tag.starts_with(HOLD_PREFIX) {
            return Err(PluginError::from(format!(
                "{:?} isn't a Mirror's hold",
                request.tag
            )));
        }
        let (_scope, root) = self
            .mirror_root(&request.name)
            .await
            .map_err(|error| PluginError::from(error.message))?;
        let snapshots = self.snapshots(&root).await?;
        let held = self.holds_on(&root, &snapshots).await?;
        for (snapshot, tag) in &held {
            if *tag == request.tag && !request.keep.iter().any(|keep| keep.name == *snapshot) {
                self.zfs(&["release", tag, &format!("{root}@{snapshot}")])
                    .await?;
            }
        }
        for keep in &request.keep {
            let present = snapshots.iter().any(|snapshot| snapshot.guid == keep.guid);
            let holding = held
                .iter()
                .any(|(snapshot, tag)| *snapshot == keep.name && *tag == request.tag);
            if present && !holding {
                self.zfs(&["hold", &request.tag, &format!("{root}@{}", keep.name)])
                    .await?;
            }
            if present {
                self.bookmark(&root, &request.tag, keep).await?;
            }
        }
        let kept: Vec<String> = (request.keep.iter())
            .map(|keep| bookmark_path(&root, &request.tag, keep))
            .collect();
        for (path, tag) in self.mirror_bookmarks(&root).await? {
            if tag == request.tag && !kept.contains(&path) {
                self.zfs(&["destroy", &path]).await?;
            }
        }
        Ok(())
    }

    /// Bookmarks a point `tag`'s Mirror holds: once a full Pool lets the snapshot go, the
    /// Mirror is still known here and goes on from it. Made with the hold, since a Pool with
    /// no room left takes no bookmark.
    async fn bookmark(&self, root: &str, tag: &str, point: &Snapshot) -> Result<()> {
        let path = bookmark_path(root, tag, point);
        let marks = self.mirror_bookmarks(root).await?;
        if !marks.iter().any(|(marked, _)| *marked == path) {
            self.zfs(&["bookmark", &format!("{root}@{}", point.name), &path])
                .await?;
        }
        Ok(())
    }

    /// Each Mirror's bookmark on `under` or a dataset below it, with the Mirror's tag.
    async fn mirror_bookmarks(&self, under: &str) -> Result<Vec<(String, String)>> {
        let listed = self
            .zfs_listing(&["list", "-H", "-o", "name", "-t", "bookmark", "-r", under])
            .await?;
        Ok((listed.lines())
            .filter_map(|path| {
                let (tag, _) = path.split_once('#')?.1.rsplit_once(':')?;
                let mirrors = tag.starts_with(HOLD_PREFIX);
                mirrors.then(|| (path.to_owned(), tag.to_owned()))
            })
            .collect())
    }

    /// Deletes the point `name` Mirrors hold on `root`, keeping its bookmark; false while it is
    /// being sent, and then it stays held. With no room for a bookmark, a Mirror that holds no
    /// other point here gets a new one in its place, which it copies in full.
    pub(super) async fn spend_mirror_point(&self, root: &str, name: &str) -> Result<bool> {
        let path = format!("{root}@{name}");
        let snapshots = self.snapshots(root).await?;
        let mut held = self.holds_on(root, &snapshots).await?;
        held.retain(|(_, tag)| tag.starts_with(HOLD_PREFIX));
        let tags = || held.iter().filter(|(point, _)| point.as_str() == name);
        let point = snapshots.iter().find(|point| point.name.as_str() == name);
        let Some(point) = point.filter(|_| tags().next().is_some()) else {
            return Err(PluginError::from(format!("no Mirror holds {path}")));
        };
        let mut unmarked = Vec::new();
        for (_, tag) in tags() {
            if self.bookmark(root, tag, point).await.is_err() {
                unmarked.push(tag);
            }
        }
        for (_, tag) in tags() {
            self.zfs(&["release", tag, &path]).await?;
        }
        if self.zfs(&["destroy", &path]).await.is_err() {
            for (_, tag) in tags() {
                self.zfs(&["hold", tag, &path]).await?;
            }
            return Ok(false);
        }
        unmarked
            .retain(|tag| !(held.iter()).any(|(other, held)| held == *tag && *other != point.name));
        if !unmarked.is_empty() {
            let new = format!("w-0-{}", self.now_seconds());
            let renewed = format!("{root}@{new}");
            let taken = |other: &Snapshot| other.name.as_str() == new && other.name != point.name;
            if !snapshots.iter().any(taken) {
                self.zfs(&["snapshot", &renewed]).await?;
            }
            for tag in unmarked {
                self.zfs(&["hold", tag, &renewed]).await?;
            }
        }
        Ok(true)
    }

    async fn mirror_holds(&self, request: &MirrorHoldsRequest) -> Result<Vec<MirrorHold>> {
        let Some(pool) = self.pool.one_usable().await? else {
            return Ok(Vec::new());
        };
        let layout = DatasetLayout::of(&pool);
        let mut roots = BTreeMap::new();
        for dataset in self.datasets(&pool).await? {
            let Some(name) = layout.place(&dataset.name).sending_root() else {
                continue;
            };
            let Ok(wire) = DockerVolumeName::parse(name) else {
                continue;
            };
            if name.parse::<VolumeName>().is_err()
                || request.name.as_ref().is_some_and(|asked| *asked != wire)
            {
                continue;
            }
            roots.insert(dataset.name, wire);
        }
        if roots.is_empty() {
            return Ok(Vec::new());
        }
        let mut parents = Vec::new();
        for parent in [layout.root_parent(), layout.fenced_parent()] {
            let under = format!("{parent}/");
            if roots.keys().any(|root| root.starts_with(&under)) {
                parents.push(parent);
            }
        }
        let mut args = vec![
            "list",
            "-Hp",
            "-t",
            "snapshot",
            "-o",
            "name,guid,creation,userrefs",
            "-S",
            "createtxg",
            "-r",
        ];
        args.extend(parents.iter().map(String::as_str));
        let listed = HeldSnapshot::parse(&self.zfs_listing(&args).await?)?;
        let held: Vec<String> = listed
            .iter()
            .filter(|listed| listed.held && roots.contains_key(&listed.dataset))
            .map(|listed| format!("{}@{}", listed.dataset, listed.snapshot.name))
            .collect();
        let mut args = vec!["holds", "-H"];
        args.extend(held.iter().map(String::as_str));
        let holds = match held.is_empty() {
            true => String::new(),
            false => self.zfs_listing(&args).await?,
        };
        let mut tags_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for line in holds.lines() {
            let mut fields = line.split('\t');
            if let (Some(snapshot), Some(tag)) = (fields.next(), fields.next())
                && tag.starts_with(HOLD_PREFIX)
            {
                tags_of
                    .entry(snapshot.to_owned())
                    .or_default()
                    .push(tag.to_owned());
            }
        }
        let mut found: BTreeMap<(&str, String), Vec<Snapshot>> = BTreeMap::new();
        for listed in &listed {
            let full = format!("{}@{}", listed.dataset, listed.snapshot.name);
            for tag in tags_of.get(&full).into_iter().flatten() {
                found
                    .entry((listed.dataset.as_str(), tag.clone()))
                    .or_default()
                    .push(listed.snapshot.clone());
            }
        }
        let mut marks = Vec::new();
        for parent in &parents {
            marks.extend(self.mirror_bookmarks(parent).await?);
        }
        for (path, tag) in &marks {
            if let Some((root, _)) = path.split_once('#') {
                found.entry((root, tag.clone())).or_default();
            }
        }
        Ok(found
            .into_iter()
            .filter_map(|((dataset, tag), snapshots)| {
                Some(MirrorHold {
                    name: roots.get(dataset)?.clone(),
                    tag,
                    snapshots,
                })
            })
            .collect())
    }

    async fn holds_on(
        &self,
        dataset: &str,
        snapshots: &[Snapshot],
    ) -> Result<Vec<(SnapshotName, String)>> {
        if snapshots.is_empty() {
            return Ok(Vec::new());
        }
        let named: Vec<String> = snapshots
            .iter()
            .map(|snapshot| format!("{dataset}@{}", snapshot.name))
            .collect();
        let mut args = vec!["holds", "-H"];
        args.extend(named.iter().map(String::as_str));
        let output = self.zfs(&args).await?;
        Ok(output
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let snapshot = fields.next()?.split_once('@')?.1.parse().ok()?;
                let tag = fields.next()?.to_owned();
                Some((snapshot, tag))
            })
            .collect())
    }

    pub(super) async fn release_mirror_holds(&self, dataset: &str) -> Result<bool> {
        self.release_holds_matching(dataset, |tag| tag.starts_with(HOLD_PREFIX))
            .await
    }

    pub(super) async fn release_ployz_holds(&self, dataset: &str) -> Result<()> {
        self.release_holds_matching(dataset, |tag| {
            tag.starts_with(HOLD_PREFIX) || tag == super::snapshots::BACKUP_HOLD
        })
        .await
        .map(drop)
    }

    async fn release_holds_matching(
        &self,
        dataset: &str,
        matches: impl Fn(&str) -> bool,
    ) -> Result<bool> {
        let output = self
            .zfs(&[
                "list",
                "-H",
                "-p",
                "-t",
                "snapshot",
                "-o",
                "name,userrefs",
                "-r",
                dataset,
            ])
            .await?;
        let mut released = false;
        for (snapshot, refs) in output.lines().filter_map(|line| line.split_once('\t')) {
            if refs.trim() == "0" {
                continue;
            }
            let holds = self.zfs(&["holds", "-H", snapshot]).await?;
            for tag in holds.lines().filter_map(|line| line.split('\t').nth(1)) {
                if matches(tag) {
                    self.zfs(&["release", tag, snapshot]).await?;
                    released = true;
                }
            }
        }
        for (path, _) in self.mirror_bookmarks(dataset).await? {
            self.zfs(&["destroy", &path]).await?;
        }
        Ok(released)
    }
}

fn bookmark_path(root: &str, tag: &str, point: &Snapshot) -> String {
    format!("{root}#{tag}:{}", point.guid)
}

struct HeldSnapshot {
    dataset: String,
    snapshot: Snapshot,
    held: bool,
}

impl HeldSnapshot {
    fn parse(output: &str) -> Result<Vec<Self>> {
        let mut snapshots = Vec::new();
        for line in output.lines() {
            let invalid = || PluginError::from(format!("invalid ZFS snapshot output: {line}"));
            let mut fields = line.split('\t');
            let (Some(full_name), Some(guid), Some(created), Some(userrefs), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return Err(invalid());
            };
            let Some((dataset, name)) = full_name.split_once('@') else {
                return Err(invalid());
            };
            let Ok(name) = name.parse::<SnapshotName>() else {
                continue;
            };
            let userrefs: u64 = userrefs.parse().map_err(|_| invalid())?;
            snapshots.push(Self {
                dataset: dataset.to_owned(),
                snapshot: Snapshot {
                    name,
                    guid: ployz_core::SnapshotGuid::new(guid.parse().map_err(|_| invalid())?),
                    created_unix_seconds: created.parse().map_err(|_| invalid())?,
                },
                held: userrefs > 0,
            });
        }
        Ok(snapshots)
    }
}
