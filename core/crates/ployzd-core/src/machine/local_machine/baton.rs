use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use futures_util::StreamExt as _;
use ployz_core::{
    BirthNonce, ContainerId, DeploymentLogId, MachineId, SnapshotGuid, VolumeOrigin,
    authority::Timestamp,
    baton::{
        Fresh, Held, KeptBaton, MachineIds, Mount, Pass, Passing, Proof, Record, ServiceBirth, To,
    },
    error_chain::inline,
};
use ployz_decide::{
    baton::{
        Begin, MarkAnswer, PassedOverMark, PeersSay, Start, StartRefused, Starter, Steps, Take,
        admit_start, begin_pass, end_pass, failed_steps, kept_point, mark_answer, mark_holds,
        point_written_before_start, restart_after, take,
    },
    snapshots,
};
use tokio_util::sync::CancellationToken;

use super::{Error, LocalMachine};

mod hand;
mod held_back;
mod retire;
use crate::docker::{
    ContainerRuntime, Lifecycle,
    baton_gate::{BatonEvent, Governed, named_volumes, naming},
};

static RECORDS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const BACKOFF_RESET_AFTER: Duration = Duration::from_secs(10);
const REFUSED_RETRY: Duration = Duration::from_secs(30);

type Kept = (ServiceBirth, Record<MachineIds>);

enum Restart {
    Done,
    Skipped,
}

pub(super) fn refused(message: String) -> Error {
    Error::Docker(crate::docker::Error::BatonRefused(message))
}

fn person_run() -> DeploymentLogId {
    DeploymentLogId::parse(format!("here-{:016x}", fastrand::u64(..)))
        .expect("a hex run id is valid")
}

fn start_refusal(governed: &Governed, refusal: &StartRefused<MachineIds>) -> String {
    let service = &governed.service;
    match refusal {
        StartRefused::NotHeld => {
            format!("this Server doesn't hold the data Volumes of {service} right now")
        }
        StartRefused::Volumes => format!(
            "{service} mounts other data Volumes than the ones it ran with here; changing a stateful Service's Volumes isn't supported yet"
        ),
        StartRefused::Number { .. } | StartRefused::Owner { .. } => {
            format!("another deploy of {service} took over its data Volumes; deploy again")
        }
        StartRefused::Point { .. } => format!(
            "{service}'s data changed since it last stopped here; it stays stopped until you deploy it again"
        ),
        StartRefused::Unnamed => format!(
            "{} isn't the copy of {service} this Server runs",
            governed.container
        ),
        StartRefused::Beside { running } => {
            format!("{running} still runs on the data Volumes of {service}; stop it first")
        }
        StartRefused::Service { moved } => format!(
            "{service} doesn't start on these Volumes: they came from another Server with {moved}'s data. A rename and a move go in separate deploys."
        ),
    }
}

impl LocalMachine {
    /// Before `id` starts for `run`, or a person without one: when a Baton record here
    /// names its Volumes, hands the Baton to `run` when another run holds it, then
    /// admits the start and writes the record that names it. The first start a run makes
    /// of a Container the Baton may govern takes the genesis. Beside a running holder it
    /// decides nothing: Docker's start refuses that start, naming the holder.
    ///
    /// # Errors
    /// [`crate::docker::Error::BatonRefused`] naming why the start may not happen, and the
    /// error of a read or write that failed.
    pub(super) async fn admit_baton(
        &self,
        containers: &ContainerRuntime,
        id: &ContainerId,
        run: Option<&DeploymentLogId>,
    ) -> Result<(), Error> {
        let lifecycle = containers.lifecycle();
        let Some(governed) = lifecycle.governed(id).await? else {
            return Ok(());
        };
        if !lifecycle
            .active_on(&governed.names(), Some(id))
            .await?
            .is_empty()
        {
            return Ok(());
        }
        let membership = self.inventory_record()?;
        let (checked, cleared) = self.passed_over_gate(containers, &governed).await?;
        let _records = RECORDS.lock().await;
        let batons = lifecycle.batons().await?;
        self.check_inventory_record(&membership)?;
        if naming(&batons, &governed.origins()) != checked.as_ref() {
            return Err(Error::Unavailable(
                "the Baton changed during start admission",
            ));
        }
        let run = run.cloned().unwrap_or_else(person_run);
        let (birth, mut record) = match naming(&batons, &governed.origins()) {
            Some(KeptBaton { birth, record }) => {
                for mark in &cleared {
                    lifecycle.clear_passed_over(birth, mark).await?;
                }
                if lifecycle
                    .passed_over(birth)
                    .await?
                    .iter()
                    .any(|mark| mark_holds(Some(mark), Some(record)))
                {
                    return Err(refused(format!(
                        "{} failed over to another Server while this deploy was starting, so it doesn't start here. Deploy again to check where it runs now.",
                        governed.service
                    )));
                }
                (birth.clone(), record.clone())
            }
            None if governed.may_begin => self.genesis(containers, &governed, &run).await?,
            None => return Ok(()),
        };
        let held_before = record.held().map(|held| held.volumes.clone());
        if let Some(held) = record.held() {
            let held_volumes: HashSet<VolumeOrigin> =
                held.volumes.iter().map(|mount| mount.volume).collect();
            let mounted: HashSet<VolumeOrigin> = governed.origins().into_iter().collect();
            if held_volumes != mounted {
                record = self
                    .swap_volumes(containers, &governed, (&birth, held.clone()), &run)
                    .await?;
            } else if held.owner != run
                || point_written_before_start(held, &self.written_points(&governed, held).await?)
            {
                record = self
                    .pass_itself(containers, &governed, (&birth, held.clone()), &run)
                    .await?;
            }
        }
        let Some(held) = record.held() else {
            return Err(refused(start_refusal(&governed, &StartRefused::NotHeld)));
        };
        let mut volumes = Vec::new();
        for (origin, name) in &governed.volumes {
            let checked = held.started.is_empty()
                && held
                    .volumes
                    .iter()
                    .any(|mount| mount.volume == *origin && mount.point.is_some());
            let newest = if checked {
                let keep = held
                    .volumes
                    .iter()
                    .filter_map(|mount| mount.point)
                    .collect();
                self.take_and_prune(name, None, keep).await?.newest
            } else {
                None
            };
            volumes.push((*origin, newest));
        }
        let start = Start {
            service: governed.service.clone(),
            by: Starter::Run {
                number: held.number,
                run,
            },
            container: *id,
            kind: governed.kind,
            volumes,
            beside: None,
        };
        let admitted = admit_start(Some(&record), &start).map_err(|refusal| {
            tracing::warn!(container = %id, ?refusal, "the Baton refused a start");
            refused(start_refusal(&governed, &refusal))
        })?;
        lifecycle
            .keep_baton(&birth, &Record::Held(admitted))
            .await?;
        for name in settled(
            held_before.as_deref().unwrap_or_default(),
            &governed.volumes,
        ) {
            let answer: Result<bool, _> = self
                .plugin
                .call(
                    crate::volume_copy::ARRIVED_ROUTE,
                    &crate::volume_copy::ArrivedRequest {
                        name: name.clone(),
                        settle: true,
                    },
                )
                .await;
            if let Err(error) = answer {
                tracing::warn!(volume = %name, ?error, "a started Volume still reads as arrived");
            }
        }
        Ok(())
    }

