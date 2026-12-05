use ployz_core::{
    CopyRotation, DeploymentLogId, DockerVolumeName, MachineId, VolumeOrigin,
    baton::{
        BatonAsk, BatonHandRequest, BatonHanded, BatonReceipt, KeptBaton, Landing, MachineIds,
        Mount, Number, Pass, Proof, Record, To,
    },
    error_chain::inline,
};
use ployz_decide::baton::{Begin, Steps, Take, TakeRefused, begin_pass, end_pass, leaving, take};

use super::{RECORDS, refused};
use crate::{
    docker::baton_gate::named_volumes,
    machine::local_machine::{Error, LocalMachine},
    sealing_key::SealingKey,
};

impl LocalMachine {
    /// One step of a Baton across Servers.
    ///
    /// # Errors
    /// [`crate::docker::Error::BatonRefused`] naming why the step may not happen, and the
    /// error of a read or write that failed.
    pub(crate) async fn baton_hand(&self, request: BatonHandRequest) -> Result<BatonHanded, Error> {
        let key = self
            .held_sealing_key(self.record().phase())
            .ok_or_else(|| {
                refused("this Server holds no Sealing Key, so it can't hand a Baton on".to_owned())
            })?;
        match request.ask {
            BatonAsk::Pass {
                volume,
                number,
                to,
                run,
                successor,
                back,
            } => {
                self.hand_pass(
                    &key,
                    (volume, back),
                    Pass {
                        number,
                        to: To::Machine(to),
                        run,
                        volumes: successor,
                    },
                )
                .await
            }
            BatonAsk::Take { receipt, lands } => self.hand_take(&key, receipt, lands).await,
        }
    }

    async fn hand_pass(
        &self,
        key: &SealingKey,
        (volume, back): (VolumeOrigin, bool),
        pass: Pass<MachineIds>,
    ) -> Result<BatonHanded, Error> {
        let containers = self.docker()?;
        let lifecycle = containers.lifecycle();
        let _records = RECORDS.lock().await;
        let batons = lifecycle.batons().await?;
        let Some(KeptBaton { birth, record }) = batons
            .iter()
            .find(|kept| {
                named_volumes(&kept.record)
                    .iter()
                    .any(|mount| mount.volume == volume)
                    || matches!(&kept.record, Record::Passed(passed)
                        if passed.number == pass.number && passed.run == pass.run)
            })
            .cloned()
        else {
            return Err(refused(format!(
                "no Baton on this Server names Volume {volume}"
            )));
        };
        let passing = match begin_pass(Some(&record), &pass) {
            Ok(Begin::Passing(passing)) => passing,
            Ok(Begin::Answer(Record::Passed(passed))) => {
                return self.passed(key, birth, &passed);
            }
            Ok(Begin::Answer(_)) => {
                return Err(refused(format!(
                    "the pass of Baton number {} failed here; the run goes back",
                    pass.number.0
                )));
            }
            Err(refusal) => {
                return Err(refused(format!("the Baton couldn't pass: {refusal:?}")));
            }
        };
        if !back && !passing.held.started.is_empty() {
            return Err(refused(format!(
                "Baton number {} still has a copy started on it; deploy again",
                pass.number.0
            )));
        }
        if back && passing.held.served {
            return Err(refused(format!(
                "Baton number {} has a copy here that took traffic, so it stays here; deploy again",
                pass.number.0
            )));
        }
        if back && !passing.held.started.is_empty() {
            let started = passing.held.started.iter().map(|s| s.container).collect();
            let rotations = containers.observation().rotations(started).await?;
            if rotations
                .values()
                .any(|rotation| matches!(rotation, CopyRotation::In | CopyRotation::Held(_)))
            {
                return Err(refused(format!(
                    "Baton number {} has a copy here that took traffic, so it stays here; deploy again",
                    pass.number.0
                )));
            }
        }
        let names = volume_names(containers, &passing.held.volumes).await?;
        for (successor, mine) in pass.volumes.iter().zip(&passing.held.volumes) {
            if back {
                continue;
            }
            let Some((_, name)) = names.iter().find(|(origin, _)| *origin == mine.volume) else {
                return Err(refused(format!(
                    "no Container on this Server mounts Volume {}",
                    mine.volume
                )));
            };
            let unwritten = match successor.point {
                Some(point) => self
                    .take_and_prune(name, None, vec![point])
                    .await
                    .ok()
                    .and_then(|taken| taken.unwritten),
                None => None,
            };
            if successor.point.is_none() || successor.point != unwritten {
                return Err(refused(format!(
                    "Volume {name} was written after the point this pass names; pull it again"
                )));
            }
        }
        lifecycle
            .keep_baton(&birth, &Record::Passing(passing.clone()))
            .await?;
        let leaving = leaving(&passing);
        let steps = match lifecycle
            .active_on(
                &names
                    .iter()
                    .map(|(_, name)| name.clone())
                    .collect::<Vec<_>>(),
                None,
            )
            .await
        {
            Ok(active) if active.is_empty() => {
                let mut steps = Steps::Done { newest: Vec::new() };
                for (_, name) in names.iter().filter(|(origin, _)| leaving.contains(origin)) {
                    if let Err(error) = self.set_readonly(name, true).await {
                        tracing::warn!(volume = %name, error = %inline(&error), "a pass couldn't set a leaving Volume read-only");
                        steps = Steps::Failed { stopped: true };
                        break;
                    }
                }
                steps
            }
            Ok(active) => {
                tracing::warn!(?active, "a pass found copies still running");
                Steps::Failed { stopped: false }
            }
            Err(error) => {
                tracing::warn!(error = %inline(&error), "a pass couldn't list what runs");
                Steps::Failed { stopped: false }
            }
        };
        let ended = end_pass(&passing, &steps);
        lifecycle.keep_baton(&birth, &ended).await?;
        tracing::info!(?birth, ?steps, "passed the Baton to another Server");
        match ended {
            Record::Passed(passed) => self.passed(key, birth, &passed),
            Record::Held(_) | Record::Passing(_) => Err(refused(format!(
                "the pass of Baton number {} failed here; the run goes back",
                pass.number.0
            ))),
        }
    }

