use std::{net::IpAddr, time::Duration};

use ployz_core::{
    ContainerWant, DockerVolumeName, EnsureContainerRequest, InspectVolumeCopyRequest, MachineId,
    ManagementAddress, MirrorAsk, MirrorVolumeRequest, RpcError, RunTarget, SlotId, SnapshotGuid,
    SwitchError, VOLUME_SEND_PORT, VolumeCopy, VolumeCopyView, VolumeOrigin,
    authority::{
        AuthorityRefusal, MirrorEnd, MirrorStopFacts, MirrorStopStep, Purpose, Signed, mirror_stop,
    },
    error_chain::inline,
    mirror::{Landing, MirrorCopying, VolumeMirror, VolumeMirrors, VolumeUsage},
};
use tokio_util::sync::CancellationToken;

use super::{Admit, Error, LocalMachine, Scope};
use crate::{
    volume_copy::{
        FenceRequest, MIRROR_HOLD_PREFIX as HOLD_PREFIX, MIRROR_HOLD_ROUTE, MIRROR_HOLDS_ROUTE,
        MIRROR_LAND_ROUTE, MIRROR_POINT_ROUTE, MIRROR_START_ROUTE, MIRROR_STOP_ROUTE, MirrorHold,
        MirrorHoldRequest, MirrorHoldsRequest, MirrorPointRequest, MirrorSeen, MirrorStartRequest,
        MirrorStarted, MirrorStopRequest, SNAPSHOT_TICK_ROUTE, SnapshotTickRequest, SnapshotTicked,
        VOLUME_FENCE_ROUTE, VOLUME_INSPECT_ROUTE, VOLUME_USAGE_ROUTE, VolumeUsageRequest,
    },
    volume_send::protocol::{MirrorAsk as Ask, mirror_url},
};

const ASK_TIMEOUT: Duration = Duration::from_secs(6);
const ASK_CONNECT: Duration = Duration::from_secs(3);

fn refused(message: String) -> Error {
    Error::StoragePreparation(SwitchError::Precondition.rpc_error(message))
}

impl crate::volume_send::Recipients for LocalMachine {
    type Error = Error;

    async fn admission(
        &self,
        peer: IpAddr,
    ) -> Result<Option<(MachineId, crate::volume_send::Removal)>, Self::Error> {
        let IpAddr::V6(address) = peer.to_canonical() else {
            return Ok(None);
        };
        let address = ManagementAddress(address);
        let Some(member) = self.record().mesh_member_at(&address) else {
            return Ok(None);
        };
        Ok(Some((
            member.id,
            Box::pin(crate::machine::RecordOwner::peer_disconnect(
                self.owner().watch(),
                move |r| r.mesh_member_at(&address).as_ref() != Some(&member),
            )),
        )))
    }
}

enum Pulled {
    Mirror(VolumeMirror),
    Gone,
}

static MIRRORING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn tag(slot: SlotId, to: &MachineId) -> String {
    format!("{HOLD_PREFIX}{slot}:{to}")
}

fn parse_tag(tag: &str) -> Option<(SlotId, MachineId)> {
    let (slot, to) = tag.strip_prefix(HOLD_PREFIX)?.split_once(':')?;
    Some((
        SlotId::try_from(slot.to_owned()).ok()?,
        MachineId::parse(to).ok()?,
    ))
}

enum Answer {
    Seen(MirrorSeen),
    Silent(String),
}

