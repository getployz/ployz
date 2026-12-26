use ployz_core::{
    DockerVolumeName, SeedCopyRequest, SeedVolumeRequest, SetVolumeSizeReply, SetVolumeSizeRequest,
    TrashId, VolumeCopyView, VolumeIncarnation, VolumeRemoved,
    authority::{
        AuthorityRefusal, CopyFacts, CopyVerified, CopyWindow, MismatchField, Purpose, Signed,
        Timestamp, TrashApproval, TrashAsk, TrashFacts, TrashIntoApproval, TrashIntoAsk,
        VolumeCopyRef, VolumeDeleteApproval, VolumeDeleteFacts, copy, trash, volume_delete,
    },
};
use ployz_decide::volume_delete::Designated;

use super::{Error, LocalMachine, Scope, SwitchGuard};
use crate::{
    docker::Deletes,
    faults::Point,
    machine::has_cluster_identity,
    volume_copy::{
        CopyBinding, CopySource, SeedCopy, SignTrashRequest, SizeSetRequest, StartWindow,
        VOLUME_SEED_COPY_ROUTE, VOLUME_SEED_ROUTE, VOLUME_SIZE_SET_ROUTE,
    },
};

impl LocalMachine {
    pub(crate) async fn admit_preview_arrival(&self, name: &DockerVolumeName) -> Result<(), Error> {
        ployz_core::admit_preview_arrival(&self.record().id(), name)
            .map_err(Error::PreviewRefused)?;
        match ployz_core::PreviewNamespace::holding(name) {
            Some(preview) => self.admit_preview_runs(preview.namespace()).await,
            None => Ok(()),
        }
    }

    pub(crate) async fn open_preview_arrival(&self, name: &DockerVolumeName) -> Result<(), Error> {
        ployz_core::admit_preview_arrival(&self.record().id(), name)
            .map_err(Error::PreviewRefused)?;
        match ployz_core::PreviewNamespace::holding(name) {
            Some(preview) => self
                .approvals
                .open_preview(preview.namespace())
                .await?
                .map_err(Error::PreviewRefused),
            None => Ok(()),
        }
    }

    pub async fn seed_volume(&self, request: &SeedVolumeRequest) -> Result<VolumeCopyView, Error> {
        self.admit_preview_arrival(&request.into).await?;
        let switch = self.lock_switch().await?;
        switch.admit_preview_arrival(&request.into).await?;
        switch.full_caller()?;
        let request = request.clone();
        switch
            .finish_detached(move |switch| async move {
                switch.open_preview_arrival(&request.into).await?;
                switch
                    .volume_verb("SeedVolume", VOLUME_SEED_ROUTE, &request)
                    .await
            })
            .await
    }

    /// SeedCopy: a Volume.Seed an Operator sends under a person's Copy step, under the
    /// switch lock (used for backup restores and volume copies).
    ///
    /// # Errors
    ///
    /// Returns [`Error::CopyRefused`] for a step that does not open here, or the plugin's error.
    /// Seed a Volume's copy under `fence`, which a copy from a backup hands to the restore it
    /// starts in the background, so the fence holds until that restore ends.
    pub async fn seed_copy(
        &self,
        request: SeedCopyRequest,
        fence: Option<super::deploy_lease::DeployFence>,
    ) -> Result<VolumeCopyView, Error> {
        let into = request.seed.into.clone();
        match self.admit_copy(request, CopySource::Point).await? {
            Admitted::Seeded(view) => Ok(*view),
            Admitted::Backup(request, step) => {
                match self.keep_restore((*request).clone(), step, fence).await? {
                    super::backup_restore::Kept::Started | super::backup_restore::Kept::Running => {
                        Ok(VolumeCopyView::of(None))
                    }
                    super::backup_restore::Kept::Landed => {
                        let view = self
                            .volume_verb::<VolumeCopyView>(
                                "InspectVolumeCopy",
                                crate::volume_copy::VOLUME_INSPECT_ROUTE,
                                &ployz_core::InspectVolumeCopyRequest {
                                    name: into.clone(),
                                    prove: false,
                                },
                            )
                            .await?;
                        match super::backup_restore::carries_birth(&request, &view) {
                            true => Ok(view),
                            false => {
                                super::backup_restore::forget_landed(self.owner.data_dir(), &into)?;
                                Ok(VolumeCopyView::of(None))
                            }
                        }
                    }
                }
            }
        }
    }

