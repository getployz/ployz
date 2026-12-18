use std::collections::BTreeMap;

use axum::{Json, extract::State};
use ployz_core::{
    CopyRefusal, DockerVolumeName, PullState, RpcError, SetVolumeCopyRefused, Snapshot,
    SnapshotName, VolumeCopy, VolumeGen,
};

use super::{
    PluginError, Result, VolumeName, VolumeStorage,
    copy::{Scope, no_room, refuse},
    marks::{Mark, Write},
    storage::Holds,
    transfer::STOP_DEADLINE,
};
use crate::{
    dataset_layout::DatasetLayout,
    volume_copy::{
        MIRROR_HOLD_PREFIX as HOLD_PREFIX, MirrorBatonRequest, MirrorHold, MirrorHoldRequest,
        MirrorHoldsRequest, MirrorPointRequest, MirrorPullRequest, MirrorSeen, MirrorStartRequest,
        MirrorStarted, MirrorStopRequest, PullRequest, SnapshotRequest, VolumeUsageRequest,
    },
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

pub(super) async fn land(
    State(storage): State<VolumeStorage>,
    Json(request): Json<ployz_core::baton::Landing>,
) -> Json<std::result::Result<(), RpcError>> {
    Json(storage.mirror_land(&request).await)
}

pub(super) async fn baton(
    State(storage): State<VolumeStorage>,
    Json(request): Json<MirrorBatonRequest>,
) -> Json<std::result::Result<Option<ployz_core::baton::MirroredBaton>, RpcError>> {
    Json(storage.mirror_baton(&request.name).await)
}

pub(super) async fn usage(
    State(storage): State<VolumeStorage>,
    Json(request): Json<VolumeUsageRequest>,
) -> Json<std::result::Result<ployz_core::baton::VolumeUsage, RpcError>> {
    Json(storage.volume_usage(&request.name).await)
}

pub(super) async fn holds(
    State(storage): State<VolumeStorage>,
    Json(request): Json<MirrorHoldsRequest>,
) -> Json<std::result::Result<Vec<MirrorHold>, RpcError>> {
    Json(storage.mirror_holds(&request).await.map_err(RpcError::from))
}

fn refused(message: String) -> RpcError {
    refuse(CopyRefusal::NoTransition, None, message)
}

fn busy(error: &RpcError) -> bool {
    matches!(
        error.evidence::<SetVolumeCopyRefused>(),
        Some(SetVolumeCopyRefused {
            reason: CopyRefusal::Busy,
            ..
        })
    )
}

impl VolumeStorage {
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
            return Err(self
                .refuse_found(
                    &scope,
                    CopyRefusal::Busy,
                    format!("Volume {name}'s Mirror is still stopping its pull; try again"),
                )
                .await);
        }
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
        if let Some(stamp) = &request.stamp {
            self.keep_stamp(&scope, &parent, stamp).await?;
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
            r#gen: VolumeGen::default(),
        };
        let pulled = self.pull_into(scope, &pull, None).await;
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

    async fn mirror_land(
        &self,
        landing: &ployz_core::baton::Landing,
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
            self.zfs(&["inherit", "mountpoint", &root]).await?;
            self.zfs(&["set", "readonly=off", &root]).await?;
            return Ok(());
        }
        if scope.slot().is_none() || self.slot_id(&parent).await? != landing.slot {
            return Err(refused(format!(
                "this Server holds no Mirror of {} to land as {into}",
                scope.name
            )));
        }
        // The receipt binds only the origin and the point, so the slot must be one a Mirror
        // start made here: never an old copy a cut or departure parked, or one it handed.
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
            return Err(self
                .refuse_found(
                    &scope,
                    CopyRefusal::Busy,
                    format!("Volume {}'s Mirror is still pulling; try again", scope.name),
                )
                .await);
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
            return Err(refuse(
                CopyRefusal::Behind,
                None,
                format!(
                    "the Mirror of {} here isn't at snapshot {} yet",
                    scope.name, landing.point
                ),
            ));
        }
        self.admit_holders(&landing.into, Some(landing.origin))
            .await
            .map_err(|unheld| match unheld {
                super::holders::Unheld::Foreign => {
                    refused(super::holders::copy_held_for_other_data(&landing.into))
                }
                super::holders::Unheld::Unlisted(cause) => refuse(
                    CopyRefusal::DockerUnavailable,
                    None,
                    super::holders::copy_unlisted(&landing.into, &cause),
                ),
            })?;
        let carried = self.mirrored_slot(&parent, &fs).await?;
        let marks = self.marks(&fs);
        if let Some(carried) = carried {
            let value = serde_json::to_string(&carried)
                .map_err(|error| RpcError::from(PluginError::from(error.to_string())))?;
            marks.apply(&[Write::Set(Mark::LandedBaton, value)]).await?;
        }
        marks.land(landing.point, None::<String>).await?;
        self.set_verified(&fs, Mark::Origin.name(), &landing.origin.to_string())
            .await?;
        marks
            .apply(&[Write::Set(Mark::Restored, "on".to_owned())])
            .await?;
        self.ensure_root(&scope.datasets, &layout.root_parent())
            .await?;
        self.zfs(&["rename", &fs, &root]).await?;
        self.destroy(&parent, Holds::Nothing).await?;
        self.zfs(&["inherit", "mountpoint", &root]).await?;
        self.zfs(&["set", "readonly=off", &root]).await?;
        Ok(())
    }

    async fn stamps_here(&self, parent: &str) -> Result<Vec<ployz_core::baton::StampedBaton>> {
        Ok(self
            .marks(parent)
            .local(Mark::MirrorBaton)
            .await?
            .and_then(|kept| serde_json::from_str(&kept).ok())
            .unwrap_or_default())
    }

    async fn slot_newest(&self, scope: &Scope) -> Result<Option<ployz_core::Snapshot>> {
        match VolumeStorage::slot_fs(&scope.datasets, &scope.pool, &scope.name) {
            Some(fs) => {
                let fs = fs.name.clone();
                self.newest_snapshot(&fs).await
            }
            None => Ok(None),
        }
    }

    async fn mirrored_slot(
        &self,
        parent: &str,
        fs: &str,
    ) -> Result<Option<ployz_core::baton::MirroredBaton>> {
        let newest = self.newest_snapshot(fs).await?;
        let carried = self
            .marks(fs)
            .local(Mark::LandedBaton)
            .await?
            .and_then(|kept| serde_json::from_str(&kept).ok());
        if let Some(carried) = landing_from(carried, newest.as_ref()) {
            return Ok(Some(carried));
        }
        let stamps = self.stamps_here(parent).await?;
        let Some(stamped) = at_point(&stamps, newest.as_ref().map(|newest| newest.guid)) else {
            return Ok(None);
        };
        let origin = match &newest {
            Some(newest) => self.origin_of(None, Some((fs, Some(&newest.name)))).await?,
            None => None,
        };
        Ok(Some(ployz_core::baton::MirroredBaton {
            fence: stamps.last().filter(|fence| *fence != stamped).cloned(),
            stamped: stamped.clone(),
            newest,
            origin,
        }))
    }

    async fn keep_stamp(
        &self,
        scope: &Scope,
        parent: &str,
        stamp: &ployz_core::baton::StampedBaton,
    ) -> std::result::Result<(), RpcError> {
        let newest = self.slot_newest(scope).await?.map(|newest| newest.guid);
        let Some(kept) = keep(self.stamps_here(parent).await?, stamp, newest) else {
            return Ok(());
        };
        let value = serde_json::to_string(&kept)
            .map_err(|error| RpcError::from(PluginError::from(error.to_string())))?;
        self.marks(parent)
            .apply(&[Write::Set(Mark::MirrorBaton, value)])
            .await?;
        Ok(())
    }

    async fn mirror_baton(
        &self,
        wire: &DockerVolumeName,
    ) -> std::result::Result<Option<ployz_core::baton::MirroredBaton>, RpcError> {
        let Some(scope) = self.scope(wire).await? else {
            return Ok(None);
        };
        if scope.not_restoring().is_err() {
            return Ok(None);
        }
        if scope.slot().is_none() {
            return self.landed_baton(&scope).await;
        }
        let parent = DatasetLayout::of(&scope.pool).slot_parent(&scope.name);
        let Some(fs) = VolumeStorage::slot_fs(&scope.datasets, &scope.pool, &scope.name)
            .map(|fs| fs.name.clone())
        else {
            return Ok(None);
        };
        Ok(self.mirrored_slot(&parent, &fs).await?)
    }

    async fn landed_baton(
        &self,
        scope: &Scope,
    ) -> std::result::Result<Option<ployz_core::baton::MirroredBaton>, RpcError> {
        let Some(root) = scope.root()? else {
            return Ok(None);
        };
        let root = root.name.clone();
        let Some(carried) = self
            .marks(&root)
            .local(Mark::LandedBaton)
            .await?
            .and_then(|kept| serde_json::from_str::<ployz_core::baton::MirroredBaton>(&kept).ok())
        else {
            return Ok(None);
        };
        Ok(Some(ployz_core::baton::MirroredBaton {
            newest: self.newest_snapshot(&root).await?,
            ..carried
        }))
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
            stamp: self.stamps_here(parent).await?.pop().map(Box::new),
        })
    }

    async fn volume_usage(
        &self,
        wire: &DockerVolumeName,
    ) -> std::result::Result<ployz_core::baton::VolumeUsage, RpcError> {
        let root = self.mirror_root(wire).await?;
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
        Ok(ployz_core::baton::VolumeUsage {
            used_bytes,
            snapshot_bytes,
            limit_bytes: limit.filter(|limit| *limit > 0),
            written_bytes: written.unwrap_or(0),
            running: None,
        })
    }

    async fn mirror_root(&self, wire: &DockerVolumeName) -> std::result::Result<String, RpcError> {
        let scope = self.scope(wire).await?.ok_or_else(|| {
            RpcError::from(PluginError::from(
                "this Server has no Machine Pool".to_owned(),
            ))
        })?;
        let root = scope.root()?.map(|root| root.name.clone());
        root.ok_or_else(|| {
            refused(format!(
                "Volume {} has no writer on this Server, so it sends no Mirror",
                scope.name
            ))
        })
    }

    async fn mirror_point(
        &self,
        request: &MirrorPointRequest,
    ) -> std::result::Result<Snapshot, RpcError> {
        if !request.tag.starts_with(HOLD_PREFIX) {
            return Err(refused(format!("{:?} isn't a Mirror's hold", request.tag)));
        }
        let root = self.mirror_root(&request.name).await?;
        let epoch = self
            .marks(&root)
            .local(Mark::Epoch)
            .await?
            .unwrap_or_else(|| "0".to_owned());
        let seconds = chrono::Utc::now().timestamp();
        let snapshot: SnapshotName = format!("w-{epoch}-{seconds}")
            .parse()
            .map_err(|error| RpcError::from(PluginError::from(format!("{error}"))))?;
        self.copy_run_snapshot(&SnapshotRequest {
            name: request.name.clone(),
            snapshot,
            r#gen: VolumeGen::default(),
        })
        .await?;
        let root = self.mirror_root(&request.name).await?;
        let newest = self
            .snapshots(&root)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| refused(format!("{root} took no point to send")))?;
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
        let root = self
            .mirror_root(&request.name)
            .await
            .map_err(|error| PluginError::from(error.message))?;
        let snapshots = self.snapshots(&root).await?;
        let held = self.holds_on(&root, &snapshots).await?;
        for (snapshot, tag) in &held {
            if *tag == request.tag && !request.keep.contains(snapshot) {
                self.zfs(&["release", tag, &format!("{root}@{snapshot}")])
                    .await?;
            }
        }
        for keep in &request.keep {
            let present = snapshots.iter().any(|snapshot| snapshot.name == *keep);
            let holding = held
                .iter()
                .any(|(snapshot, tag)| snapshot == keep && *tag == request.tag);
            if present && !holding {
                self.zfs(&["hold", &request.tag, &format!("{root}@{keep}")])
                    .await?;
            }
        }
        Ok(())
    }

    async fn mirror_holds(&self, request: &MirrorHoldsRequest) -> Result<Vec<MirrorHold>> {
        let Some(pool) = self.pool.one_usable().await? else {
            return Ok(Vec::new());
        };
        let layout = DatasetLayout::of(&pool);
        let mut roots = BTreeMap::new();
        for dataset in self.datasets(&pool).await? {
            let Some(name) = layout.place(&dataset.name).writer_root() else {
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
        let listed = HeldSnapshot::parse(
            &self
                .zfs_listing(&[
                    "list",
                    "-Hp",
                    "-t",
                    "snapshot",
                    "-o",
                    "name,guid,creation,userrefs",
                    "-S",
                    "createtxg",
                    "-r",
                    &layout.root_parent(),
                ])
                .await?,
        )?;
        let held: Vec<String> = listed
            .iter()
            .filter(|listed| listed.held && roots.contains_key(&listed.dataset))
            .map(|listed| format!("{}@{}", listed.dataset, listed.snapshot.name))
            .collect();
        if held.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["holds", "-H"];
        args.extend(held.iter().map(String::as_str));
        let mut tags_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for line in self.zfs_listing(&args).await?.lines() {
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

    /// Releases every Mirror's hold on the snapshots of `dataset` and its children, so a
    /// destroy of data no Server writes anymore isn't refused for them. Returns whether
    /// any hold was released.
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
        Ok(released)
    }
}

fn landing_from(
    carried: Option<ployz_core::baton::MirroredBaton>,
    newest: Option<&ployz_core::Snapshot>,
) -> Option<ployz_core::baton::MirroredBaton> {
    let newest = newest?;
    carried
        .filter(|carried| carried.stamped.baton.point == newest.guid)
        .map(|carried| ployz_core::baton::MirroredBaton {
            newest: Some(newest.clone()),
            ..carried
        })
}

fn at_point(
    stamps: &[ployz_core::baton::StampedBaton],
    newest: Option<ployz_core::SnapshotGuid>,
) -> Option<&ployz_core::baton::StampedBaton> {
    stamps
        .iter()
        .rev()
        .find(|stamp| Some(stamp.baton.point) == newest)
}

fn keep(
    kept: Vec<ployz_core::baton::StampedBaton>,
    stamp: &ployz_core::baton::StampedBaton,
    newest: Option<ployz_core::SnapshotGuid>,
) -> Option<Vec<ployz_core::baton::StampedBaton>> {
    if !replaces(kept.last(), stamp) {
        return None;
    }
    let mut kept: Vec<_> = at_point(&kept, newest)
        .filter(|at| *at != stamp)
        .cloned()
        .into_iter()
        .collect();
    kept.push(stamp.clone());
    Some(kept)
}

fn replaces(
    kept: Option<&ployz_core::baton::StampedBaton>,
    stamp: &ployz_core::baton::StampedBaton,
) -> bool {
    kept.is_none_or(|kept| {
        if kept.baton.birth != stamp.baton.birth {
            return stamp.baton.birth.made_at > kept.baton.birth.made_at;
        }
        match kept.baton.number.cmp(&stamp.baton.number) {
            std::cmp::Ordering::Less => true,
            std::cmp::Ordering::Equal => {
                kept.baton.passed.is_none() || stamp.baton.passed.is_some()
            }
            std::cmp::Ordering::Greater => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        BirthNonce, DockerVolumeName, MachineId, Namespace, SlotId, SnapshotGuid, VolumeOrigin,
        authority::Timestamp,
        baton::{MirrorBaton, Number, ServiceBirth, StampedBaton},
    };

    use super::{at_point, keep, landing_from, replaces};

    fn stamp(nonce: u8, number: u64) -> StampedBaton {
        stamp_at(nonce, number, 1)
    }

    fn at(point: u64, stamp: StampedBaton) -> StampedBaton {
        StampedBaton {
            baton: MirrorBaton {
                point: SnapshotGuid::new(point),
                ..stamp.baton
            },
            ..stamp
        }
    }

    #[test]
    fn a_landing_cut_short_after_its_origin_changed_still_reads_as_the_mirror_it_was() {
        let source = VolumeOrigin::parse(&"c".repeat(64)).unwrap();
        let carried = ployz_core::baton::MirroredBaton {
            newest: None,
            stamped: at(1, stamp(4, 7)),
            fence: None,
            origin: Some(source),
        };
        let newest = |guid| ployz_core::Snapshot {
            name: "w-0-1".parse().unwrap(),
            guid: SnapshotGuid::new(guid),
            created_unix_seconds: 2,
        };
        let resumed = landing_from(Some(carried.clone()), Some(&newest(1))).unwrap();
        assert_eq!(resumed.origin, Some(source));
        assert_eq!(resumed.newest, Some(newest(1)));
        assert_eq!(landing_from(Some(carried), Some(&newest(2))), None);
    }

    #[test]
    fn a_stamp_sent_ahead_of_a_pull_that_never_landed_never_names_the_older_point() {
        let held = at(1, stamp(4, 7));
        let kept = keep(Vec::new(), &held, Some(SnapshotGuid::new(1))).unwrap();
        assert_eq!(at_point(&kept, Some(SnapshotGuid::new(1))), Some(&held));
        let passed = StampedBaton {
            baton: MirrorBaton {
                passed: Some(ployz_core::baton::To::Machine(
                    MachineId::parse("b".repeat(32)).unwrap(),
                )),
                ..at(2, stamp(4, 7)).baton
            },
            ..stamp(4, 7)
        };
        let kept = keep(kept, &passed, Some(SnapshotGuid::new(1))).unwrap();
        assert_eq!(at_point(&kept, Some(SnapshotGuid::new(1))), Some(&held));
        assert_eq!(kept.last(), Some(&passed));
        let ahead = at(3, stamp(4, 8));
        let kept = keep(kept, &ahead, Some(SnapshotGuid::new(2))).unwrap();
        assert_eq!(at_point(&kept, Some(SnapshotGuid::new(1))), None);
        assert_eq!(at_point(&kept, Some(SnapshotGuid::new(2))), Some(&passed));
    }

    fn stamp_at(nonce: u8, number: u64, made_at: u64) -> StampedBaton {
        StampedBaton {
            baton: MirrorBaton {
                home: MachineId::parse("a".repeat(32)).unwrap(),
                volume: DockerVolumeName::parse("app_vol-data").unwrap(),
                slot: SlotId::new(9),
                birth: ServiceBirth {
                    namespace: Namespace::parse("app").unwrap(),
                    made_at: Timestamp::from_millis(made_at).unwrap(),
                    nonce: BirthNonce::from_bytes([nonce; 16]),
                },
                number: Number(number),
                skipped: Vec::new(),
                passed: None,
                point: SnapshotGuid::new(1),
                origin: VolumeOrigin::parse(&"c".repeat(64)).unwrap(),
            },
            mac: ployz_core::baton::BatonMac([0; 32]),
        }
    }

    #[test]
    fn a_replayed_older_pull_never_lowers_a_slots_baton_number() {
        assert!(!replaces(Some(&stamp(4, 7)), &stamp(4, 6)));
        assert!(replaces(Some(&stamp(4, 7)), &stamp(4, 8)));
        assert!(replaces(Some(&stamp(4, 7)), &stamp_at(5, 1, 2)));
        assert!(replaces(None, &stamp(4, 1)));
    }

    #[test]
    fn a_replayed_stamp_never_undoes_a_pass_or_goes_back_to_an_older_birth() {
        let passed = StampedBaton {
            baton: MirrorBaton {
                passed: Some(ployz_core::baton::To::Machine(
                    MachineId::parse("b".repeat(32)).unwrap(),
                )),
                ..stamp(4, 7).baton
            },
            ..stamp(4, 7)
        };
        assert!(!replaces(Some(&passed), &stamp(4, 7)));
        assert!(replaces(Some(&stamp(4, 7)), &passed));
        assert!(!replaces(Some(&stamp_at(5, 1, 2)), &stamp(4, 9)));
    }
}

#[derive(Debug, PartialEq, Eq)]
struct HeldSnapshot {
    dataset: String,
    snapshot: Snapshot,
    held: bool,
}

impl HeldSnapshot {
    fn parse(output: &str) -> Result<Vec<Self>> {
        let mut listed = Vec::new();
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
            listed.push(Self {
                dataset: dataset.to_owned(),
                snapshot: Snapshot {
                    name,
                    guid: ployz_core::SnapshotGuid::new(guid.parse().map_err(|_| invalid())?),
                    created_unix_seconds: created.parse().map_err(|_| invalid())?,
                },
                held: userrefs.parse::<u64>().map_err(|_| invalid())? > 0,
            });
        }
        Ok(listed)
    }
}
