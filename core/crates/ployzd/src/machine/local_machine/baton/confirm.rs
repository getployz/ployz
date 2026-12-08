use std::collections::HashSet;

use ployz_core::{
    DeploymentLogId, QualifiedService, VolumeOrigin,
    authority::{
        ConfirmationFacts, ConfirmationStep, ConfirmedVolume, RetireFacts, RetireStep, Signed,
        Timestamp, confirmation, retire,
    },
    baton::{
        BatonHanded, BatonStatus, BatonStatusRequest, KeptBaton, Landing, MirroredBaton, Number,
        Pass, Passed, Passing, Proof, Record, To,
    },
    error_chain::inline,
};
use ployz_decide::baton::{Begin, Steps, Take, TakeRefused, begin_pass, end_pass, take};

use super::{RECORDS, refused};
use crate::{
    docker::baton_gate::named_volumes,
    machine::local_machine::{Error, LocalMachine},
    sealing_key::SealingKey,
    volume_copy::{MIRROR_BATON_ROUTE, MIRROR_LAND_ROUTE, MirrorBatonRequest},
};

impl LocalMachine {
    pub(crate) async fn baton_status(
        &self,
        request: BatonStatusRequest,
    ) -> Result<BatonStatus, Error> {
        let lifecycle = self.docker()?.lifecycle();
        let batons = lifecycle.batons().await?;
        let mut running = Vec::new();
        for kept in &batons {
            if let Some(container) = kept
                .record
                .held()
                .and_then(ployz_core::baton::Held::service_container)
                && lifecycle
                    .governed(container)
                    .await?
                    .is_some_and(|governed| governed.running)
            {
                running.push(kept.birth.clone());
            }
        }
        let key = self.held_sealing_key(self.record().phase());
        let mut mirrors = Vec::new();
        for name in request.mirrors {
            if let (Some(key), Some(mut mirrored)) = (&key, self.mirrored(&name).await?)
                && key.made_stamp(&mirrored.stamped)
                && mirrored.stamped.baton.volume == name
            {
                if mirrored
                    .fence
                    .as_ref()
                    .is_some_and(|fence| !key.made_stamp(fence))
                {
                    mirrored.fence = None;
                }
                mirrors.push(mirrored);
            }
        }
        Ok(BatonStatus {
            batons,
            mirrors,
            held_back: Self::every_held_back(),
            running,
        })
    }

    async fn mirrored(
        &self,
        name: &ployz_core::DockerVolumeName,
    ) -> Result<Option<MirroredBaton>, Error> {
        Ok(self
            .plugin
            .call(
                MIRROR_BATON_ROUTE,
                &MirrorBatonRequest { name: name.clone() },
            )
            .await?)
    }