    pub(super) async fn admit_copy(
        &self,
        request: SeedCopyRequest,
        from: CopySource,
    ) -> Result<Admitted, Error> {
        self.admit_preview_arrival(&request.seed.into).await?;
        let switch = self.lock_switch().await?;
        switch.admit_preview_arrival(&request.seed.into).await?;
        switch
            .finish_detached(move |switch| async move {
                let record = switch.record();
                if !record.has_cluster_identity() {
                    return Err(Error::NotParticipating);
                }
                let read = Timestamp::now();
                let clock = switch.approval_clock().await?;
                let now = clock.now;
                let facts = CopyFacts {
                    trusted: &clock.trusted,
                    cluster: clock.cluster,
                    machine: record.id(),
                    now,
                };
                let verified = copy::verify(&request.step, &request.seed, &facts)
                    .map_err(Error::CopyRefused)?;
                let birth = verified.origin().map_err(|error| {
                    Error::CopyRefused(AuthorityRefusal::Malformed {
                        purpose: Purpose::Workflow,
                        problem: error.to_string(),
                    })
                })?;
                switch.open_preview_arrival(&request.seed.into).await?;
                switch.approvals.take_copy(&verified).await?;
                let step = &verified.step;
                if step.backup.is_some() && from == CopySource::Point {
                    return Ok(Admitted::Backup(Box::new(request), verified.digest));
                }
                let seed = SeedCopy {
                    seed: request.seed,
                    copy: CopyBinding {
                        birth,
                        source: step.origin,
                        taken_at: step.taken_at,
                        step: verified.digest,
                        window: match verified.window {
                            CopyWindow::Open => StartWindow::Open {
                                closes: plugin_closes(&verified, (read, now)),
                            },
                            CopyWindow::Closed => StartWindow::Closed,
                        },
                        from,
                    },
                };
                switch
                    .volume_verb::<VolumeCopyView>("SeedCopy", VOLUME_SEED_COPY_ROUTE, &seed)
                    .await
                    .map(|view| Admitted::Seeded(Box::new(view)))
            })
            .await
    }

    pub async fn set_volume_size(
        &self,
        request: &SetVolumeSizeRequest,
    ) -> Result<SetVolumeSizeReply, Error> {
        let request = SizeSetRequest {
            size: request.clone(),
            signed: matches!(self.scope_now()?, Scope::Full(_)),
        };
        let switch = self.lock_switch().await?;
        switch
            .finish_verb("SetVolumeSize", VOLUME_SIZE_SET_ROUTE, request)
            .await
    }

    /// Call the plugin's `route` for the volume verb `verb` on a joined Machine.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotParticipating`] off a Cluster, or the plugin's error.
    pub async fn volume_verb<T: serde::de::DeserializeOwned>(
        &self,
        verb: &'static str,
        route: &str,
        request: &impl serde::Serialize,
    ) -> Result<T, Error> {
        self.require_joined()?;
        crate::faults::apply(Point::Verb(verb)).await;
        self.plugin
            .call::<T>(route, request)
            .await
            .map_err(Error::StoragePreparation)
    }

    /// Restore a Trash entry, fenced by `lease` on the Volume the entry was, which only the
    /// Trash listing names. The fence holds until the detached restore ends.
    pub async fn restore_trash(
        &self,
        request: &ployz_core::RestoreTrashRequest,
        lease: Option<&ployz_core::DeployLease>,
    ) -> Result<ployz_core::TrashRestored, Error> {
        self.admit_trash(request.approval.as_ref(), request.into())
            .await?;
        // A lease that is no live grant is refused before the Trash is read.
        if lease.is_some() {
            self.deploy_fence(lease, super::deploy_lease::Touches::Listing)
                .await?;
        }
        let switch = self.lock_switch().await?;
        let trash: ployz_core::TrashList = self
            .volume_verb(
                "ListTrash",
                crate::volume_copy::TRASH_LIST_ROUTE,
                &ployz_core::ListTrashRequest {},
            )
            .await?;
        let entry = trash
            .entries
            .iter()
            .find(|entry| entry.id == request.id)
            .ok_or_else(|| {
                Error::PreviewRefused(ployz_core::PreviewRefusal::UnreadTrash {
                    id: request.id.to_string(),
                })
            })?;
        let name = entry.name.clone();
        let fence = self
            .deploy_fence(lease, super::deploy_lease::Touches::Volumes(&[&name]))
            .await?;
        let request = request.clone();
        switch
            .finish_detached(move |switch| async move {
                let _fence = fence;
                switch.open_preview_arrival(&name).await?;
                switch
                    .volume_verb(
                        "RestoreTrash",
                        crate::volume_copy::TRASH_RESTORE_ROUTE,
                        &request,
                    )
                    .await
            })
            .await
    }