    fn passed(
        &self,
        key: &SealingKey,
        birth: ployz_core::baton::ServiceBirth,
        passed: &ployz_core::baton::Passed<MachineIds>,
    ) -> Result<BatonHanded, Error> {
        let receipt = passed
            .receipt()
            .and_then(|receipt| key.receipt(birth, receipt))
            .ok_or_else(|| refused("the pass made no receipt".to_owned()))?;
        Ok(BatonHanded::Passed { receipt })
    }

    async fn hand_take(
        &self,
        key: &SealingKey,
        receipt: BatonReceipt,
        lands: Vec<Landing>,
    ) -> Result<BatonHanded, Error> {
        if !key.made_receipt(&receipt) {
            return Err(refused(
                "no Server of this Cluster made that receipt".to_owned(),
            ));
        }
        let me: MachineId = self.record().id();
        let carried = &receipt.receipt;
        for landing in &lands {
            let named = carried
                .volumes
                .iter()
                .any(|mount| mount.volume == landing.origin && mount.point == Some(landing.point));
            if !named {
                return Err(refused(format!(
                    "the receipt doesn't name Volume {} at snapshot {}",
                    landing.into, landing.point
                )));
            }
        }
        let containers = self.docker()?;
        let lifecycle = containers.lifecycle();
        let landed: Vec<VolumeOrigin> = lands.iter().map(|landing| landing.origin).collect();
        let here: Vec<Mount<MachineIds>> = carried
            .volumes
            .iter()
            .filter(|mount| !landed.contains(&mount.volume))
            .cloned()
            .collect();
        let number = {
            let _records = RECORDS.lock().await;
            let batons = lifecycle.batons().await?;
            let record = batons
                .iter()
                .find(|kept| kept.birth == receipt.birth)
                .map(|kept| kept.record.clone());
            let asked = Take {
                proof: Proof::Receipt(carried.clone()),
                run: carried.run.clone(),
                me,
                service: None,
            };
            match take(record.as_ref(), &asked) {
                Ok(held) => {
                    for (_, name) in volume_names(containers, &here).await? {
                        self.set_readonly(&name, false).await?;
                    }
                    let number = held.number;
                    lifecycle
                        .keep_baton(&receipt.birth, &Record::Held(held))
                        .await?;
                    number
                }
                Err(TakeRefused::Holds { number })
                    if taken_by(record.as_ref(), carried.number.next(), &carried.run) =>
                {
                    if record
                        .as_ref()
                        .and_then(Record::held)
                        .is_some_and(|held| !held.started.is_empty())
                    {
                        return Ok(BatonHanded::Taken { number });
                    }
                    number
                }
                Err(refusal) => {
                    return Err(refused(format!("the Baton couldn't be taken: {refusal:?}")));
                }
            }
        };
        for landing in &lands {
            self.plugin
                .call::<()>(crate::volume_copy::MIRROR_LAND_ROUTE, landing)
                .await?;
        }
        for (_, name) in volume_names(containers, &here).await? {
            self.set_readonly(&name, false).await?;
        }
        tracing::info!(birth = ?receipt.birth, number = number.0, "took the Baton from another Server");
        Ok(BatonHanded::Taken { number })
    }
}

async fn volume_names(
    containers: &crate::docker::ContainerRuntime,
    volumes: &[Mount<MachineIds>],
) -> Result<Vec<(VolumeOrigin, DockerVolumeName)>, Error> {
    let governed = containers.lifecycle().every_governed().await?;
    Ok(volumes
        .iter()
        .filter_map(|mount| {
            governed
                .iter()
                .flat_map(|other| &other.volumes)
                .find(|(origin, _)| *origin == mount.volume)
                .cloned()
        })
        .collect())
}

fn taken_by(record: Option<&Record<MachineIds>>, number: Number, run: &DeploymentLogId) -> bool {
    record
        .and_then(Record::held)
        .is_some_and(|held| held.number == number && held.owner == *run)
}
