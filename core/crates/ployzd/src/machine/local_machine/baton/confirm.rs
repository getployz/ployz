use ployz_core::{
    DeploymentLogId, QualifiedService, VolumeOrigin,
    authority::{
        ConfirmationFacts, ConfirmationStep, RetireFacts, RetireStep, Signed, Timestamp,
        confirmation, retire,
    },
    baton::{
        BatonHanded, BatonStatus, BatonStatusRequest, KeptBaton, Landing, MirroredBaton, Number,
        Pass, Proof, Record, To,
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
    /// Every Baton record this Machine keeps, and the Baton the last pull stamped on each
    /// Mirror here that `request` names, its MAC checked.
    ///
    /// # Errors
    ///
    /// Returns when Docker is unavailable or the Machine store can't be read.
    pub(crate) async fn baton_status(
        &self,
        request: BatonStatusRequest,
    ) -> Result<BatonStatus, Error> {
        let batons = self.docker()?.lifecycle().batons().await?;
        let key = self.held_sealing_key(self.record().phase());
        let mut mirrors = Vec::new();
        for name in request.mirrors {
            if let (Some(key), Some(mirrored)) = (&key, self.mirrored(&name).await?)
                && key.made_stamp(&mirrored.stamped)
                && mirrored.stamped.baton.volume == name
            {
                mirrors.push(mirrored);
            }
        }
        Ok(BatonStatus {
            batons,
            mirrors,
            held_back: Self::every_held_back(),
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

    /// Take on the branch a person's confirmation begins, past the Server it names, then
    /// land each Volume it names from its Mirror here. The Service birth and the last
    /// number seen on the Server it goes past come from what this Server holds: the Baton
    /// its Mirror's home MACed at its last pull, or the pass this Server made to it.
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
        for landing in &lands {
            self.stamped_past(key, body, landing).await?;
        }
        let origins: Vec<VolumeOrigin> = body.volumes.iter().map(|volume| volume.origin).collect();
        let containers = self.docker()?;
        let lifecycle = containers.lifecycle();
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
            if lands.is_empty() {
                gave_to_skipped(kept.as_ref(), body)?;
            }
            let asked = Take {
                proof: Proof::Confirmation(body.baton(verified.digest)),
                run: confirm_run(&verified.digest),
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
            let taken_before = self
                .approvals
                .take_confirmation(verified.digest, verified.window)
                .await?;
            if taken_before && kept.as_ref().and_then(Record::held) != Some(&held) {
                return Err(refused(
                    "that confirmation was already used on this Server".to_owned(),
                ));
            }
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
        for landing in &lands {
            self.plugin.call::<()>(MIRROR_LAND_ROUTE, landing).await?;
        }
        tracing::info!(birth = ?body.birth, number = number.0, by = %verified.by, skipped = %body.skipped.machine, "took the Baton past a Server that isn't answering");
        Ok(BatonHanded::Taken { number })
    }

    /// Refuses unless the Mirror `landing` names holds a Baton its home MACed, for the
    /// confirmation's birth, as its home held it at the number the confirmation names.
    async fn stamped_past(
        &self,
        key: &SealingKey,
        body: &ConfirmationStep,
        landing: &Landing,
    ) -> Result<(), Error> {
        let Some(mirrored) = self.mirrored(&landing.source).await? else {
            return Err(refused(format!(
                "the mirror of {} here has no record of who held it",
                landing.source
            )));
        };
        stamp_names(key, body, landing, &mirrored)
    }

    /// Pass `number` of `birth`'s Baton here to nobody: stop whatever runs on its Volumes
    /// and keep them read-only, Not in use. Nothing starts or routes. A resend answers the
    /// same.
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
        let ended = end_pass(&passing, &steps);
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

/// Refuses unless `mirrored`'s stamp is one this Cluster's key made, for the Mirror
/// `landing` names, of the confirmation's birth as its home held it at the number and
/// skipped holders the confirmation names, and its home hadn't handed it on.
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

/// Refuses a start on Volumes this Server holds unless they are the ones its pass to the
/// confirmation's skipped Server gave, at the points that pass fixed, and the skipped
/// number is the one that Server would hold.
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

fn confirm_run(digest: &ployz_core::authority::StepDigest) -> DeploymentLogId {
    let digest = digest.to_string();
    DeploymentLogId::parse(format!("confirm-{}", &digest[..16])).expect("a hex run id is valid")
}

fn retire_run(number: Number) -> DeploymentLogId {
    DeploymentLogId::parse(format!("retire-{:016x}", number.0)).expect("a hex run id is valid")
}

#[cfg(test)]
#[path = "confirm_tests.rs"]
mod tests;