    pub async fn restore_trash_into(
        &self,
        request: &ployz_core::RestoreTrashIntoRequest,
    ) -> Result<ployz_core::TrashRestoredInto, Error> {
        self.admit_trash_into(
            request.approval.as_ref(),
            TrashIntoAsk {
                id: request.id,
                into: &request.into,
                birth: &request.birth,
            },
        )
        .await?;
        let origin = ployz_core::VolumeOrigin::of(&request.birth).map_err(|error| {
            Error::TrashIntoRefused(AuthorityRefusal::Malformed {
                purpose: Purpose::Workflow,
                problem: error.to_string(),
            })
        })?;
        self.admit_preview_arrival(&request.into).await?;
        let switch = self.lock_switch().await?;
        switch.admit_preview_arrival(&request.into).await?;
        let restore = crate::volume_copy::RestoreTrashIntoPluginRequest {
            id: request.id,
            into: request.into.clone(),
            origin,
            bound: request.bound,
        };
        switch
            .finish_detached(move |switch| async move {
                switch.open_preview_arrival(&restore.into).await?;
                switch
                    .volume_verb(
                        "RestoreTrashInto",
                        crate::volume_copy::TRASH_RESTORE_INTO_ROUTE,
                        &restore,
                    )
                    .await
            })
            .await
    }

    pub async fn empty_trash(
        &self,
        request: &ployz_core::EmptyTrashRequest,
    ) -> Result<ployz_core::TrashEmptied, Error> {
        self.admit_trash(request.approval.as_ref(), request.into())
            .await?;
        self.volume_verb("EmptyTrash", crate::volume_copy::TRASH_EMPTY_ROUTE, request)
            .await
    }