    pub(super) async fn hand_confirm(
        &self,
        key: &SealingKey,
        step: &Signed<ConfirmationStep>,
    ) -> Result<BatonHanded, Error> {
        let record = self.record();
        let trusted = record.trusted_keys();
        let me = record.id();
        let facts = ConfirmationFacts {
            trusted: &trusted,
            cluster: self.cluster_key(record.phase()),
            machine: me,
            now: self.approvals.observed_now(Timestamp::now).await?,
        };
        let verified = confirmation::verify(step, &facts).map_err(Error::ConfirmationRefused)?;
        let body = &verified.step;
        let lands: Vec<Landing> = body
            .volumes
            .iter()
            .filter_map(|volume| {
                let mirror = volume.mirror.as_ref()?;
                Some(Landing {
                    source: mirror.of.clone(),
                    slot: mirror.slot,
                    into: volume.name.clone(),
                    origin: volume.origin,
                    point: volume.point,
                })
            })
            .collect();
        if !lands.is_empty() && lands.len() != body.volumes.len() {
            return Err(refused(
                "a start past a Server that isn't answering lands every volume from a mirror, or none".to_owned(),
            ));
        }
        let origins: Vec<VolumeOrigin> = body.volumes.iter().map(|volume| volume.origin).collect();
        let containers = self.docker()?;
        let lifecycle = containers.lifecycle();
        let answers = lands.is_empty() && self.answers(body.skipped.machine).await;
        let failover = if answers {
            self.record_on(body.skipped.machine, &body.birth).await
        } else {
            None
        };
        let number = {
            let _records = RECORDS.lock().await;
            let batons = lifecycle.batons().await?;
            if batons.iter().any(|kept| {
                kept.birth != body.birth
                    && named_volumes(&kept.record)
                        .iter()
                        .any(|mount| origins.contains(&mount.volume))
            }) {
                return Err(refused(
                    "another Service's Baton names these volumes here".to_owned(),
                ));
            }
            let kept = batons
                .iter()
                .find(|kept| kept.birth == body.birth)
                .map(|kept| kept.record.clone());
            let taken = taken_by(kept.as_ref(), &verified.digest);
            if !taken {
                confirmation::target_past_closed(body, kept.as_ref())
                    .map_err(Error::ConfirmationRefused)?;
            }
            if lands.is_empty() {
                start_anyway_past(
                    kept.as_ref(),
                    body,
                    &verified.digest,
                    (answers, failover.as_ref()),
                )?;
                if !taken {
                    for volume in &body.volumes {
                        self.still_at(volume).await?;
                    }
                }
            } else if !taken {
                for landing in &lands {
                    self.stamped_past(key, body, landing).await?;
                }
            }
            let asked = Take {
                proof: Proof::Confirmation(body.baton(verified.digest)),
                run: ployz_core::baton::confirmation_run(&verified.digest),
                me,
                service: Some(QualifiedService::new(
                    body.namespace.clone(),
                    body.service.clone(),
                )),
            };
            let held = match take(kept.as_ref(), &asked) {
                Ok(held) => held,
                Err(TakeRefused::Spent) => {
                    return match kept.as_ref().and_then(Record::held) {
                        Some(held) => Ok(BatonHanded::Taken {
                            number: held.number,
                        }),
                        None => Err(refused(
                            "that confirmation was already used on this Server".to_owned(),
                        )),
                    };
                }
                Err(refusal) => {
                    return Err(refused(format!(
                        "the confirmation couldn't take the Baton: {refusal:?}"
                    )));
                }
            };
            spent_before(
                &self.approvals,
                (verified.digest, verified.window),
                || async {
                    for landing in &lands {
                        self.plugin.call::<()>(MIRROR_LAND_ROUTE, landing).await?;
                    }
                    Ok(())
                },
            )
            .await?;
            if lands.is_empty() {
                for volume in &body.volumes {
                    self.set_readonly(&volume.name, false).await?;
                }
            }
            let number = held.number;
            lifecycle
                .keep_baton(&body.birth, &Record::Held(held))
                .await?;
            number
        };
        tracing::info!(birth = ?body.birth, number = number.0, by = %verified.by, skipped = %body.skipped.machine, "took the Baton past a Server that isn't answering");
        Ok(BatonHanded::Taken { number })
    }

    async fn stamped_past(
        &self,
        key: &SealingKey,
        body: &ConfirmationStep,
        landing: &Landing,
    ) -> Result<(), Error> {
        let mirrored = match self.mirrored(&landing.source).await? {
            Some(mirrored) => Some(mirrored),
            None => self.mirrored(&landing.into).await?,
        };
        let Some(mirrored) = mirrored else {
            return Err(refused(format!(
                "the mirror of {} here has no record of who held it",
                landing.source
            )));
        };
        stamp_names(key, body, landing, &mirrored)
    }

    async fn still_at(&self, volume: &ConfirmedVolume) -> Result<(), Error> {
        let view: ployz_core::VolumeCopyView = self
            .plugin
            .call(
                crate::volume_copy::VOLUME_INSPECT_ROUTE,
                &ployz_core::InspectVolumeCopyRequest {
                    name: volume.name.clone(),
                    prove: false,
                },
            )
            .await?;
        let Some(ployz_core::VolumeCopy::Root { origin, newest, .. }) = view.copy else {
            return Err(refused(format!(
                "{} here holds no data the confirmation can start from",
                volume.name
            )));
        };
        if origin != Some(volume.origin) {
            return Err(refused(format!(
                "{} here holds other data than the confirmation names",
                volume.name
            )));
        }
        let listed = self
            .list_snapshots(ployz_core::baton::ListSnapshotsRequest {
                name: volume.name.clone(),
            })
            .await?;
        let points: Vec<_> = listed
            .snapshots
            .iter()
            .map(|listed| (listed.guid, listed.created_unix_seconds))
            .chain(
                newest
                    .iter()
                    .map(|newest| (newest.guid, newest.created_unix_seconds)),
            )
            .collect();
        if !taken_when(&points, volume) {
            return Err(refused(format!(
                "{} here isn't at the point the confirmation names; confirm again",
                volume.name
            )));
        }
        Ok(())
    }