    async fn mark_passed_over(
        &self,
        birth: &ServiceBirth,
        mark: &PassedOverMark<MachineIds>,
    ) -> Result<(), Error> {
        let lifecycle = self.docker()?.lifecycle();
        let _records = RECORDS.lock().await;
        lifecycle
            .mark_passed_over(birth, mark)
            .await
            .map_err(Error::from)
    }

    async fn passed_over_gate(
        &self,
        containers: &ContainerRuntime,
        governed: &Governed,
    ) -> Result<(Option<KeptBaton>, Vec<PassedOverMark<MachineIds>>), Error> {
        let lifecycle = containers.lifecycle();
        let named = {
            let _records = RECORDS.lock().await;
            naming(&lifecycle.batons().await?, &governed.origins()).cloned()
        };
        let Some(KeptBaton { birth, record }) = named.as_ref() else {
            if governed.may_begin {
                let membership = self.inventory_record()?;
                if lifecycle
                    .admitted_by(&governed.container)
                    .await?
                    .is_none_or(|by| by.admission() != ployz_core::Admission::Signed)
                {
                    return Err(Error::Unavailable("Baton genesis requires signed creation"));
                }
                let spec = lifecycle
                    .kept_spec(&governed.container)
                    .await?
                    .ok_or(Error::Unavailable("missing spec for Baton genesis"))?;
                for (origin, name) in &governed.volumes {
                    let volume = spec
                        .volume_graph()
                        .mounted_provisioned_volumes()
                        .find(|volume| {
                            volume.source.docker_volume_name() == Some(name)
                                && !spec.container.shared_writes.contains(&volume.reference)
                        })
                        .ok_or(Error::Unavailable(
                            "missing exclusive mount for Baton genesis",
                        ))?;
                    let birth = volume
                        .source
                        .birth()
                        .ok_or(Error::Unavailable("missing Volume birth for Baton genesis"))?;
                    if VolumeOrigin::of(birth).ok().as_ref() != Some(origin)
                        || !matches!(self.local_copy(name).await?, Some(ployz_core::VolumeCopy::Root {
                            origin: Some(held), readonly: false, ..
                        }) if held == *origin)
                    {
                        return Err(Error::Unavailable(
                            "cannot prove a first writer for this Volume",
                        ));
                    }
                    if !ployz_decide::volume_admit::first_writer(
                        ployz_decide::volume_admit::FirstWriter::of(birth),
                        membership.id(),
                        ployz_decide::volume_admit::InitialRoot::Matching,
                        lifecycle.forgot_here(volume).await?,
                    ) {
                        return Err(Error::Unavailable(
                            "this Server is not the Volume's first writer",
                        ));
                    }
                    if !self.peer_copies(name).await?.is_empty() {
                        return Err(Error::Unavailable(
                            "cannot prove a first writer for this Volume",
                        ));
                    }
                }
            }
            return Ok((None, Vec::new()));
        };
        let service = &governed.service;
        let mut cleared = Vec::new();
        for mark in lifecycle.passed_over(birth).await? {
            if !mark_holds(Some(&mark), Some(record)) {
                continue;
            }
            match self.mark_verdict(lifecycle, birth, record, mark).await? {
                MarkVerdict::Clear(mark) => cleared.push(mark),
                MarkVerdict::Refuse(why) => return Err(refused(why.refusal(service))),
            }
        }
        if !cleared.is_empty() {
            tracing::info!(%service, ?birth, "the failovers that went past this Server no longer list it; it starts again");
        }
        if record.held().is_some()
            && !matches!(self.peers_marking(birth, record).await, PeersSay::NotListed)
        {
            return Err(Error::Unavailable(
                "could not rule out a newer Baton holder",
            ));
        }
        Ok((named, cleared))
    }

    async fn mark_verdict(
        &self,
        lifecycle: &crate::docker::Lifecycle,
        birth: &ServiceBirth,
        record: &Record<MachineIds>,
        mark: PassedOverMark<MachineIds>,
    ) -> Result<MarkVerdict, Error> {
        let me = self.record().id();
        let holder = self.record_on(mark.holder, birth).await;
        let moved = match mark_answer(&mark, &me, Some(record), holder.as_ref()) {
            MarkAnswer::Cleared => return Ok(MarkVerdict::Clear(mark)),
            MarkAnswer::Listed => return Ok(MarkVerdict::Refuse(Why::Listed)),
            MarkAnswer::Moved(to) => to,
            MarkAnswer::Unknown => {
                return Ok(MarkVerdict::Refuse(Why::Silent(
                    self.name_of(mark.holder),
                    mark.holder,
                )));
            }
        };
        {
            let _records = RECORDS.lock().await;
            if lifecycle.passed_over(birth).await?.contains(&mark) {
                lifecycle
                    .mark_passed_over(
                        birth,
                        &PassedOverMark {
                            holder: moved,
                            ..mark
                        },
                    )
                    .await?;
            }
        }
        Ok(MarkVerdict::Refuse(Why::Moved))
    }

    fn name_of(&self, machine: MachineId) -> String {
        self.record()
            .assignments()
            .iter()
            .find(|found| found.id == machine)
            .map_or_else(|| machine.to_string(), |found| found.name.to_string())
    }

    pub(crate) async fn recheck_marks(&self, birth: &ServiceBirth) -> Result<usize, Error> {
        let lifecycle = self.docker()?.lifecycle();
        let record = {
            let _records = RECORDS.lock().await;
            lifecycle
                .batons()
                .await?
                .into_iter()
                .find(|kept| kept.birth == *birth)
                .map(|kept| kept.record)
        };
        let Some(record) = record else {
            return Ok(0);
        };
        let mut left = 0;
        for mark in lifecycle.passed_over(birth).await? {
            if !mark_holds(Some(&mark), Some(&record)) {
                continue;
            }
            match self.mark_verdict(lifecycle, birth, &record, mark).await? {
                MarkVerdict::Clear(mark) => {
                    let _records = RECORDS.lock().await;
                    let unchanged = lifecycle
                        .batons()
                        .await?
                        .iter()
                        .any(|kept| kept.birth == *birth && kept.record == record);
                    if unchanged && lifecycle.passed_over(birth).await?.contains(&mark) {
                        lifecycle.clear_passed_over(birth, &mark).await?;
                    }
                }
                MarkVerdict::Refuse(_) => left += 1,
            }
        }
        Ok(left)
    }

