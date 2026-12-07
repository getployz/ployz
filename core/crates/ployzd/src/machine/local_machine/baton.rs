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
        AfterRemoval, Begin, MarkAnswer, PassedOverMark, PeersSay, Start, StartRefused, Starter,
        Steps, Take, admit_start, after_removal, begin_pass, end_pass, failed_steps, kept_point,
        mark_answer, mark_holds, point_written_before_start, restart_after, take,
    },
    snapshots,
};
use tokio_util::sync::CancellationToken;

use super::{Error, LocalMachine};

mod confirm;
mod hand;
mod held_back;
use crate::docker::{
    ContainerRuntime,
    baton_gate::{BatonEvent, Governed, named_volumes, naming},
};
use held_back::PEER_ASK;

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
        let cleared = self.passed_over_gate(containers, &governed).await?;
        let _records = RECORDS.lock().await;
        let batons = lifecycle.batons().await?;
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
    ) -> Result<Vec<PassedOverMark<MachineIds>>, Error> {
        let lifecycle = containers.lifecycle();
        let named = {
            let _records = RECORDS.lock().await;
            naming(&lifecycle.batons().await?, &governed.origins()).cloned()
        };
        let Some(KeptBaton { birth, record }) = named else {
            return Ok(Vec::new());
        };
        let service = &governed.service;
        let mut cleared = Vec::new();
        for mark in lifecycle.passed_over(&birth).await? {
            if !mark_holds(Some(&mark), Some(&record)) {
                continue;
            }
            match self.mark_verdict(lifecycle, &birth, &record, mark).await? {
                MarkVerdict::Clear(mark) => cleared.push(mark),
                MarkVerdict::Refuse(why) => return Err(refused(why.refusal(service))),
            }
        }
        if !cleared.is_empty() {
            tracing::info!(%service, ?birth, "the failovers that went past this Server no longer list it; it starts again");
        }
        Ok(cleared)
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
            MarkAnswer::Moved(to) => vec![(to, mark.line)],
            MarkAnswer::Unknown if self.member_removed(mark.holder).await? => {
                match self.after_removal_of(mark.holder, birth, record).await {
                    AfterRemoval::Ended => return Ok(MarkVerdict::Clear(mark)),
                    AfterRemoval::Silent(silent) => {
                        return Ok(MarkVerdict::Refuse(Why::Silent(
                            self.name_of(silent.first().copied().unwrap_or(mark.holder))
                                .await,
                        )));
                    }
                    AfterRemoval::Listed(listings) => listings,
                }
            }
            MarkAnswer::Unknown => {
                return Ok(MarkVerdict::Refuse(Why::Silent(
                    self.name_of(mark.holder).await,
                )));
            }
        };
        {
            let _records = RECORDS.lock().await;
            if lifecycle.passed_over(birth).await?.contains(&mark) {
                lifecycle.clear_passed_over(birth, &mark).await?;
                for (holder, line) in moved {
                    lifecycle
                        .mark_passed_over(
                            birth,
                            &PassedOverMark {
                                holder,
                                line,
                                ..mark
                            },
                        )
                        .await?;
                }
            }
        }
        Ok(MarkVerdict::Refuse(Why::Moved))
    }

    async fn after_removal_of(
        &self,
        removed: MachineId,
        birth: &ServiceBirth,
        own: &Record<MachineIds>,
    ) -> AfterRemoval<MachineIds> {
        let me = self.record().id();
        let mut left: std::collections::BTreeSet<MachineId> = self
            .record()
            .unlisted_members(&std::collections::BTreeSet::new())
            .into_iter()
            .collect();
        if let Ok(replicated) = self.replicated()
            && let Ok(Ok(machines)) = tokio::time::timeout(PEER_ASK, replicated.machines()).await
        {
            left.extend(machines.observations.iter().map(|machine| machine.id));
        }
        left.retain(|machine| {
            *machine != me && *machine != removed && !self.record().removes_member(*machine, None)
        });
        let answers = futures_util::future::join_all(left.into_iter().map(|machine| async move {
            let status = match self.replicated() {
                Ok(replicated) => {
                    let asked = async {
                        let peer = replicated.peer(&machine).await.ok()??;
                        crate::mesh_peer::baton_status(peer.management_address(), PEER_ASK).await
                    };
                    tokio::time::timeout(PEER_ASK, asked).await.ok().flatten()
                }
                Err(_) => None,
            };
            (machine, status)
        }))
        .await;
        after_removal(
            &me,
            Some(own),
            answers.iter().map(|(machine, status)| {
                (
                    *machine,
                    status.as_ref().map(|status| {
                        status
                            .batons
                            .iter()
                            .find(|kept| kept.birth == *birth)
                            .map(|kept| &kept.record)
                    }),
                )
            }),
        )
    }

    async fn name_of(&self, machine: MachineId) -> String {
        if let Ok(replicated) = self.replicated()
            && let Ok(Ok(machines)) = tokio::time::timeout(PEER_ASK, replicated.machines()).await
            && let Some(found) = machines
                .observations
                .iter()
                .find(|found| found.id == machine)
        {
            return found.name.to_string();
        }
        machine.to_string()
    }

    /// Ask each holder this Server's marks on `birth` name, and clear each mark whose
    /// listing ended. Answers how many marks still hold.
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
            let arrived: bool = self
                .plugin
                .call(
                    crate::volume_copy::ARRIVED_ROUTE,
                    &crate::volume_copy::ArrivedRequest { name: name.clone() },
                )
                .await?;
            if arrived {
                return Err(refused(format!(
                    "{service} doesn't start on {name}: its data was copied to this Server outside a move. To start it from a mirror, run ployz volume failover.",
                    service = governed.service.name
                )));
            }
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

    async fn swap_volumes(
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

    /// A person's or a Deploy's snapshot of `request.name`, named by who asked, never
    /// letting go of a point a Baton record here names.
    ///
    /// # Errors
    ///
    /// Refuses when the Volume has no writer root here or its Pool is past 95%.
    pub(crate) async fn snapshot_volume(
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
    pub(crate) async fn list_snapshots(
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
    pub(crate) async fn snapshot_hourly(self, shutdown: CancellationToken) {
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
    pub(crate) async fn watch_batons(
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
            let lifecycle = containers.lifecycle();
            let Some(governed) = lifecycle.governed(id).await? else {
                return Ok(false);
            };
            let named = {
                let _records = RECORDS.lock().await;
                let batons = lifecycle.batons().await?;
                naming(&batons, &governed.origins())
                    .is_none_or(|kept| kept.record.held().is_some_and(|held| held.names(id)))
            };
            if named || !governed.running {
                return Ok(false);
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
            if !self.names_service_container(containers, &governed).await? {
                return Ok(Restart::Skipped);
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
        let every = match lifecycle.every_governed().await {
            Ok(every) => every,
            Err(error) => {
                tracing::warn!(error = %inline(&error), "the Baton's supervisor couldn't list its Service Containers");
                return;
            }
        };
        for governed in every {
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

    async fn names_service_container(
        &self,
        containers: &ContainerRuntime,
        governed: &Governed,
    ) -> Result<bool, Error> {
        let _records = RECORDS.lock().await;
        let batons = containers.lifecycle().batons().await?;
        Ok(naming(&batons, &governed.origins())
            .and_then(|kept| kept.record.held())
            .is_some_and(|held| held.service_container() == Some(&governed.container)))
    }

    async fn restart_named(
        &self,
        governed: &Governed,
        gate: &held_back::BootGate,
    ) -> Result<Restart, Error> {
        let named = {
            let lifecycle = self.docker()?.lifecycle();
            let _records = RECORDS.lock().await;
            let batons = lifecycle.batons().await?;
            naming(&batons, &governed.origins()).cloned()
        };
        let Some(KeptBaton { birth, record }) = named else {
            return Ok(Restart::Skipped);
        };
        if !gate
            .clear_to_restart(&birth, &record, || async {
                let said = self.peers_on(&birth, &record).await;
                if let PeersSay::Skipped(listings) = &said {
                    for (holder, line) in listings {
                        let mark = PassedOverMark {
                            branch: record.branch().cloned(),
                            holder: *holder,
                            line: *line,
                        };
                        if let Err(error) = self.mark_passed_over(&birth, &mark).await {
                            tracing::warn!(?birth, error = %inline(&error), "couldn't keep the mark that a newer branch went past this Server");
                        }
                    }
                }
                said
            })
            .await
        {
            tracing::warn!(container = %governed.container, ?birth, "kept a Service Container stopped: a newer branch went past this Server");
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
            if now.running || !local.names_service_container(containers, &now).await? {
                return Ok(Restart::Skipped);
            }
            let held = {
                let _records = RECORDS.lock().await;
                let batons = lifecycle.batons().await?;
                naming(&batons, &now.origins()).cloned()
            };
            let Some(KeptBaton { record, birth }) = held else {
                return Ok(Restart::Skipped);
            };
            if Self::held_back(&birth, &record) {
                return Ok(Restart::Skipped);
            }
            let beside = lifecycle
                .active_on(&now.names(), Some(&now.container))
                .await?
                .into_iter()
                .next()
                .map(|(id, _)| id);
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

enum MarkVerdict {
    Clear(PassedOverMark<MachineIds>),
    Refuse(Why),
}

enum Why {
    Listed,
    Moved,
    Silent(String),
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
            Self::Silent(server) => format!(
                "{service} failed over past this Server, and {server} doesn't answer, so it doesn't start here. Bring {server} back, or forget it with ployz server forget {server} if it's gone for good."
            ),
        }
    }
}