    pub(super) async fn hand_retire(
        &self,
        step: &Signed<RetireStep>,
    ) -> Result<BatonHanded, Error> {
        let record = self.record();
        let trusted = record.trusted_keys();
        let facts = RetireFacts {
            trusted: &trusted,
            cluster: self.cluster_key(record.phase()),
            machine: record.id(),
            now: self.approvals.observed_now(Timestamp::now).await?,
        };
        let (body, _) = retire::verify(step, &facts).map_err(Error::RetireRefused)?;
        let birth = &body.birth;
        let number = Number(body.number);
        let containers = self.docker()?;
        let lifecycle = containers.lifecycle();
        let _records = RECORDS.lock().await;
        let batons = lifecycle.batons().await?;
        let Some(KeptBaton { record, .. }) = batons.iter().find(|kept| kept.birth == *birth) else {
            return Err(refused(
                "this Server keeps no Baton of that Service".to_owned(),
            ));
        };
        retire_on_line(record, &body)?;
        let pass = Pass {
            number,
            to: To::Nobody,
            run: retire_run(number),
            volumes: Vec::new(),
            signed: false,
        };
        let passing = match begin_pass(Some(record), &pass) {
            Ok(Begin::Passing(passing)) => passing,
            Ok(Begin::Answer(Record::Passed(_))) => return Ok(BatonHanded::Retired { number }),
            Ok(Begin::Answer(_)) => {
                return Err(refused("the Retire failed here; retire again".to_owned()));
            }
            Err(refusal) => {
                return Err(refused(format!("the Baton couldn't retire: {refusal:?}")));
            }
        };
        lifecycle
            .keep_baton(birth, &Record::Passing(passing.clone()))
            .await?;
        let origins: Vec<VolumeOrigin> = passing
            .held
            .volumes
            .iter()
            .map(|mount| mount.volume)
            .collect();
        let mut names = Vec::new();
        let mut stopped = true;
        for governed in lifecycle.every_governed().await? {
            if !governed
                .origins()
                .iter()
                .any(|origin| origins.contains(origin))
            {
                continue;
            }
            for (origin, name) in &governed.volumes {
                if origins.contains(origin) && !names.contains(name) {
                    names.push(name.clone());
                }
            }
            if governed.running
                && let Err(error) = lifecycle.stop_stray(&governed.container).await
            {
                tracing::warn!(container = %governed.container, error = %inline(&error), "a Retire couldn't stop a copy");
                stopped = false;
            }
        }
        for (name, managed) in containers.volumes().in_namespace(&birth.namespace).await? {
            if managed
                && !names.contains(&name)
                && self
                    .root_origin(&name)
                    .await
                    .is_some_and(|origin| origins.contains(&origin))
            {
                names.push(name);
            }
        }
        let steps = match lifecycle.active_on(&names, None).await {
            Ok(active) if active.is_empty() && stopped => {
                let mut steps = Steps::Done { newest: Vec::new() };
                for name in &names {
                    if let Err(error) = self.set_readonly(name, true).await {
                        tracing::warn!(volume = %name, error = %inline(&error), "a Retire couldn't set a Volume read-only");
                        steps = Steps::Failed { stopped: true };
                    }
                }
                steps
            }
            Ok(_) | Err(_) => Steps::Failed { stopped: false },
        };
        let ended = retired(&passing, &steps);
        lifecycle.keep_baton(birth, &ended).await?;
        tracing::info!(
            ?birth,
            number = number.0,
            ?steps,
            "retired a Baton a confirmation went past"
        );
        match ended {
            Record::Passed(_) => Ok(BatonHanded::Retired { number }),
            Record::Held(_) | Record::Passing(_) => Err(refused(
                "the Retire couldn't stop everything on the service's volumes; retire again"
                    .to_owned(),
            )),
        }
    }
}