    async fn genesis(
        &self,
        containers: &ContainerRuntime,
        governed: &Governed,
        run: &DeploymentLogId,
    ) -> Result<Kept, Error> {
        let birth = ServiceBirth {
            namespace: governed.service.namespace.clone(),
            made_at: Timestamp::now(),
            nonce: BirthNonce::from_bytes(fastrand::u128(..).to_le_bytes()),
        };
        let mut volumes = Vec::new();
        for (origin, name) in &governed.volumes {
            self.refuse_arrived(governed, name).await?;
            volumes.push((*origin, Fresh::Unnamed));
        }
        let held = take(
            None,
            &Take {
                proof: Proof::Genesis(volumes),
                run: run.clone(),
                me: self.record().id(),
                service: Some(governed.service.clone()),
            },
        )
        .map_err(|refusal| refused(format!("the Baton's genesis was refused: {refusal:?}")))?;
        let record = Record::Held(held);
        containers.lifecycle().keep_baton(&birth, &record).await?;
        tracing::info!(service = %governed.service, ?birth, "took the Baton's genesis");
        Ok((birth, record))
    }

    async fn refuse_arrived(
        &self,
        governed: &Governed,
        name: &ployz_core::DockerVolumeName,
    ) -> Result<(), Error> {
        let arrived: bool = self
            .plugin
            .call(
                crate::volume_copy::ARRIVED_ROUTE,
                &crate::volume_copy::ArrivedRequest {
                    name: name.clone(),
                    settle: false,
                },
            )
            .await?;
        if arrived {
            return Err(refused(format!(
                "{service} can't start on {name}. This Server has a copy of the data but no proof that the writer handed it over. Bring the writer back, then run ployz service move {service} --to <server> and deploy.",
                service = governed.service.name
            )));
        }
        Ok(())
    }

    async fn pass_itself(
        &self,
        containers: &ContainerRuntime,
        governed: &Governed,
        (birth, held): (&ServiceBirth, Held<MachineIds>),
        run: &DeploymentLogId,
    ) -> Result<Record<MachineIds>, Error> {
        let lifecycle = containers.lifecycle();
        let pass = Pass {
            signed: false,
            number: held.number,
            to: To::Itself,
            run: run.clone(),
            volumes: held
                .volumes
                .iter()
                .map(|mount| Mount {
                    volume: mount.volume,
                    point: None,
                })
                .collect(),
        };
        let record = Record::Held(held.clone());
        let passing = match begin_pass(Some(&record), &pass) {
            Ok(Begin::Passing(passing)) => passing,
            Ok(Begin::Answer(answer)) => return Ok(answer),
            Err(refusal) => {
                return Err(refused(format!(
                    "the Baton of {} couldn't pass: {refusal:?}",
                    governed.service
                )));
            }
        };
        lifecycle
            .keep_baton(birth, &Record::Passing(passing.clone()))
            .await?;
        let steps = self.pass_steps(containers, governed, birth, &passing).await;
        let ended = end_pass(&passing, &steps);
        lifecycle.keep_baton(birth, &ended).await?;
        tracing::info!(service = %governed.service, ?steps, "passed the Baton to itself");
        Ok(ended)
    }

    pub(super) async fn swap_volumes(
        &self,
        containers: &ContainerRuntime,
        governed: &Governed,
        (birth, held): (&ServiceBirth, Held<MachineIds>),
        run: &DeploymentLogId,
    ) -> Result<Record<MachineIds>, Error> {
        let mounted = governed.origins();
        let leaving: Vec<VolumeOrigin> = held
            .volumes
            .iter()
            .map(|mount| mount.volume)
            .filter(|volume| !mounted.contains(volume))
            .collect();
        let arriving: Vec<&(VolumeOrigin, ployz_core::DockerVolumeName)> = governed
            .volumes
            .iter()
            .filter(|(origin, _)| !held.volumes.iter().any(|mount| mount.volume == *origin))
            .collect();
        let ([old], [(new, new_name)]) = (leaving.as_slice(), arriving.as_slice()) else {
            return Err(refused(start_refusal(governed, &StartRefused::Volumes)));
        };
        self.refuse_arrived(governed, new_name).await?;
        let lifecycle = containers.lifecycle();
        let old_name = lifecycle
            .every_governed()
            .await?
            .into_iter()
            .flat_map(|other| other.volumes)
            .find(|(origin, _)| origin == old)
            .map(|(_, name)| name);
        let point = self
            .take_and_prune(new_name, None, Vec::new())
            .await?
            .newest;
        let pass = Pass {
            signed: false,
            number: held.number,
            to: To::Itself,
            run: run.clone(),
            volumes: held
                .volumes
                .iter()
                .map(|mount| match mount.volume == *old {
                    true => Mount {
                        volume: *new,
                        point,
                    },
                    false => Mount {
                        volume: mount.volume,
                        point: None,
                    },
                })
                .collect(),
        };
        let passing = match begin_pass(Some(&Record::Held(held.clone())), &pass) {
            Ok(Begin::Passing(passing)) => passing,
            Ok(Begin::Answer(answer)) => return Ok(answer),
            Err(refusal) => {
                return Err(refused(format!(
                    "the Baton of {} couldn't pass: {refusal:?}",
                    governed.service
                )));
            }
        };
        lifecycle
            .keep_baton(birth, &Record::Passing(passing.clone()))
            .await?;
        let mut wide = governed.clone();
        wide.volumes
            .extend(old_name.clone().map(|name| (*old, name)));
        let steps = match self.pass_steps(containers, &wide, birth, &passing).await {
            Steps::Done { newest } => match &old_name {
                Some(name) => match self.set_readonly(name, true).await {
                    Ok(()) => Steps::Done { newest },
                    Err(error) => {
                        tracing::warn!(volume = %name, error = %inline(&error), "a pass couldn't set a leaving Volume read-only");
                        Steps::Failed { stopped: true }
                    }
                },
                None => Steps::Done { newest },
            },
            failed => failed,
        };
        let ended = end_pass(&passing, &steps);
        lifecycle.keep_baton(birth, &ended).await?;
        tracing::info!(service = %governed.service, ?steps, "passed the Baton to itself onto another Volume");
        Ok(ended)
    }

    pub(super) async fn set_readonly(
        &self,
        name: &ployz_core::DockerVolumeName,
        readonly: bool,
    ) -> Result<(), Error> {
        self.plugin
            .call::<()>(
                crate::volume_copy::READONLY_ROUTE,
                &crate::volume_copy::ReadonlyRequest {
                    name: name.clone(),
                    readonly,
                },
            )
            .await?;
        Ok(())
    }