    async fn admit_trash(
        &self,
        approval: Option<&Signed<TrashApproval>>,
        ask: TrashAsk<'_>,
    ) -> Result<(), Error> {
        if let Scope::Full(_) = self.scope_now()? {
            return Ok(());
        }
        let approval = approval.ok_or(Error::TrashRefused(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow,
        }))?;
        let clock = self.approval_clock().await?;
        let facts = TrashFacts {
            trusted: &clock.trusted,
            cluster: clock.cluster,
            machine: self.record().id(),
            now: clock.now,
        };
        let approver = trash::verify(approval, ask, &facts).map_err(Error::TrashRefused)?;
        tracing::info!(%approver, "Trash change approved");
        Ok(())
    }

    /// Admit deleting `asked` for good, each with the copy its name designates now. An
    /// absent one has no data to lose, so an approval sent again passes over it.
    pub(super) async fn admit_volume_delete(
        &self,
        approval: Option<&Signed<VolumeDeleteApproval>>,
        asked: Vec<(DockerVolumeName, Designated<VolumeIncarnation>)>,
    ) -> Result<(), Error> {
        if let Scope::Full(_) = self.scope_now()? {
            return Ok(());
        }
        let approval = approval.ok_or(Error::VolumeDeleteRefused(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow,
        }))?;
        let mut volumes = Vec::with_capacity(asked.len());
        for (name, found) in asked {
            match found {
                Designated::Copy(incarnation) => volumes.push(VolumeCopyRef { name, incarnation }),
                Designated::Absent => {}
                Designated::Unreadable => {
                    return Err(Error::VolumeDeleteRefused(AuthorityRefusal::Mismatch {
                        field: MismatchField::DeletedVolumes,
                    }));
                }
            }
        }
        let clock = self.approval_clock().await?;
        let facts = VolumeDeleteFacts {
            trusted: &clock.trusted,
            cluster: clock.cluster,
            machine: self.record().id(),
            now: clock.now,
        };
        let approver = volume_delete::verify(approval, &volumes, &facts)
            .map_err(Error::VolumeDeleteRefused)?;
        tracing::info!(%approver, "Volume delete approved");
        Ok(())
    }

    /// Admit deleting Volume `name`. A copy the plugin serves needs no approval, since its
    /// data goes to the Trash: one that doesn't check out counts as none there, and the data
    /// waits for a person.
    pub(super) async fn admit_volume_removal(
        &self,
        name: &DockerVolumeName,
        approval: Option<&Signed<VolumeDeleteApproval>>,
    ) -> Result<Removal, Error> {
        let (found, admitted) = match self.docker()?.volumes().deletes(name).await? {
            None => return Ok(Removal::Waits),
            Some(Deletes::ForGood(found)) => {
                self.admit_volume_delete(approval, vec![(name.clone(), found)])
                    .await?;
                return Ok(Removal::ForGood);
            }
            Some(Deletes::ToTrash(found)) => {
                let asked = vec![(name.clone(), found.clone())];
                (found, self.admit_volume_delete(approval, asked).await)
            }
        };
        match (admitted, found) {
            (Ok(()), Designated::Copy(deleted)) => Ok(Removal::Signed(SignTrashRequest {
                deleted,
                signed_at: (approval.and_then(|approval| approval.open().ok()))
                    .map(|body| body.issued_at.as_millis() / 1000),
            })),
            (Ok(()), Designated::Absent | Designated::Unreadable) => Ok(Removal::Waits),
            (Err(Error::VolumeDeleteRefused(refusal)), _) => {
                if approval.is_some() {
                    tracing::warn!(%name, %refusal, "a Volume delete's approval doesn't check out, so its data waits in the Trash");
                }
                Ok(Removal::Waits)
            }
            (Err(error), _) => Err(error),
        }
    }

    /// Record a person's signature on the Trash entry a removal just made. An entry that
    /// can't take it waits for a person instead.
    pub(super) async fn trashed(&self, removal: Removal) -> VolumeRemoved {
        let signed = match removal {
            Removal::ForGood => return VolumeRemoved { waits: false },
            Removal::Waits => return VolumeRemoved { waits: true },
            Removal::Signed(signed) => signed,
        };
        let signed = self
            .plugin()
            .call::<Option<TrashId>>(crate::volume_copy::TRASH_SIGN_ROUTE, &signed)
            .await;
        if let Err(error) = &signed {
            tracing::warn!(%error, "couldn't record the approval on a Trash entry, so it waits");
        }
        VolumeRemoved {
            waits: !matches!(signed, Ok(Some(_))),
        }
    }

    async fn admit_trash_into(
        &self,
        approval: Option<&Signed<TrashIntoApproval>>,
        ask: TrashIntoAsk<'_>,
    ) -> Result<(), Error> {
        if let Scope::Full(_) = self.scope_now()? {
            return Ok(());
        }
        let approval = approval.ok_or(Error::TrashIntoRefused(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow,
        }))?;
        let clock = self.approval_clock().await?;
        let facts = TrashFacts {
            trusted: &clock.trusted,
            cluster: clock.cluster,
            machine: self.record().id(),
            now: clock.now,
        };
        let approver =
            trash::verify_into(approval, ask, &facts).map_err(Error::TrashIntoRefused)?;
        tracing::info!(%approver, "Trash restore into a new Volume approved");
        Ok(())
    }

    fn require_joined(&self) -> Result<(), Error> {
        if has_cluster_identity(&self.record().phase()) {
            Ok(())
        } else {
            Err(Error::NotParticipating)
        }
    }
}

/// How a Volume's removal was admitted.
pub(super) enum Removal {
    /// Docker destroys its data at once.
    ForGood,
    /// A person signed for deleting this copy.
    Signed(SignTrashRequest),
    /// No person did, so its data waits in the Trash.
    Waits,
}

impl SwitchGuard {
    async fn finish_verb<T, R>(
        self,
        verb: &'static str,
        route: &'static str,
        request: R,
    ) -> Result<T, Error>
    where
        T: serde::de::DeserializeOwned + Send + 'static,
        R: serde::Serialize + Send + Sync + 'static,
    {
        self.finish_detached(move |switch| async move {
            switch.volume_verb(verb, route, &request).await
        })
        .await
    }

    async fn finish_detached<T, F, Fut>(self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Self) -> Fut,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        tokio::spawn(work(self)).await?
    }
}

pub(super) enum Admitted {
    Seeded(Box<VolumeCopyView>),
    Backup(Box<SeedCopyRequest>, ployz_core::authority::StepDigest),
}

fn plugin_closes(verified: &CopyVerified, (read, now): (Timestamp, Timestamp)) -> Timestamp {
    let ahead = now.as_millis().saturating_sub(read.as_millis());
    Timestamp::from_millis(verified.closes.as_millis().saturating_sub(ahead))
        .unwrap_or(verified.closes)
}