fn stamp_names(
    key: &SealingKey,
    body: &ConfirmationStep,
    landing: &Landing,
    mirrored: &MirroredBaton,
) -> Result<(), Error> {
    let stamp = &mirrored.stamped.baton;
    let skipped_before: Vec<_> = body
        .before
        .iter()
        .map(|holder| (holder.machine, holder.number))
        .collect();
    let stamped_before: Vec<_> = stamp
        .skipped
        .iter()
        .map(|holder| (holder.machine, holder.number.0))
        .collect();
    if !key.made_stamp(&mirrored.stamped)
        || stamp.volume != landing.source
        || stamp.slot != landing.slot
    {
        return Err(refused(format!(
            "the mirror of {}'s record of who held it isn't one this Cluster made",
            landing.source
        )));
    }
    if stamp.birth != body.birth
        || stamp.home != body.skipped.machine
        || stamp.number != Number(body.skipped.number)
        || stamped_before != skipped_before
    {
        return Err(refused(format!(
            "the mirror of {} last copied another Server or service than the confirmation names; confirm again",
            landing.source
        )));
    }
    let taken_at = body
        .volumes
        .iter()
        .find(|volume| volume.name == landing.into)
        .map(|volume| volume.taken_at.as_millis());
    let at_point = mirrored.newest.as_ref().is_some_and(|newest| {
        newest.guid == landing.point
            && u64::try_from(newest.created_unix_seconds)
                .ok()
                .and_then(|seconds| seconds.checked_mul(1000))
                == taken_at
    });
    if !at_point || stamp.point != landing.point || mirrored.origin != Some(stamp.origin) {
        return Err(refused(format!(
            "the mirror of {} here isn't at the point the confirmation names; confirm again",
            landing.source
        )));
    }
    if let Some(fence) = &mirrored.fence
        && key.made_stamp(fence)
        && fence.baton.birth == stamp.birth
        && fence.baton.passed.is_some()
    {
        return Err(refused(format!(
            "{} let this Service go after its mirror's last full pull; confirm again",
            stamp.home
        )));
    }
    if let Some(passed) = &stamp.passed {
        return Err(refused(match passed {
            To::Machine(to) => format!(
                "{} handed this Service to {to} before its mirror's last pull; confirm a start past {to} instead",
                stamp.home
            ),
            To::Itself | To::Nobody => format!(
                "{} let this Service go before its mirror's last pull",
                stamp.home
            ),
        }));
    }
    Ok(())
}

async fn spent_before<F: Future<Output = Result<(), Error>>>(
    approvals: &crate::machine::local_machine::ConsumptionLog,
    (digest, window): (
        ployz_core::authority::StepDigest,
        ployz_core::authority::ConfirmationWindow,
    ),
    then: impl FnOnce() -> F,
) -> Result<(), Error> {
    approvals.take_confirmation(digest, window).await?;
    then().await
}

fn taken_when(points: &[(ployz_core::SnapshotGuid, i64)], volume: &ConfirmedVolume) -> bool {
    points.iter().any(|(guid, created)| {
        *guid == volume.point
            && u64::try_from(*created)
                .ok()
                .and_then(|seconds| seconds.checked_mul(1000))
                == Some(volume.taken_at.as_millis())
    })
}

fn retired(
    passing: &Passing<ployz_core::baton::MachineIds>,
    steps: &Steps<ployz_core::baton::MachineIds>,
) -> Record<ployz_core::baton::MachineIds> {
    match end_pass(passing, steps) {
        Record::Passed(passed) => Record::Passed(Passed {
            gave: passing
                .held
                .volumes
                .iter()
                .map(|mount| mount.volume)
                .collect(),
            ..passed
        }),
        other @ (Record::Held(_) | Record::Passing(_)) => other,
    }
}

fn taken_by(
    kept: Option<&Record<ployz_core::baton::MachineIds>>,
    digest: &ployz_core::authority::StepDigest,
) -> bool {
    matches!(kept, Some(Record::Held(held)) if held.branch.as_ref() == Some(digest))
}