    async fn pass_steps(
        &self,
        containers: &ContainerRuntime,
        governed: &Governed,
        birth: &ServiceBirth,
        passing: &Passing<MachineIds>,
    ) -> Steps<MachineIds> {
        match containers
            .lifecycle()
            .active_on(&governed.names(), None)
            .await
        {
            Ok(active) if active.is_empty() => {}
            Ok(active) => {
                tracing::warn!(service = %governed.service, ?active, "a pass found copies still running");
                return Steps::Failed { stopped: false };
            }
            Err(error) => {
                tracing::warn!(service = %governed.service, error = %inline(&error), "a pass couldn't list what runs");
                return Steps::Failed { stopped: false };
            }
        }
        let fixed: Vec<_> = passing
            .held
            .volumes
            .iter()
            .filter_map(|mount| mount.point.map(|point| (mount.volume, point)))
            .collect();
        let written = match self.written_points(governed, &passing.held).await {
            Ok(written) => written,
            Err(error) => {
                tracing::warn!(service = %governed.service, error = %inline(&error), "a pass couldn't tell whether its Volumes were written since their points");
                Vec::new()
            }
        };
        if passing
            .held
            .volumes
            .iter()
            .all(|mount| kept_point(&passing.held, mount, &written).is_some())
        {
            return Steps::Done { newest: fixed };
        }
        let keep: Vec<SnapshotGuid> = fixed.iter().map(|(_, point)| *point).collect();
        let Some(fix) = snapshots::name(
            snapshots::Kind::Pass,
            &format!(
                "{}-{}",
                &birth.nonce.to_string()[..8],
                passing.held.number.next().0
            ),
        ) else {
            return Steps::Failed { stopped: true };
        };
        let mut newest = Vec::new();
        let failed = failed_steps(passing, true);
        for mount in &passing.held.volumes {
            if let Some(point) = kept_point(&passing.held, mount, &written) {
                newest.push((mount.volume, point));
                continue;
            }
            let Some((_, name)) = governed
                .volumes
                .iter()
                .find(|(origin, _)| *origin == mount.volume)
            else {
                return Steps::Failed { stopped: true };
            };
            match self
                .take_and_prune(name, Some(fix.clone()), keep.clone())
                .await
            {
                Ok(crate::volume_copy::TakenSnapshot {
                    taken: Some(point), ..
                }) => newest.push((mount.volume, point)),
                Ok(_) => return failed,
                Err(error) => {
                    tracing::warn!(volume = %name, error = %inline(&error), "a pass couldn't fix its point");
                    return failed;
                }
            }
        }
        Steps::Done { newest }
    }

    async fn written_points(
        &self,
        governed: &Governed,
        held: &Held<MachineIds>,
    ) -> Result<Vec<VolumeOrigin>, Error> {
        let keep: Vec<SnapshotGuid> = held
            .volumes
            .iter()
            .filter_map(|mount| mount.point)
            .collect();
        let mut written = Vec::new();
        if !held.started.is_empty() {
            return Ok(written);
        }
        for mount in &held.volumes {
            let (Some(point), Some((_, name))) = (
                mount.point,
                governed
                    .volumes
                    .iter()
                    .find(|(origin, _)| *origin == mount.volume),
            ) else {
                continue;
            };
            if self
                .take_and_prune(name, None, keep.clone())
                .await?
                .written_after_kept
                .contains(&point)
            {
                written.push(mount.volume);
            }
        }
        Ok(written)
    }

    async fn take_and_prune(
        &self,
        name: &ployz_core::DockerVolumeName,
        snapshot: Option<String>,
        keep: Vec<SnapshotGuid>,
    ) -> Result<crate::volume_copy::TakenSnapshot, Error> {
        Ok(self
            .plugin
            .call(
                crate::volume_copy::SNAPSHOT_TAKE_ROUTE,
                &crate::volume_copy::SnapshotTakeRequest {
                    name: name.clone(),
                    snapshot,
                    keep,
                },
            )
            .await?)
    }

    pub(super) async fn root_origin(
        &self,
        name: &ployz_core::DockerVolumeName,
    ) -> Option<VolumeOrigin> {
        let view: ployz_core::VolumeCopyView = self
            .plugin
            .call(
                crate::volume_copy::VOLUME_INSPECT_ROUTE,
                &ployz_core::InspectVolumeCopyRequest {
                    name: name.clone(),
                    prove: false,
                },
            )
            .await
            .ok()?;
        match view.copy? {
            ployz_core::VolumeCopy::Root { origin, .. } => origin,
            _ => None,
        }
    }

    /// Every root on this Server of `namespace` that holds one of `origins`, mounted by a
    /// Container or not. A root a Mirror landed stays hidden from Docker until a Create
    /// takes it up, so only the plugin names it. A root whose origin can't be read fails
    /// the whole answer rather than reading as someone else's.
    ///
    /// # Errors
    /// The error of a read that failed.
    pub(super) async fn roots_of(
        &self,
        governed: &[Governed],
        namespace: &ployz_core::Namespace,
        origins: &[VolumeOrigin],
    ) -> Result<Vec<(VolumeOrigin, ployz_core::DockerVolumeName)>, Error> {
        let mut roots: Vec<(VolumeOrigin, ployz_core::DockerVolumeName)> = Vec::new();
        for root in governed.iter().flat_map(|governed| &governed.volumes) {
            if origins.contains(&root.0) && !roots.contains(root) {
                roots.push(root.clone());
            }
        }
        let capacity: ployz_core::StorageCapacity = self
            .plugin
            .call(crate::volume_copy::STORAGE_INSPECT_ROUTE, &())
            .await?;
        let prefix = format!("{namespace}_");
        for name in capacity.volumes.into_keys() {
            if !name.as_str().starts_with(&prefix) || roots.iter().any(|(_, known)| *known == name)
            {
                continue;
            }
            let view: ployz_core::VolumeCopyView = self
                .plugin
                .call(
                    crate::volume_copy::VOLUME_INSPECT_ROUTE,
                    &ployz_core::InspectVolumeCopyRequest {
                        name: name.clone(),
                        prove: false,
                    },
                )
                .await?;
            if let Some(ployz_core::VolumeCopy::Root {
                origin: Some(origin),
                ..
            }) = view.copy
                && origins.contains(&origin)
            {
                roots.push((origin, name));
            }
        }
        Ok(roots)
    }

    /// After a delete of the Volume born as `origin`, the Baton record here that holds it
    /// passes to nobody: a Retire. Docker refused the delete while any Container used it.
    pub(super) async fn retire_deleted(&self, origin: VolumeOrigin) {
        let retired = async {
            let containers = self.docker()?;
            let lifecycle = containers.lifecycle();
            let _records = RECORDS.lock().await;
            let batons = lifecycle.batons().await?;
            let Some(KeptBaton { birth, record }) = naming(&batons, &[origin]) else {
                return Ok::<_, Error>(());
            };
            let Some(held) = record.held() else {
                return Ok(());
            };
            let pass = Pass {
                signed: false,
                number: held.number,
                to: To::Nobody,
                run: person_run(),
                volumes: Vec::new(),
            };
            let Ok(Begin::Passing(passing)) = begin_pass(Some(record), &pass) else {
                return Ok(());
            };
            lifecycle
                .keep_baton(birth, &Record::Passing(passing.clone()))
                .await?;
            let ended = end_pass(&passing, &Steps::Done { newest: Vec::new() });
            lifecycle.keep_baton(birth, &ended).await?;
            tracing::info!(?birth, "retired the Baton of a deleted Volume");
            Ok(())
        }
        .await;
        if let Err(error) = retired {
            tracing::warn!(error = %inline(&error), "the Baton of a deleted Volume wasn't retired");
        }
    }