impl LocalMachine {
    async fn admit_mirror_stop(
        &self,
        approval: Option<&Signed<MirrorStopStep>>,
        end: MirrorEnd<'_>,
    ) -> Result<(), Error> {
        if let Scope::Full(_) = self.scope_now()? {
            return Ok(());
        }
        let approval = approval.ok_or(Error::MirrorStopRefused(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow,
        }))?;
        let clock = self.approval_clock().await?;
        let facts = MirrorStopFacts {
            trusted: &clock.trusted,
            cluster: clock.cluster,
            machine: self.record().id(),
            now: clock.now,
        };
        let approver =
            mirror_stop::verify(approval, end, &facts).map_err(Error::MirrorStopRefused)?;
        tracing::info!(%approver, "a mirror's removal approved");
        Ok(())
    }

    pub async fn mirror_volume(
        &self,
        request: MirrorVolumeRequest,
    ) -> Result<VolumeMirrors, Error> {
        let name = request.name;
        let end = match &request.ask {
            MirrorAsk::Stop { slot } => Some(MirrorEnd::Stop {
                volume: &name,
                slot: *slot,
            }),
            MirrorAsk::Forget { to, slot } => Some(MirrorEnd::Forget {
                volume: &name,
                to: *to,
                slot: *slot,
            }),
            MirrorAsk::Start { .. }
            | MirrorAsk::Pull { .. }
            | MirrorAsk::List
            | MirrorAsk::Fence { .. }
            | MirrorAsk::Land { .. } => None,
        };
        if let Some(end) = end {
            self.admit_mirror_stop(request.approval.as_ref(), end)
                .await?;
        }
        match request.ask {
            MirrorAsk::Start { home, request } => {
                let home = self.machine_address(&home)?;
                let started: MirrorStarted = self
                    .plugin
                    .call(
                        MIRROR_START_ROUTE,
                        &MirrorStartRequest {
                            name,
                            home,
                            request,
                        },
                    )
                    .await?;
                Ok(match started {
                    MirrorStarted::Slot { slot } => VolumeMirrors::Started { slot },
                    MirrorStarted::Stopped => VolumeMirrors::Stopped,
                })
            }
            MirrorAsk::Stop { slot } => {
                self.plugin
                    .call::<()>(MIRROR_STOP_ROUTE, &MirrorStopRequest { name, slot })
                    .await?;
                Ok(VolumeMirrors::Stopped)
            }
            MirrorAsk::Pull { to, slot } => {
                let _one = MIRRORING.lock().await;
                let Pulled::Mirror(mirror) = self.pull_mirror(&name, &to, slot).await? else {
                    return Err(refused(format!(
                        "{to} holds no Mirror of {name} under slot {slot}"
                    )));
                };
                Ok(VolumeMirrors::Mirrors {
                    mirrors: vec![mirror],
                    usage: None,
                    left: Vec::new(),
                })
            }
            MirrorAsk::Forget { to, slot } => {
                let _one = MIRRORING.lock().await;
                match self.ask_mirror(&to, &name, slot, None).await {
                    Answer::Seen(MirrorSeen::Gone) => {
                        self.hold_mirror(&name, slot, &to, Vec::new()).await?;
                    }
                    Answer::Seen(MirrorSeen::Here { .. }) => {
                        return Err(refused(format!(
                            "{to} still holds this Mirror of {name}; stop it there first"
                        )));
                    }
                    Answer::Silent(why) => {
                        return Err(refused(format!(
                            "{to} didn't say whether it still holds this Mirror of {name}, so its points stay held: {why}"
                        )));
                    }
                }
                let mirrors = self.mirrors(&name).await?;
                Ok(VolumeMirrors::Mirrors {
                    mirrors,
                    usage: None,
                    left: Vec::new(),
                })
            }
            MirrorAsk::List => {
                let mirrors = self.mirrors(&name).await?;
                let running = match self.docker() {
                    Ok(containers) => containers.volumes().running_beside(&name, None).await?,
                    Err(_) => None,
                };
                let usage: Option<VolumeUsage> = self
                    .plugin
                    .call(VOLUME_USAGE_ROUTE, &VolumeUsageRequest { name })
                    .await
                    .ok();
                Ok(VolumeMirrors::Mirrors {
                    mirrors,
                    usage: usage.map(|usage| VolumeUsage { running, ..usage }),
                    left: Vec::new(),
                })
            }
            MirrorAsk::Fence { to } => {
                self.fence_volume(name, to).await?;
                Ok(VolumeMirrors::Fenced)
            }
            MirrorAsk::Land {
                slot,
                into,
                origin,
                point,
                signed,
            } => {
                self.land_mirror(name, slot, into, origin, point, *signed)
                    .await?;
                Ok(VolumeMirrors::Landed)
            }
        }
    }

    async fn fence_volume(&self, name: DockerVolumeName, to: MachineId) -> Result<(), Error> {
        let switch = self.lock_switch().await?;
        if let Some(container) = switch
            .docker()?
            .volumes()
            .running_beside(&name, None)
            .await?
        {
            return Err(Error::StoragePreparation(SwitchError::Busy.rpc_error(
                format!("Volume {name} is still mounted by running Container {container}"),
            )));
        }
        switch
            .volume_verb::<()>(
                "FenceVolume",
                VOLUME_FENCE_ROUTE,
                &FenceRequest { name, to },
            )
            .await
    }

    async fn land_mirror(
        &self,
        source: DockerVolumeName,
        slot: SlotId,
        into: DockerVolumeName,
        origin: VolumeOrigin,
        point: SnapshotGuid,
        signed: EnsureContainerRequest,
    ) -> Result<(), Error> {
        self.admit_preview_arrival(&into).await?;
        let switch = self.lock_switch().await?;
        switch.admit_preview_arrival(&into).await?;
        let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &signed.want
        else {
            return Err(refused(
                "landing a Mirror carries the new Container it starts".to_owned(),
            ));
        };
        switch
            .admit_spec(
                &signed.want,
                signed.rule.as_deref(),
                &signed.versions,
                Admit::CheckWithoutPull,
            )
            .await?;
        let Some(new_birth) = new
            .resolved_spec
            .volume_graph()
            .mounted_volumes()
            .find(|volume| volume.source.docker_volume_name() == Some(&into))
            .and_then(|volume| volume.source.birth())
        else {
            return Err(refused(format!(
                "the signed Container spec does not mount Volume {into} with a birth"
            )));
        };
        let signed_origin = VolumeOrigin::of(new_birth)
            .map_err(|error| refused(format!("Volume {into} carries an invalid birth: {error}")))?;
        if signed_origin != origin {
            return Err(refused(format!(
                "landing origin {origin} does not match the signed Container spec's birth for Volume {into}"
            )));
        }

        let into_view: VolumeCopyView = switch
            .plugin
            .call(
                VOLUME_INSPECT_ROUTE,
                &InspectVolumeCopyRequest {
                    name: into.clone(),
                    prove: false,
                },
            )
            .await?;
        let expected_origin = if let Some(VolumeCopy::Root {
            origin: Some(landed_origin),
            newest: Some(newest),
            ..
        }) = into_view.copy
            && landed_origin == origin
            && newest.guid == point
        {
            None
        } else {
            let mirror_view: VolumeCopyView = switch
                .plugin
                .call(
                    VOLUME_INSPECT_ROUTE,
                    &InspectVolumeCopyRequest {
                        name: source.clone(),
                        prove: false,
                    },
                )
                .await?;
            let Some(VolumeCopy::Slot {
                slot: actual_slot,
                origin: Some(slot_origin),
                ..
            }) = mirror_view.copy
            else {
                return Err(refused(format!(
                    "this Server holds no Mirror of {source} carrying a born origin to land as {into}"
                )));
            };
            if actual_slot != slot {
                return Err(refused(format!(
                    "this Server holds Mirror slot {actual_slot} of {source}, not {slot}"
                )));
            }
            if !new_birth.continues(&slot_origin) {
                return Err(refused(format!(
                    "the signed Container spec for {into} was not approved to continue data from {source} (origin {slot_origin})"
                )));
            }
            Some(slot_origin)
        };

        switch.open_preview_arrival(&into).await?;
        switch
            .volume_verb::<()>(
                "LandMirror",
                MIRROR_LAND_ROUTE,
                &Landing {
                    source,
                    slot,
                    into,
                    origin,
                    point,
                    expected_origin,
                },
            )
            .await
    }

    pub async fn snapshot_volume(
        &self,
        request: ployz_core::mirror::SnapshotVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeSnapshotTaken, Error> {
        use ployz_decide::snapshots;
        let named = match &request.ask {
            ployz_core::mirror::SnapshotAsk::Manual { request } => {
                snapshots::name(snapshots::Kind::Manual, request)
            }
            ployz_core::mirror::SnapshotAsk::Asked {
                deployment,
                service,
            } => snapshots::name(snapshots::Kind::Asked, &format!("{deployment}-{service}")),
        };
        let snapshot =
            named.ok_or_else(|| refused("that snapshot name isn't one Ployz gives".to_owned()))?;
        let taken: crate::volume_copy::TakenSnapshot = self
            .plugin
            .call(
                crate::volume_copy::SNAPSHOT_TAKE_ROUTE,
                &crate::volume_copy::SnapshotTakeRequest {
                    name: request.name.clone(),
                    snapshot: Some(snapshot.clone()),
                    keep: Vec::new(),
                },
            )
            .await?;
        let guid = taken.taken.ok_or_else(|| {
            refused(format!(
                "this Server's Pool is over 95% full, so it took no snapshot of {}",
                request.name
            ))
        })?;
        Ok(ployz_core::mirror::VolumeSnapshotTaken { snapshot, guid })
    }

    /// The snapshots of `request.name` a person can roll back or restore from, newest first.
    pub async fn list_snapshots(
        &self,
        request: ployz_core::mirror::ListSnapshotsRequest,
    ) -> Result<ployz_core::mirror::VolumeSnapshots, Error> {
        Ok(self
            .plugin
            .call(crate::volume_copy::SNAPSHOT_LIST_ROUTE, &request)
            .await?)
    }

    /// Once an hour until `shutdown`, take hourly snapshots, prune per pool room, and run
    /// scheduled backups.
    pub async fn snapshot_hourly(self, shutdown: CancellationToken) {
        self.resume_backup_restores().await;
        let mut ticks = tokio::time::interval(std::time::Duration::from_secs(3600));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticks.tick() => {}
            }
            self.keep_births().await;
            let hour = chrono::Utc::now().format("%Y%m%d%H").to_string();
            let mut ticked = self.snapshot_tick(&hour).await;
            for _ in 0..3 {
                let Ok(SnapshotTicked {
                    sending: Some(volume),
                    pruned,
                    ..
                }) = &ticked
                else {
                    break;
                };
                if !crate::volume_send::stop(volume) {
                    break;
                }
                tracing::info!(%volume, ?pruned, "stopped a Mirror's copy to make room in a full Pool");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                ticked = self.snapshot_tick(&hour).await;
            }
            match ticked {
                Ok(ticked) => {
                    for volume in &ticked.nearly_full {
                        tracing::warn!(%volume, "a Volume's data is past 90% of its size limit");
                    }
                    if !ticked.taken.is_empty() || !ticked.pruned.is_empty() {
                        tracing::info!(taken = ?ticked.taken, pruned = ?ticked.pruned, "the Volume loop's hour");
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %ployz_core::error_chain::inline(&error), "the Volume loop's hour failed");
                }
            }
            if let Err(error) = self.back_up_hourly().await {
                tracing::warn!(error = %ployz_core::error_chain::inline(&error), "the Volume loop's backups failed");
            }
        }
    }

    /// Keep where the data of each Volume in use here began, for one mounted before this
    /// Machine could.
    async fn keep_births(&self) {
        let Ok(containers) = self.docker() else {
            return;
        };
        let running = match containers
            .lifecycle()
            .list_managed(&self.record().id())
            .await
        {
            Ok(running) => running,
            Err(error) => {
                tracing::warn!(error = %ployz_core::error_chain::inline(&error), "could not read which Volumes are in use");
                return;
            }
        };
        let mounted: std::collections::HashMap<_, _> = (running.iter())
            .flat_map(|container| {
                (container.resolved_spec.volume_graph()).mounted_provisioned_volumes()
            })
            .filter_map(|volume| {
                Some((volume.source.docker_volume_name()?, volume.source.birth()?))
            })
            .collect();
        for (name, birth) in mounted {
            crate::docker::keep_birth(&self.plugin, name, birth).await;
        }
    }

    async fn snapshot_tick(&self, hour: &str) -> Result<SnapshotTicked, Error> {
        let request = SnapshotTickRequest {
            hour: hour.to_owned(),
            keep: Vec::new(),
        };
        Ok(self.plugin.call(SNAPSHOT_TICK_ROUTE, &request).await?)
    }

    /// Every 15 minutes until `shutdown`, a pull for each Mirror this Server holds points
    /// for, starting at once so a pull a restart cut short goes on.
    pub async fn mirror_pulls(self, shutdown: CancellationToken) {
        let mut ticks = tokio::time::interval(ployz_core::mirror::MIRROR_PULL_EVERY);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticks.tick() => {}
            }
            let _one = MIRRORING.lock().await;
            let holds = match self.mirror_holds(None).await {
                Ok(holds) => holds,
                Err(error) => {
                    tracing::warn!(error = %inline(&error), "the Mirror loop couldn't read its holds");
                    continue;
                }
            };
            for hold in holds {
                let Some((slot, to)) = parse_tag(&hold.tag) else {
                    continue;
                };
                match self.pull_mirror(&hold.name, &to, slot).await {
                    Ok(Pulled::Mirror(mirror)) => {
                        if let Some(failure) = &mirror.failure {
                            tracing::warn!(volume = %hold.name, %to, %failure, "a Mirror is lagging");
                        }
                        if let Some(why) = &mirror.silent {
                            tracing::warn!(volume = %hold.name, %to, %why, "a Mirror's Server didn't answer");
                        }
                    }
                    Ok(Pulled::Gone) => {
                        tracing::info!(volume = %hold.name, %to, %slot, "let go of a stopped Mirror's points");
                    }
                    Err(error) => {
                        tracing::warn!(volume = %hold.name, %to, error = %inline(&error), "a Mirror pull failed");
                    }
                }
            }
        }
    }

    async fn pull_mirror(
        &self,
        name: &DockerVolumeName,
        to: &MachineId,
        slot: SlotId,
    ) -> Result<Pulled, Error> {
        let landed = match self.ask_mirror(to, name, slot, None).await {
            Answer::Silent(why) => return Ok(Pulled::Mirror(silent(to, slot, why))),
            Answer::Seen(MirrorSeen::Gone) => {
                self.hold_mirror(name, slot, to, Vec::new()).await?;
                return Ok(Pulled::Gone);
            }
            Answer::Seen(MirrorSeen::Here { newest, .. }) => newest,
        };
        let tag = tag(slot, to);
        let held = self
            .mirror_holds(Some(name))
            .await?
            .into_iter()
            .find(|hold| hold.tag == tag)
            .map(|hold| hold.snapshots)
            .unwrap_or_default();
        let pending = held.into_iter().next().filter(|newest| match &landed {
            Some(landed) => {
                newest.guid != landed.guid
                    && newest.created_unix_seconds >= landed.created_unix_seconds
            }
            None => true,
        });
        let upto = match pending {
            Some(pending) => pending,
            None => {
                self.plugin
                    .call(
                        MIRROR_POINT_ROUTE,
                        &MirrorPointRequest {
                            name: name.clone(),
                            tag: tag.clone(),
                        },
                    )
                    .await?
            }
        };
        let seen = if landed
            .as_ref()
            .is_some_and(|landed| landed.guid == upto.guid)
        {
            self.ask_mirror(to, name, slot, None).await
        } else {
            self.ask_mirror(to, name, slot, Some(upto.name.clone()))
                .await
        };
        let (newest, pulling, failure, size_bytes) = match seen {
            Answer::Silent(why) => return Ok(Pulled::Mirror(silent(to, slot, why))),
            Answer::Seen(MirrorSeen::Gone) => {
                self.hold_mirror(name, slot, to, Vec::new()).await?;
                return Ok(Pulled::Gone);
            }
            Answer::Seen(MirrorSeen::Here {
                newest,
                pulling,
                failure,
                size_bytes,
            }) => (newest, pulling, failure, size_bytes),
        };
        let mut keep = vec![upto.clone()];
        if let Some(newest) = &newest
            && newest.guid != upto.guid
        {
            keep.push(newest.clone());
        }
        self.hold_mirror(name, slot, to, keep).await?;
        let copying = match pulling {
            Some(_) => self.copying(name, to),
            None => None,
        };
        Ok(Pulled::Mirror(VolumeMirror {
            to: *to,
            slot,
            newest,
            copying,
            pulling,
            failure,
            silent: None,
            size_bytes,
        }))
    }

    async fn mirrors(&self, name: &DockerVolumeName) -> Result<Vec<VolumeMirror>, Error> {
        let holds: Vec<(SlotId, MachineId)> = self
            .mirror_holds(Some(name))
            .await?
            .into_iter()
            .filter_map(|hold| parse_tag(&hold.tag))
            .collect();
        let asks = holds
            .into_iter()
            .map(|(slot, to)| self.mirror_seen(name, slot, to));
        Ok(futures_util::future::join_all(asks)
            .await
            .into_iter()
            .flatten()
            .collect())
    }

    async fn mirror_seen(
        &self,
        name: &DockerVolumeName,
        slot: SlotId,
        to: MachineId,
    ) -> Option<VolumeMirror> {
        let answer = self.ask_mirror(&to, name, slot, None).await;
        let mut seen = listed(answer, to, slot)?;
        if seen.pulling.is_some() {
            seen.copying = self.copying(name, &to);
        }
        Some(seen)
    }

    fn copying(&self, name: &DockerVolumeName, to: &MachineId) -> Option<MirrorCopying> {
        let address = self.machine_address(to).ok()?;
        crate::volume_send::sending(name, IpAddr::V6(address.0)).map(|sending| MirrorCopying {
            sent: sending.sent,
            total: sending.total,
        })
    }

    async fn mirror_holds(
        &self,
        name: Option<&DockerVolumeName>,
    ) -> Result<Vec<MirrorHold>, Error> {
        Ok(self
            .plugin
            .call(
                MIRROR_HOLDS_ROUTE,
                &MirrorHoldsRequest {
                    name: name.cloned(),
                },
            )
            .await?)
    }

    async fn hold_mirror(
        &self,
        name: &DockerVolumeName,
        slot: SlotId,
        to: &MachineId,
        keep: Vec<ployz_core::Snapshot>,
    ) -> Result<(), Error> {
        Ok(self
            .plugin
            .call::<()>(
                MIRROR_HOLD_ROUTE,
                &MirrorHoldRequest {
                    name: name.clone(),
                    tag: tag(slot, to),
                    keep,
                },
            )
            .await?)
    }

    async fn ask_mirror(
        &self,
        to: &MachineId,
        name: &DockerVolumeName,
        slot: SlotId,
        upto: Option<ployz_core::SnapshotName>,
    ) -> Answer {
        let address = match self.machine_address(to) {
            Ok(address) => address,
            Err(error) => return Answer::Silent(inline(&error)),
        };
        let asked = async {
            ask_client()?
                .post(mirror_url(address, VOLUME_SEND_PORT))
                .json(&Ask {
                    name: name.clone(),
                    slot,
                    upto,
                })
                .send()
                .await?
                .error_for_status()?
                .json::<Result<MirrorSeen, RpcError>>()
                .await
        };
        let id = *to;
        let disconnected =
            crate::machine::RecordOwner::peer_disconnect(self.owner().watch(), move |record| {
                record.member_at(&address).is_none_or(|peer| peer.id != id)
            });
        let result = tokio::select! {
            biased;
            _ = disconnected => return Answer::Silent(format!("lost the assignment for Server {id}")),
            result = asked => result,
        };
        match result {
            Ok(Ok(seen)) => Answer::Seen(seen),
            Ok(Err(refusal)) => Answer::Silent(refusal.message),
            Err(error) => Answer::Silent(inline(&error)),
        }
    }

    fn machine_address(&self, id: &MachineId) -> Result<ManagementAddress, Error> {
        let record = self.record();
        record
            .assignments()
            .iter()
            .find(|machine| machine.id == *id)
            .map(ployz_core::Machine::management_address)
            .filter(|address| record.member_at(address).is_some())
            .ok_or_else(|| refused(format!("no active assignment for Server {id}")))
    }
}

