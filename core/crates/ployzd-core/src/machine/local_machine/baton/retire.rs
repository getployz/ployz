use ployz_core::{
    DeploymentLogId, VolumeOrigin,
    authority::{RetireFacts, RetireStep, Signed, retire},
    baton::{
        BatonHanded, BatonStatus, BatonStatusRequest, KeptBaton, MirroredBaton, Number, Pass,
        Passed, Passing, Record, To,
    },
    error_chain::inline,
};
use ployz_decide::baton::{Begin, Steps, begin_pass, end_pass};

use super::{RECORDS, refused};
use crate::{
    machine::local_machine::{Error, LocalMachine},
    volume_copy::{MIRROR_BATON_ROUTE, MirrorBatonRequest},
};

impl LocalMachine {
    pub async fn baton_status(&self, request: BatonStatusRequest) -> Result<BatonStatus, Error> {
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

    pub(super) async fn hand_retire(
        &self,
        step: &Signed<RetireStep>,
    ) -> Result<BatonHanded, Error> {
        let clock = self.approval_clock(step).await?;
        let facts = RetireFacts {
            trusted: &clock.trusted,
            cluster: clock.cluster,
            machine: self.record().id(),
            now: clock.now,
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
#[path = "retire_tests.rs"]
mod tests;