    pub(super) async fn reanchor(
        &self,
        origin: VolumeOrigin,
        name: &ployz_core::DockerVolumeName,
        restored: &ployz_core::TrashId,
    ) -> Result<(), Error> {
        let Some(containers) = self.containers.as_ref() else {
            return Ok(());
        };
        let lifecycle = containers.lifecycle();
        let _records = RECORDS.lock().await;
        let batons = lifecycle.batons().await?;
        let Some(KeptBaton {
            birth,
            record: Record::Held(held),
        }) = naming(&batons, &[origin])
        else {
            return Ok(());
        };
        if !held
            .volumes
            .iter()
            .any(|mount| mount.volume == origin && mount.point.is_some())
        {
            return Ok(());
        }
        let keep = held
            .volumes
            .iter()
            .filter(|mount| mount.volume != origin)
            .filter_map(|mount| mount.point)
            .collect();
        let fix = snapshots::name(
            snapshots::Kind::Pass,
            &format!(
                "{}-{}-{restored}",
                &birth.nonce.to_string()[..8],
                held.number.0
            ),
        )
        .ok_or_else(|| refused(format!("{name} has no snapshot name for its restored data")))?;
        let Some(point) = self.take_and_prune(name, Some(fix), keep).await?.taken else {
            return Err(refused(format!(
                "{name} took no snapshot of its restored data"
            )));
        };
        let mut held = held.clone();
        for mount in &mut held.volumes {
            if mount.volume == origin {
                mount.point = Some(point);
            }
        }
        lifecycle.keep_baton(birth, &Record::Held(held)).await?;
        tracing::info!(
            ?birth,
            "the Baton fixed its point on the data a restore put back"
        );
        Ok(())
    }

    /// Refuse a cut of the writer root of `name`, which carries `origin`, when a Baton record
    /// here names it: a stateful Service's data changes Server only by a hand-over, which
    /// `ployz service move` runs.
    ///
    /// # Errors
    ///
    /// Refuses a cut of a root a Baton names, or returns Docker's error.
    pub(super) async fn refuse_baton_cut(
        &self,
        name: &ployz_core::DockerVolumeName,
        origin: Option<VolumeOrigin>,
    ) -> Result<(), Error> {
        let origin = origin.unwrap_or_else(|| VolumeOrigin::legacy(name));
        let batons = self.docker()?.lifecycle().batons().await?;
        match naming(&batons, &[origin]) {
            Some(_) => Err(refused(format!(
                "{name} is the writer here, and a stateful Service's data changes Server only with ployz service move SERVICE --to SERVER. Nothing changed."
            ))),
            None => Ok(()),
        }
    }