fn ask_client() -> reqwest::Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let built = ployz_core::http_client_builder()
        .connect_timeout(ASK_CONNECT)
        .timeout(ASK_TIMEOUT)
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

fn listed(answer: Answer, to: MachineId, slot: SlotId) -> Option<VolumeMirror> {
    match answer {
        Answer::Silent(why) => Some(silent(&to, slot, why)),
        Answer::Seen(MirrorSeen::Gone) => None,
        Answer::Seen(MirrorSeen::Here {
            newest,
            pulling,
            failure,
            size_bytes,
        }) => Some(VolumeMirror {
            to,
            slot,
            newest,
            copying: None,
            pulling,
            failure,
            silent: None,
            size_bytes,
        }),
    }
}

fn silent(to: &MachineId, slot: SlotId, why: String) -> VolumeMirror {
    VolumeMirror {
        to: *to,
        slot,
        newest: None,
        copying: None,
        pulling: None,
        failure: None,
        silent: Some(why),
        size_bytes: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn forgotten_receiver_loses_its_address_even_in_a_frozen_view() {
        use crate::{
            machine::{
                LocalMachineStore, RecordOwner,
                test_support::{ApprovingCluster, founder},
            },
            owners::{MachineView, ViewedMachines},
            volume_send::Recipients,
        };
        use ployz_core::{ForgetRequest, Forgotten};

        let dir = tempfile::tempdir().unwrap();
        let mut store = founder(dir.path(), "a");
        let remote = LocalMachineStore::open(dir.path().join("b")).unwrap();
        let mut cluster = ApprovingCluster::new(1);
        cluster.admitting = store.record().machine().unwrap().clone();
        store.approve_device(cluster.device()).unwrap();
        let local = LocalMachine::new(RecordOwner::spawn(store).unwrap());
        cluster.sealing_key = local.held_sealing_key(local.record().phase()).unwrap();
        let approval = Signed::sign(&cluster.approval(remote.record()), &cluster.signer).unwrap();
        local.publish_member(&approval).await.unwrap();
        let view = ViewedMachines::new(local.record().assignments().to_vec(), Vec::new());
        let local = local.with_machine_view(Some(MachineView::fixed(view)));
        let peer = cluster.assigned(remote.record());
        let id = peer.id;
        let address = peer.management_address();
        assert_eq!(local.machine_at(&address), Some(id));
        assert_eq!(local.machine_address(&id).unwrap(), address);
        let (admitted, mut removed) = local
            .admission(IpAddr::V6(address.0))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(admitted, id);
        let forget = |machine_id| {
            local.forget(ForgetRequest {
                machine_id,
                approval: None,
            })
        };
        assert_eq!(
            forget(MachineId::random()).await.unwrap(),
            Forgotten::Forgotten
        );
        assert_eq!(local.machine_address(&id).unwrap(), address);
        assert!(futures_util::poll!(&mut removed).is_pending());
        assert_eq!(forget(id).await.unwrap(), Forgotten::Forgotten);
        assert!(local.record().removes_member(id, None));
        assert!(
            local
                .record()
                .removes_member(MachineId::random(), Some(peer.public_key))
        );
        assert!(
            local
                .admission(IpAddr::V6(address.0))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(local.machine_at(&address), None);
        assert!(local.machine_address(&id).is_err());
        local.owner().close().await.unwrap();
        assert_eq!(removed.await, std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_hold_tag_names_its_slot_and_server_and_reads_back() {
        let to = MachineId::parse("0123456789abcdef0123456789abcdef").unwrap();
        let slot = SlotId::new(42);
        assert_eq!(parse_tag(&tag(slot, &to)), Some((slot, to)));
        assert_eq!(parse_tag("ployz-backup:42:x"), None);
    }

    /// Fixed-invariant proof for D3: an Operator landing a Mirror dataset onto `<pool>/ployz/<new>`
    /// MUST be refused before touching ZFS when either:
    ///   (a) the EnsureContainerRequest is unsigned (no trusted Device signature), or
    ///   (b) the signed spec's VolumeBirth does NOT continue the Mirror dataset's `ployz:origin`.
    /// When BOTH hold (trusted signature + `new_birth.continues(&slot_origin)`), landing proceeds
    /// and passes `expected_origin = Some(slot_origin)` to the plugin's atomic rename route.
    #[tokio::test]
    async fn operator_landing_requires_signed_spec_and_continuing_birth() {
        use crate::storage::test_support::FakePlugin;
        use ployz_core::{
            BirthNonce, ContainerWant, EnsureContainerRequest, Namespace, RequestedServiceSpec,
            ResolvedServiceSpec, ResolvedUpdateConfig, ServiceId, VolumeBirth, VolumeOrigin,
            authority::{PayloadDigest, ServiceVersion, Signed, Signer, SignerKey, Timestamp},
        };
        use serde_json::json;

        const IMAGE: &str = "ployz-build/pg@sha256:4444444444444444444444444444444444444444444444444444444444444444";

        let fixture = super::super::rule_grant::tests::fixture().await;
        let dir = tempfile::tempdir().unwrap();
        let fake = FakePlugin::default();
        let (plugin, _server) = fake.serve(dir.path());
        let operator = fixture
            .machine
            .clone()
            .with_plugin(plugin)
            .at(super::super::Call::daemon_for_operator());

        let ns = Namespace::parse("app").unwrap();
        let source_name = DockerVolumeName::parse("app_pg-old").unwrap();
        let into_name = DockerVolumeName::parse("app_pg-new").unwrap();
        let slot = SlotId::new(7);
        let point = ployz_core::SnapshotGuid::new(9001);

        let old_birth = VolumeBirth {
            namespace: ns.clone(),
            name: "pg-old".to_owned(),
            made_at: Timestamp::from_millis(1_762_178_640_000).unwrap(),
            nonce: BirthNonce::from_bytes([0x11; 16]),
            adopts: None,
            first_on: None,
            restored: false,
        };
        let slot_origin = VolumeOrigin::of(&old_birth).unwrap();

        // Continuing birth (approved move from `slot_origin`) vs fresh unrelated birth.
        let continuing_birth = VolumeBirth {
            namespace: ns.clone(),
            name: "pg-new".to_owned(),
            made_at: Timestamp::from_millis(1_762_178_650_000).unwrap(),
            nonce: VolumeBirth::moved_nonce(&slot_origin),
            adopts: None,
            first_on: None,
            restored: false,
        };
        let fresh_birth = VolumeBirth {
            namespace: ns.clone(),
            name: "pg-new".to_owned(),
            made_at: Timestamp::from_millis(1_762_178_650_000).unwrap(),
            nonce: BirthNonce::from_bytes([0x33; 16]),
            adopts: None,
            first_on: None,
            restored: false,
        };

        let make_spec = |birth: &VolumeBirth| -> (RequestedServiceSpec, ResolvedServiceSpec) {
            let req: RequestedServiceSpec = serde_json::from_value(json!({
                "name": "pg",
                "mode": {"mode": "replicated", "replicas": 1},
                "container": {"image": IMAGE, "pull_policy": "missing"},
                "volumes": [{
                    "reference": "pgdata",
                    "source": {
                        "kind": "provisioned",
                        "name": "pg-new",
                        "maximum_bytes": 1_073_741_824_u64,
                        "birth": birth,
                    }
                }],
                "mounts": [{"volume": "pgdata", "target": "/var/lib/postgresql/data"}],
            }))
            .unwrap();
            let mut scoped = req.clone();
            scoped.mount_graph = scoped.mount_graph.scope_to_namespace(&ns).unwrap();
            let resolved = scoped
                .to_resolved(
                    ServiceId::parse("c".repeat(32)).unwrap(),
                    ResolvedUpdateConfig::default(),
                )
                .unwrap();
            (req, resolved)
        };

        let make_want = |spec: &ResolvedServiceSpec| -> ContainerWant {
            serde_json::from_value(json!({
                "state": "running",
                "rotation": "pending",
                "container": {
                    "new": {
                        "slot": {
                            "namespace": "app",
                            "service": "pg",
                            "kind": "service_container",
                            "creation_key": "1",
                        },
                        "resolved_spec": spec,
                        "gen": 1,
                    }
                }
            }))
            .unwrap()
        };

        let sign_version =
            |req: &RequestedServiceSpec, signer: &Signer| -> Signed<ServiceVersion> {
                let body = ServiceVersion {
                    forget_older: false,
                    parent: None,
                    from: None,
                    cluster: fixture.cluster,
                    digest: PayloadDigest::of(req, &ns).unwrap(),
                    namespace: ns.clone(),
                    service: req.name.clone(),
                    signed_at: Timestamp::now(),
                    signer: SignerKey::Device(signer.public().into()),
                    proposal: None,
                };
                Signed::sign(&body, signer).unwrap()
            };

        // Plugin reports the Mirror slot holds `slot_origin`.
        fake.reply(
            VOLUME_INSPECT_ROUTE,
            json!({
                "Ok": {
                    "copy": {
                        "kind": "slot",
                        "slot": "7",
                        "readonly": true,
                        "newest": {
                            "name": "w-0-1",
                            "guid": "9001",
                            "created_unix_seconds": 1
                        },
                        "origin": slot_origin,
                    }
                }
            }),
        );
        fake.reply(MIRROR_LAND_ROUTE, json!({"Ok": null}));

        // (a) Unsigned Operator landing (even with a continuing birth) MUST be refused.
        let (cont_req, cont_spec) = make_spec(&continuing_birth);
        let cont_origin = VolumeOrigin::of(&continuing_birth).unwrap();
        let unsigned_err = operator
            .mirror_volume(MirrorVolumeRequest {
                deploy_lease: None,
                name: source_name.clone(),
                ask: MirrorAsk::Land {
                    slot,
                    into: into_name.clone(),
                    origin: cont_origin,
                    point,
                    signed: Box::new(EnsureContainerRequest {
                        deploy_lease: None,
                        want: make_want(&cont_spec),
                        rule: None,
                        versions: Vec::new(),
                    }),
                },
                approval: None,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(unsigned_err, Error::DeployRefused(_)),
            "expected DeployRefused for unsigned landing, got {unsigned_err:?}"
        );
        assert!(
            !fake.routes_called().iter().any(|r| r == MIRROR_LAND_ROUTE),
            "unsigned landing must never call MIRROR_LAND_ROUTE"
        );

        // (b) Signed Operator landing whose birth does NOT continue `slot_origin` MUST be refused.
        let (fresh_req, fresh_spec) = make_spec(&fresh_birth);
        let fresh_origin = VolumeOrigin::of(&fresh_birth).unwrap();
        let fresh_ver = sign_version(&fresh_req, &fixture.signer);
        let non_continuing_err = operator
            .mirror_volume(MirrorVolumeRequest {
                deploy_lease: None,
                name: source_name.clone(),
                ask: MirrorAsk::Land {
                    slot,
                    into: into_name.clone(),
                    origin: fresh_origin,
                    point,
                    signed: Box::new(EnsureContainerRequest {
                        deploy_lease: None,
                        want: make_want(&fresh_spec),
                        rule: None,
                        versions: vec![fresh_ver],
                    }),
                },
                approval: None,
            })
            .await
            .unwrap_err();
        assert!(
            non_continuing_err
                .to_string()
                .contains("was not approved to continue data"),
            "expected continuation refusal, got {non_continuing_err:?}"
        );
        assert!(
            !fake.routes_called().iter().any(|r| r == MIRROR_LAND_ROUTE),
            "non-continuing birth must never call MIRROR_LAND_ROUTE"
        );

        // (c) Signed Operator landing with `new_birth.continues(&slot_origin)` SUCCEEDS and
        // forwards `expected_origin = Some(slot_origin)` to MIRROR_LAND_ROUTE.
        let cont_ver = sign_version(&cont_req, &fixture.signer);
        let landed = operator
            .mirror_volume(MirrorVolumeRequest {
                deploy_lease: None,
                name: source_name.clone(),
                ask: MirrorAsk::Land {
                    slot,
                    into: into_name.clone(),
                    origin: cont_origin,
                    point,
                    signed: Box::new(EnsureContainerRequest {
                        deploy_lease: None,
                        want: make_want(&cont_spec),
                        rule: None,
                        versions: vec![cont_ver],
                    }),
                },
                approval: None,
            })
            .await
            .unwrap();
        assert_eq!(landed, VolumeMirrors::Landed);
        let land_calls: Vec<_> = fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(route, _)| route == MIRROR_LAND_ROUTE)
            .cloned()
            .collect();
        assert_eq!(land_calls.len(), 1);
        assert_eq!(
            land_calls.first().unwrap().1.get("expected_origin"),
            Some(&json!(slot_origin))
        );
    }
}