fn start_anyway_past(
    kept: Option<&Record<ployz_core::baton::MachineIds>>,
    body: &ConfirmationStep,
    digest: &ployz_core::authority::StepDigest,
    (answers, failover): (bool, Option<&Record<ployz_core::baton::MachineIds>>),
) -> Result<(), Error> {
    if taken_by(kept, digest) {
        return Ok(());
    }
    if let Some(Record::Passed(retired)) = kept
        && retired.successor.is_none()
    {
        if !failover.is_some_and(|failover| failover_retired(failover, body)) {
            return Err(refused(format!(
                "this Server's copy was retired, so it starts again only once the failover on {} is retired too. Retire it there, then start anyway again",
                body.skipped.machine
            )));
        }
        if let Some(Record::Passed(failover)) = failover
            && !ployz_decide::baton::last_writer(&failover.skipped, &body.target)
        {
            return Err(refused(
                "another Server ran the service after this one, so this Server's copy may be older than its last data; it doesn't start anyway".to_owned(),
            ));
        }
        return retired_on(retired, body);
    }
    if answers {
        return Err(refused(format!(
            "{} answers, so there is nothing to start past; deploy instead",
            body.skipped.machine
        )));
    }
    gave_to_skipped(kept, body)
}

fn failover_retired(
    failover: &Record<ployz_core::baton::MachineIds>,
    body: &ConfirmationStep,
) -> bool {
    let Record::Passed(passed) = failover else {
        return false;
    };
    let before: Vec<_> = body
        .before
        .iter()
        .map(|holder| (holder.machine, Number(holder.number)))
        .collect();
    let skipped: Vec<_> = passed
        .skipped
        .iter()
        .map(|holder| (holder.machine, holder.number))
        .collect();
    passed.successor.is_none()
        && passed.branch.is_some()
        && passed.never_started
        && passed.number == Number(body.skipped.number)
        && skipped == before
}

fn retired_on(
    retired: &Passed<ployz_core::baton::MachineIds>,
    body: &ConfirmationStep,
) -> Result<(), Error> {
    let named: HashSet<VolumeOrigin> = body.volumes.iter().map(|volume| volume.origin).collect();
    let held: HashSet<VolumeOrigin> = retired.gave.iter().copied().collect();
    if retired.gave.is_empty() || named != held || named.len() != body.volumes.len() {
        return Err(refused(
            "this Server held the service on other volumes than the confirmation names; confirm again"
                .to_owned(),
        ));
    }
    Ok(())
}

fn gave_to_skipped(
    kept: Option<&Record<ployz_core::baton::MachineIds>>,
    body: &ConfirmationStep,
) -> Result<(), Error> {
    let Some(Record::Passed(passed)) = kept else {
        return Err(refused(
            "this Server didn't hand this Service on, so it has nothing to start past".to_owned(),
        ));
    };
    let gave = passed.gave.len() == passed.volumes.len()
        && passed.gave.len() == body.volumes.len()
        && body.volumes.iter().all(|volume| {
            passed
                .gave
                .iter()
                .zip(&passed.volumes)
                .any(|(origin, given)| {
                    *origin == volume.origin && given.point == Some(volume.point)
                })
        });
    let before: Vec<_> = body
        .before
        .iter()
        .map(|holder| (holder.machine, Number(holder.number)))
        .collect();
    let skipped: Vec<_> = passed
        .skipped
        .iter()
        .map(|holder| (holder.machine, holder.number))
        .collect();
    if passed.successor != Some(body.skipped.machine)
        || passed.number.next() != Number(body.skipped.number)
        || skipped != before
        || !gave
    {
        return Err(refused(
            "this Server handed the service to another Server or on other volumes than the confirmation names; confirm again"
                .to_owned(),
        ));
    }
    Ok(())
}

fn retire_on_line(
    kept: &Record<ployz_core::baton::MachineIds>,
    body: &RetireStep,
) -> Result<(), Error> {
    if kept.branch() != body.branch.as_ref() {
        return Err(refused(
            "this Server has taken the line again since that Retire was signed; retire again"
                .to_owned(),
        ));
    }
    if body.never_started && !ployz_decide::baton::never_started(kept) {
        return Err(refused(
            "the service started on this Server since you checked, so it holds the newest data; check again".to_owned(),
        ));
    }
    Ok(())
}

fn retire_run(number: Number) -> DeploymentLogId {
    DeploymentLogId::parse(format!("retire-{:016x}", number.0)).expect("a hex run id is valid")
}

#[cfg(test)]
#[path = "confirm_tests.rs"]
mod tests;