    /// Holds the Baton records still for a Writer want's promote of `name` from `copy`. A
    /// pass or a Retire left that copy read-only when a record here names it and doesn't
    /// hold it, and only a take of the Baton makes it writable again.
    ///
    /// # Errors
    /// A `SetVolumeCopy` refusal `NoTransition` carrying `copy` when a record here names
    /// the copy and isn't Held, and the error of the read.
    pub(super) async fn baton_promote_turn(
        &self,
        name: &ployz_core::DockerVolumeName,
        copy: &Option<ployz_core::VolumeCopy>,
    ) -> Result<tokio::sync::MutexGuard<'static, ()>, Error> {
        let origin = match copy {
            Some(
                ployz_core::VolumeCopy::Root { origin, .. }
                | ployz_core::VolumeCopy::Slot { origin, .. },
            ) => *origin,
            None => None,
        }
        .unwrap_or_else(|| VolumeOrigin::legacy(name));
        let records = RECORDS.lock().await;
        let batons = self.docker()?.lifecycle().batons().await?;
        match naming(&batons, &[origin]) {
            Some(kept) if kept.record.held().is_none() => Err(Error::StoragePreparation(
                ployz_core::SetVolumeCopyRefused {
                    reason: ployz_core::CopyRefusal::NoTransition,
                    copy: copy.clone(),
                    floor: None,
                    holder: None,
                }
                .rpc_error(format!(
                    "{name} stays read-only: this Server handed its data on with its Service, so only a deploy that moves the Service back here makes it writable. Nothing changed."
                )),
            )),
            Some(_) | None => Ok(records),
        }
    }

    /// A person's or a Deploy's snapshot of `request.name`, named by who asked, never
    /// letting go of a point a Baton record here names.
    ///
    /// # Errors
    ///
    /// Refuses when the Volume has no writer root here or its Pool is past 95%.
    pub async fn snapshot_volume(
        &self,
        request: ployz_core::baton::SnapshotVolumeRequest,
    ) -> Result<ployz_core::baton::VolumeSnapshotTaken, Error> {
        let named = match &request.ask {
            ployz_core::baton::SnapshotAsk::Manual { request } => {
                snapshots::name(snapshots::Kind::Manual, request)
            }
            ployz_core::baton::SnapshotAsk::Asked {
                deployment,
                service,
            } => snapshots::name(snapshots::Kind::Asked, &format!("{deployment}-{service}")),
        };
        let snapshot =
            named.ok_or_else(|| refused("that snapshot name isn't one Ployz gives".to_owned()))?;
        let keep = match self.docker() {
            Ok(containers) => containers
                .lifecycle()
                .batons()
                .await?
                .iter()
                .flat_map(|kept| named_volumes(&kept.record).to_vec())
                .filter_map(|mount| mount.point)
                .collect(),
            Err(_) => Vec::new(),
        };
        let taken = self
            .take_and_prune(&request.name, Some(snapshot.clone()), keep)
            .await?;
        let guid = taken.taken.ok_or_else(|| {
            refused(format!(
                "this Server's Pool is over 95% full, so it took no snapshot of {}",
                request.name
            ))
        })?;
        Ok(ployz_core::baton::VolumeSnapshotTaken { snapshot, guid })
    }

    /// The snapshots of `request.name` a person can roll back or restore from, newest first.
    ///
    /// # Errors
    ///
    /// Refuses when the Volume has no writer root here.
    pub async fn list_snapshots(
        &self,
        request: ployz_core::baton::ListSnapshotsRequest,
    ) -> Result<ployz_core::baton::VolumeSnapshots, Error> {
        Ok(self
            .plugin
            .call(crate::volume_copy::SNAPSHOT_LIST_ROUTE, &request)
            .await?)
    }

    /// Once an hour until `shutdown`, the Volume loop: an Hourly snapshot of each Volume
    /// written since its newest, and every Volume's snapshots pruned as the Pool's room
    /// calls for, never letting go of a point a Baton record here names.
    pub async fn snapshot_hourly(self, shutdown: CancellationToken) {
        self.resume_backup_restores().await;
        let mut ticks = tokio::time::interval(Duration::from_secs(3600));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticks.tick() => {}
            }
            let ticked = async {
                let keep = match self.docker() {
                    Ok(containers) => containers
                        .lifecycle()
                        .batons()
                        .await?
                        .iter()
                        .flat_map(|kept| named_volumes(&kept.record).to_vec())
                        .filter_map(|mount| mount.point)
                        .collect(),
                    Err(_) => Vec::new(),
                };
                let hour = chrono::Utc::now().format("%Y%m%d%H").to_string();
                let ticked: crate::volume_copy::SnapshotTicked = self
                    .plugin
                    .call(
                        crate::volume_copy::SNAPSHOT_TICK_ROUTE,
                        &crate::volume_copy::SnapshotTickRequest { hour, keep },
                    )
                    .await?;
                Ok::<_, Error>(ticked)
            };
            match ticked.await {
                Ok(ticked) => {
                    for volume in &ticked.nearly_full {
                        tracing::warn!(%volume, "a Volume's data is past 90% of its size limit");
                    }
                    if !ticked.taken.is_empty() || !ticked.pruned.is_empty() {
                        tracing::info!(taken = ?ticked.taken, pruned = ?ticked.pruned, "the Volume loop's hour");
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %inline(&error), "the Volume loop's hour failed")
                }
            }
            if let Err(error) = self.back_up_hourly().await {
                tracing::warn!(error = %inline(&error), "the Volume loop's backups failed");
            }
        }
    }

    /// After a stop of `id` for `run`, or a person without one: when the Held record here
    /// names it, the Baton passes to itself, so nothing starts it again but a new start.
    /// A pass that fails is logged; the stop stands.
    pub(super) async fn pass_after_stop(
        &self,
        containers: &ContainerRuntime,
        id: &ContainerId,
        run: Option<&DeploymentLogId>,
    ) {
        let passed = async {
            let lifecycle = containers.lifecycle();
            let Some(governed) = lifecycle.governed(id).await? else {
                return Ok(());
            };
            let _records = RECORDS.lock().await;
            let batons = lifecycle.batons().await?;
            let Some(KeptBaton { birth, record }) = naming(&batons, &governed.origins()) else {
                return Ok(());
            };
            let Some(held) = record.held().filter(|held| held.names(id)) else {
                return Ok(());
            };
            let run = run.cloned().unwrap_or_else(person_run);
            self.pass_itself(containers, &governed, (birth, held.clone()), &run)
                .await
                .map(drop)
        };
        if let Err(error) = passed.await {
            tracing::warn!(container = %id, error = %inline(&error), "the Baton couldn't pass after a stop");
        }
    }

    /// Reconciles the Baton records with Docker, then restarts each Service Container a
    /// Held record names when it dies on its own, as its spec's restart policy would,
    /// and stops any other Container that starts on Volumes a record names. Reconciles
    /// again whenever Docker's events reconnect. Ends on `shutdown`.
    pub async fn watch_batons(
        self,
        shutdown: CancellationToken,
        boot_passed: crate::boot_pass::BootPassWait,
    ) {
        let restarts = std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
        let gate = std::sync::Arc::new(held_back::BootGate::new(boot_passed));
        loop {
            let Ok(containers) = self.docker() else {
                return;
            };
            let mut events = Box::pin(containers.lifecycle().baton_events());
            if let Err(error) = self.reconcile_batons(containers, &gate).await {
                tracing::warn!(error = %inline(&error), "the Baton's reconcile failed");
            }
            let mut killed = HashSet::new();
            let mut refused = tokio::time::interval_at(
                tokio::time::Instant::now() + REFUSED_RETRY,
                REFUSED_RETRY,
            );
            refused.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let event = tokio::select! {
                    () = shutdown.cancelled() => return,
                    _ = refused.tick() => {
                        let (local, gate) = (self.clone(), gate.clone());
                        tokio::spawn(async move { local.restart_refused(&gate).await });
                        continue;
                    }
                    event = events.next() => event,
                };
                match event {
                    Some(Ok(BatonEvent::Killed(id))) => {
                        killed.insert(id);
                    }
                    Some(Ok(BatonEvent::Started(id))) => {
                        killed.remove(&id);
                        let local = self.clone();
                        tokio::spawn(async move { local.stop_if_stray(&id).await });
                    }
                    Some(Ok(BatonEvent::Died { id, exit })) => {
                        if killed.remove(&id) {
                            continue;
                        }
                        let (local, restarts, gate) =
                            (self.clone(), restarts.clone(), gate.clone());
                        tokio::spawn(
                            async move { local.supervise(id, exit, &restarts, &gate).await },
                        );
                    }
                    Some(Err(error)) => {
                        tracing::warn!(error = %inline(&error), "the Baton's supervisor lost Docker's events");
                        break;
                    }
                    None => break,
                }
            }
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    async fn stop_if_stray(&self, id: &ContainerId) {
        let stray = async {
            let containers = self.docker()?;
            containers.observation().adopt_if_restored(id).await?;
            let lifecycle = containers.lifecycle();
            let Some(governed) = lifecycle.governed(id).await? else {
                return Ok(false);
            };
            if !governed.running {
                return Ok(false);
            }
            match self.judge_restored(containers, &governed).await? {
                Some(true) => return Ok(false),
                Some(false) => {}
                None => {
                    let _records = RECORDS.lock().await;
                    let batons = lifecycle.batons().await?;
                    if naming(&batons, &governed.origins())
                        .is_none_or(|kept| kept.record.held().is_some_and(|held| held.names(id)))
                    {
                        return Ok(false);
                    }
                }
            }
            lifecycle.stop_stray(id).await?;
            Ok::<_, Error>(true)
        };
        match stray.await {
            Ok(true) => {
                tracing::warn!(container = %id, "stopped a copy the Baton doesn't name, started outside Ployz")
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(container = %id, error = %inline(&error), "couldn't check a start against the Baton")
            }
        }
    }

    async fn judge_restored(
        &self,
        containers: &ContainerRuntime,
        governed: &Governed,
    ) -> Result<Option<bool>, Error> {
        let observation = containers.observation();
        let Some(old) = observation.restored_unjudged(&governed.container).await? else {
            return Ok(None);
        };
        let new = &governed.container;
        let lifecycle = containers.lifecycle();
        let names = |kept: &KeptBaton, id: &ContainerId| {
            kept.record.held().is_some_and(|held| held.names(id))
        };
        let kept = {
            let _records = RECORDS.lock().await;
            let batons = lifecycle.batons().await?;
            if let Some(current) = batons.iter().find(|kept| names(kept, new)) {
                let keeps = !Self::restart_blocked(lifecycle, current).await;
                Self::judged(observation, new).await;
                return Ok(Some(keeps));
            }
            batons.into_iter().find(|kept| names(kept, &old))
        };
        let Some(KeptBaton { birth, record }) = kept else {
            Self::judged(observation, new).await;
            return Ok(None);
        };
        let mut keeps = ployz_decide::baton::keeps_restored(&record, &old, &governed.origins())
            && !Self::held_back(&birth, &record)
            && match self.peers_marking(&birth, &record).await {
                PeersSay::NotListed => true,
                PeersSay::NoAnswer => false,
                PeersSay::Skipped(_) => {
                    Self::hold_back(&birth, &record);
                    false
                }
            };
        if keeps {
            let _records = RECORDS.lock().await;
            let batons = lifecycle.batons().await?;
            match batons.iter().find(|kept| kept.birth == birth) {
                Some(now) if Self::restart_blocked(lifecycle, now).await => keeps = false,
                Some(now) if now.record == record => {
                    match ployz_decide::baton::restored(&now.record, &old, new) {
                        Some(renamed) => lifecycle.keep_baton(&birth, &renamed).await?,
                        None => keeps = false,
                    }
                }
                Some(now) => keeps = names(now, new),
                None => keeps = false,
            }
        }
        Self::judged(observation, new).await;
        Ok(Some(keeps))
    }

    async fn judged(observation: &crate::docker::Observation, id: &ContainerId) {
        if let Err(error) = observation.judged_restored(id).await {
            tracing::warn!(container = %id, error = %inline(&error), "couldn't clear a restored copy's mark");
        }
    }

    async fn supervise(
        &self,
        id: ContainerId,
        exit: i64,
        restarts: &std::sync::Mutex<HashMap<ContainerId, (u32, tokio::time::Instant)>>,
        gate: &held_back::BootGate,
    ) {
        let supervised = async {
            let containers = self.docker()?;
            let lifecycle = containers.lifecycle();
            let Some(governed) = lifecycle.governed(&id).await? else {
                return Ok(Restart::Skipped);
            };
            {
                let _records = RECORDS.lock().await;
                if Self::restart_candidate(lifecycle, &governed)
                    .await?
                    .is_none()
                {
                    return Ok(Restart::Skipped);
                }
            }
            let count = {
                let mut restarts = restarts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let now = tokio::time::Instant::now();
                let entry = restarts.entry(id).or_insert((0, now));
                if now.duration_since(entry.1) > BACKOFF_RESET_AFTER + Duration::from_secs(60) {
                    entry.0 = 0;
                }
                let count = entry.0;
                *entry = (count.saturating_add(1), now);
                count
            };
            let Some(policy) = governed.restart else {
                return Ok(Restart::Skipped);
            };
            let Some(wait) = restart_after(policy, exit, count) else {
                return Ok(Restart::Skipped);
            };
            tokio::time::sleep(wait).await;
            self.restart_named(&governed, gate).await
        };
        match supervised.await {
            Ok(Restart::Done) => {
                tracing::info!(container = %id, exit, "the Baton's supervisor restarted a Service Container")
            }
            Ok(Restart::Skipped) => {}
            Err(error) => {
                tracing::warn!(container = %id, error = %inline(&error), "the Baton's supervisor couldn't restart a Service Container")
            }
        }
    }

    /// Starts each Service Container a Held record here names whose last start its
    /// Volume's storage refused, an upgrade still active or the pool not back: Docker never
    /// retries such a start, and its restart policy for a governed Container is off.
    async fn restart_refused(&self, gate: &held_back::BootGate) {
        let Ok(containers) = self.docker() else {
            return;
        };
        let lifecycle = containers.lifecycle();
        // A refused start leaves its Container created or exited, so only those are inspected.
        let at_rest = match lifecycle.managed_at_rest().await {
            Ok(at_rest) => at_rest,
            Err(error) => {
                tracing::warn!(error = %inline(&error), "the Baton's supervisor couldn't list its Service Containers");
                return;
            }
        };
        for id in at_rest {
            let governed = match lifecycle.governed(&id).await {
                Ok(Some(governed)) => governed,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(container = %id, error = %inline(&error), "the Baton's supervisor couldn't inspect a stopped Service Container");
                    continue;
                }
            };
            let restarts = governed
                .restart
                .is_some_and(|policy| restart_after(policy, 1, 0).is_some());
            if governed.running
                || !restarts
                || !matches!(
                    lifecycle.storage_refused(&governed.container).await,
                    Ok(true)
                )
            {
                continue;
            }
            match self.restart_named(&governed, gate).await {
                Ok(Restart::Done) => {
                    tracing::info!(container = %governed.container, "the Baton's supervisor started a Service Container its storage had refused")
                }
                Ok(Restart::Skipped) => {}
                Err(error) => {
                    tracing::warn!(container = %governed.container, error = %inline(&error), "the Baton's supervisor couldn't start a Service Container its storage had refused")
                }
            }
        }
    }

    pub(super) async fn mark_served(
        &self,
        containers: &ContainerRuntime,
        id: &ContainerId,
    ) -> Result<(), Error> {
        let lifecycle = containers.lifecycle();
        let Some(governed) = lifecycle.governed(id).await? else {
            return Ok(());
        };
        let _records = RECORDS.lock().await;
        let batons = lifecycle.batons().await?;
        let Some(KeptBaton { birth, record }) = naming(&batons, &governed.origins()) else {
            return Ok(());
        };
        match record.held() {
            Some(held) if held.names(id) && !held.served => {
                let served = Held {
                    served: true,
                    ..held.clone()
                };
                lifecycle
                    .keep_baton(birth, &Record::Held(served))
                    .await
                    .map_err(Error::from)
            }
            Some(_) | None => Ok(()),
        }
    }

    async fn restart_blocked(lifecycle: &Lifecycle, kept: &KeptBaton) -> bool {
        let KeptBaton { birth, record } = kept;
        let marks = match lifecycle.passed_over(birth).await {
            Ok(marks) => marks,
            Err(error) => {
                tracing::warn!(?birth, error = %inline(&error), "couldn't check whether this Server was passed over");
                return true;
            }
        };
        Self::held_back(birth, record)
            || marks
                .iter()
                .any(|mark| mark_holds(Some(mark), Some(record)))
    }

    async fn restart_candidate(
        lifecycle: &Lifecycle,
        governed: &Governed,
    ) -> Result<Option<KeptBaton>, Error> {
        let batons = lifecycle.batons().await?;
        let Some(kept) = naming(&batons, &governed.origins()) else {
            return Ok(None);
        };
        if kept.record.held().and_then(Held::service_container) != Some(&governed.container)
            || Self::restart_blocked(lifecycle, kept).await
        {
            return Ok(None);
        }
        Ok(Some(kept.clone()))
    }

    async fn peers_marking(
        &self,
        birth: &ServiceBirth,
        record: &Record<MachineIds>,
    ) -> PeersSay<MachineIds> {
        let said = self.peers_on(birth, record).await;
        if let PeersSay::Skipped(listings) = &said {
            for listing in listings {
                let mark = PassedOverMark {
                    branch: record.branch().cloned(),
                    holder: listing.holder,
                    line: listing.line,
                };
                if let Err(error) = self.mark_passed_over(birth, &mark).await {
                    tracing::warn!(?birth, error = %inline(&error), "couldn't keep the mark that a newer branch went past this Server");
                }
            }
        }
        said
    }

    async fn restart_named(
        &self,
        governed: &Governed,
        gate: &held_back::BootGate,
    ) -> Result<Restart, Error> {
        let named = {
            let lifecycle = self.docker()?.lifecycle();
            let _records = RECORDS.lock().await;
            Self::restart_candidate(lifecycle, governed).await?
        };
        let Some(KeptBaton { birth, record }) = named else {
            return Ok(Restart::Skipped);
        };
        let membership = self.inventory_record()?;
        if !gate
            .clear_to_restart(&birth, &record, || self.peers_marking(&birth, &record))
            .await
        {
            tracing::warn!(container = %governed.container, ?birth, "could not clear a Service Container to restart");
            return Ok(Restart::Skipped);
        }
        let governed = governed.clone();
        self.finish_service(&governed.service.clone(), move |local| async move {
            let containers = local.docker()?;
            let lifecycle = containers.lifecycle();
            if lifecycle.departing() {
                return Ok(Restart::Skipped);
            }
            let Some(now) = lifecycle.governed(&governed.container).await? else {
                return Ok(Restart::Skipped);
            };
            if now.running {
                return Ok(Restart::Skipped);
            }
            let beside = lifecycle
                .active_on(&now.names(), Some(&now.container))
                .await?
                .into_iter()
                .next()
                .map(|(id, _)| id);
            let _records = RECORDS.lock().await;
            let Some(current) = Self::restart_candidate(lifecycle, &now).await? else {
                return Ok(Restart::Skipped);
            };
            local.check_inventory_record(&membership)?;
            if current.birth != birth || current.record != record {
                return Ok(Restart::Skipped);
            }
            let start = Start {
                by: Starter::Supervisor,
                service: now.service.clone(),
                container: now.container,
                kind: now.kind,
                volumes: now.origins().into_iter().map(|origin| (origin, None)).collect(),
                beside,
            };
            if let Err(refusal) = admit_start(Some(&record), &start) {
                tracing::warn!(container = %now.container, ?refusal, "the Baton's supervisor won't restart a Service Container");
                return Ok(Restart::Skipped);
            }
            lifecycle.start(&now.container).await?;
            Ok(Restart::Done)
        })
        .await
    }

    async fn reconcile_batons(
        &self,
        containers: &ContainerRuntime,
        gate: &held_back::BootGate,
    ) -> Result<(), Error> {
        let lifecycle = containers.lifecycle();
        let every = lifecycle.every_governed().await?;
        futures_util::future::join_all(every.iter().map(|governed| async move {
            let judged = async {
                containers
                    .observation()
                    .adopt_if_restored(&governed.container)
                    .await?;
                self.judge_restored(containers, governed).await
            };
            match judged.await {
                Ok(Some(false)) if governed.running => {
                    match lifecycle.stop_stray(&governed.container).await {
                        Ok(()) => {
                            tracing::warn!(container = %governed.container, "stopped a restored copy the Baton can't keep running")
                        }
                        Err(error) => {
                            tracing::warn!(container = %governed.container, error = %inline(&error), "couldn't stop a restored copy the Baton can't keep running")
                        }
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(container = %governed.container, error = %inline(&error), "couldn't judge a restored copy")
                }
            }
        }))
        .await;
        let named: Vec<(Governed, ServiceBirth)> = {
            let _records = RECORDS.lock().await;
            let batons = lifecycle.batons().await?;
            for KeptBaton { birth, record } in &batons {
                let Record::Passing(passing) = record else {
                    continue;
                };
                let origins: Vec<VolumeOrigin> = passing
                    .held
                    .volumes
                    .iter()
                    .map(|mount| mount.volume)
                    .collect();
                let stopped = !every.iter().any(|governed| {
                    governed.running
                        && governed
                            .origins()
                            .iter()
                            .any(|origin| origins.contains(origin))
                });
                let ended = end_pass(passing, &failed_steps(passing, stopped));
                lifecycle.keep_baton(birth, &ended).await?;
                tracing::warn!(?birth, stopped, "ended a pass a daemon stop interrupted");
            }
            let batons = lifecycle.batons().await?;
            let mut named = Vec::new();
            for governed in &every {
                let Some(kept) = naming(&batons, &governed.origins()) else {
                    continue;
                };
                let held = kept.record.held();
                if governed.running && !held.is_some_and(|held| held.names(&governed.container)) {
                    match lifecycle.stop_stray(&governed.container).await {
                        Ok(()) => {
                            tracing::warn!(container = %governed.container, "stopped a copy the Baton doesn't name")
                        }
                        Err(error) => {
                            tracing::warn!(container = %governed.container, error = %inline(&error), "couldn't stop a copy the Baton doesn't name")
                        }
                    }
                } else if !governed.running
                    && held
                        .is_some_and(|held| held.service_container() == Some(&governed.container))
                {
                    named.push((governed.clone(), kept.birth.clone()));
                }
            }
            named
        };
        let named: Vec<(Governed, ServiceBirth)> = named
            .into_iter()
            .filter(|(governed, _)| {
                governed.restart.is_some_and(|policy| {
                    restart_after(policy, governed.exit.unwrap_or(0), 0).is_some()
                })
            })
            .collect();
        for (governed, _) in named {
            match self.restart_named(&governed, gate).await {
                Ok(Restart::Done) => {
                    tracing::info!(container = %governed.container, "the Baton's reconcile started a Service Container")
                }
                Ok(Restart::Skipped) => {}
                Err(error) => {
                    tracing::warn!(container = %governed.container, error = %inline(&error), "the Baton's reconcile couldn't start a Service Container")
                }
            }
        }
        Ok(())
    }
}

fn settled<'volumes>(
    held: &[Mount<MachineIds>],
    volumes: &'volumes [(VolumeOrigin, ployz_core::DockerVolumeName)],
) -> impl Iterator<Item = &'volumes ployz_core::DockerVolumeName> {
    volumes
        .iter()
        .filter(|(origin, _)| held.iter().any(|mount| mount.volume == *origin))
        .map(|(_, name)| name)
}

enum MarkVerdict {
    Clear(PassedOverMark<MachineIds>),
    Refuse(Why),
}

enum Why {
    Listed,
    Moved,
    Silent(String, MachineId),
}

impl Why {
    fn refusal(&self, service: &ployz_core::QualifiedService) -> String {
        match self {
            Self::Listed => format!(
                "{service} failed over to another Server, so it doesn't start here. Retire the copy you don't keep with ployz volume retire, then deploy again."
            ),
            Self::Moved => format!(
                "{service} failed over to another Server and moved on from there, so it doesn't start here. Deploy again to check with the Server it moved to."
            ),
            Self::Silent(server, id) => format!(
                "{service} failed over past this Server, and {server} doesn't answer, so it doesn't start here. Bring {server} back. If it's gone for good, see \"When the failover's server is gone for good\" in the volumes docs; it names the Server with ID {id}."
            ),
        }
    }
}

#[cfg(test)]
mod settle_tests {
    use ployz_core::baton::{MachineIds, Mount};
    use ployz_core::{DockerVolumeName, VolumeOrigin};

    #[test]
    fn a_start_settles_only_the_volumes_that_held_the_baton_before_it() {
        let named = |name: &str| {
            let name = DockerVolumeName::parse(name).unwrap();
            (VolumeOrigin::legacy(&name), name)
        };
        let (kept, swapped) = (named("app_data"), named("app_imported"));
        let held: Vec<Mount<MachineIds>> = vec![
            Mount {
                volume: kept.0,
                point: None,
            },
            Mount {
                volume: named("app_logs").0,
                point: None,
            },
        ];
        let volumes = [kept.clone(), swapped];
        assert_eq!(
            super::settled(&held, &volumes).collect::<Vec<_>>(),
            [&kept.1]
        );
    }
}
