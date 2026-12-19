use futures_util::future::BoxFuture;
use ployz_core::{
    AnonymousVolumes, ContainerId, ContainerLocator, ContainerWant, Drain, EnsuredContainer,
    HandoffOutcome, HandoffRestored, HandoffsRestored, HealthVerdict, RestoreHandoffRequest,
    RestoreStep, ServerPhase,
};
use ployz_decide::handoff::{InSlot, Next, OldCopy, next};
use tracing::Instrument as _;

use super::{ContainerStep, Error, LocalMachine, is_running, starts_provisioned_holder};
use crate::docker::Handoff;
use crate::machine::local_machine::{Call, Caller, Scope};

impl LocalMachine {
    pub async fn restore_handoff(
        &self,
        request: RestoreHandoffRequest,
    ) -> Result<HandoffsRestored, Error> {
        let RestoreHandoffRequest {
            run,
            service,
            service_id,
            ..
        } = request;
        crate::progress::phase(ServerPhase::Rotating);
        let keys = match service_id {
            Some(service_id) => vec![ployz_core::ServiceKey::new(
                service.namespace.clone(),
                service_id,
            )],
            // An older client names only the route: refuse the run for every Service whose
            // copies here route under it.
            None => self.keys_routed_as(&service).await?,
        };
        let local = self.clone();
        tokio::spawn(
            crate::progress::carried(async move {
                let mut open = Vec::new();
                for key in keys {
                    let run = run.clone();
                    open.extend(
                        local
                            .finish_service(&key.clone(), move |turn| async move {
                                Ok(turn.docker()?.lifecycle().refuse_run(&run, &key).await?)
                            })
                            .await?,
                    );
                }
                let restorer = match local.scope_now() {
                    Ok(Scope::Full(full)) if full.caller() == Caller::LocalSocket => local,
                    _ => local.at(Call::daemon_for_operator()),
                };
                restorer.wait_for_creates().await;
                let mut copies = Vec::with_capacity(open.len());
                for handoff in open {
                    let old = handoff.old;
                    let outcome = restorer.restore_copy(handoff).await?;
                    copies.push(HandoffRestored { old, outcome });
                }
                Ok(HandoffsRestored { copies })
            })
            .in_current_span(),
        )
        .await?
    }

    /// The Services whose copies on this Machine route under `service`.
    async fn keys_routed_as(
        &self,
        service: &ployz_core::QualifiedService,
    ) -> Result<Vec<ployz_core::ServiceKey>, Error> {
        let mut keys = self
            .docker()?
            .lifecycle()
            .list_managed(&self.record().id())
            .await?
            .into_iter()
            .filter(|copy| copy.identity() == *service)
            .map(|copy| copy.service_key())
            .collect::<Vec<_>>();
        keys.sort();
        keys.dedup();
        Ok(keys)
    }

    pub async fn resume_restores(&self) {
        let Ok(containers) = self.docker() else {
            return;
        };
        let open = match containers.observation().restoring().await {
            Ok(open) => open,
            Err(error) => {
                tracing::warn!(
                    error = %ployz_core::error_chain::inline(&error),
                    "could not read the Restores a restart cut off; a resent Restore finishes them"
                );
                return;
            }
        };
        let local = self.clone().at(Call::daemon_for_operator());
        for handoff in open {
            let (old, run) = (handoff.old, handoff.run.clone());
            match local.restore_copy(handoff).await {
                Ok(outcome) => {
                    tracing::info!(container = %old, %run, ?outcome, "finished a Restore a restart cut off");
                }
                Err(error) => tracing::warn!(
                    container = %old,
                    %run,
                    error = %ployz_core::error_chain::inline(&error),
                    "could not finish a Restore a restart cut off; a resent Restore finishes it"
                ),
            }
        }
    }

    async fn restore_copy(&self, handoff: Handoff) -> Result<HandoffOutcome, Error> {
        let mut last: Option<(Act, Option<String>)> = None;
        let outcome = loop {
            let act = match self.handoff_next(&handoff).await? {
                Next::Restored => break HandoffOutcome::Restored,
                Next::Released => break HandoffOutcome::Released,
                Next::KeepReplacement(replacement) => {
                    break HandoffOutcome::KeptReplacement { replacement };
                }
                Next::OldGone => {
                    break HandoffOutcome::Failed {
                        step: RestoreStep::StartOld,
                        message: "the old copy is gone".to_owned(),
                    };
                }
                Next::SlotTaken(_) => {
                    break HandoffOutcome::Failed {
                        step: RestoreStep::RemoveReplacement,
                        message: "another run's copy holds the replacement's slot".to_owned(),
                    };
                }
                Next::TakeOutReplacement(replacement) => Act::TakeOut(replacement),
                Next::RemoveReplacement {
                    replacement,
                    routed,
                } => Act::Remove {
                    replacement,
                    routed,
                },
                Next::StartOld => Act::Start,
                Next::BringOldIn => Act::BringIn,
            };
            if let Some((before, failure)) = last.take()
                && (failure.is_some() || before == act)
            {
                break HandoffOutcome::Failed {
                    step: before.step(),
                    message: failure.unwrap_or_else(|| "the step did not take effect".to_owned()),
                };
            }
            let answer = self.step(act, &handoff).await;
            let failure = match answer {
                Ok(EnsuredContainer::Refused { refusal, .. }) => Some(refusal.message),
                Ok(EnsuredContainer::Ensured {
                    health: Some(HealthVerdict::Failed { .. }),
                    ..
                }) => Some("the old copy failed its health check".to_owned()),
                Ok(EnsuredContainer::Ensured {
                    health: Some(HealthVerdict::TimedOut { .. }),
                    ..
                }) => Some("the old copy didn't turn healthy in time".to_owned()),
                Ok(EnsuredContainer::Ensured { .. }) => None,
                Err(error) => Some(ployz_core::error_chain::inline(&error)),
            };
            last = Some((act, failure));
        };
        self.docker()?
            .lifecycle()
            .end_handoff(&handoff.old, &handoff.run)
            .await?;
        Ok(outcome)
    }

    fn step<'a>(
        &'a self,
        act: Act,
        handoff: &'a Handoff,
    ) -> BoxFuture<'a, Result<EnsuredContainer, Error>> {
        match act {
            Act::TakeOut(replacement) => {
                Box::pin(self.take_out_replacement(replacement, handoff.old, handoff.run.clone()))
            }
            Act::Remove {
                replacement,
                routed,
            } => Box::pin(self.ensure_docker(
                ContainerWant::Gone {
                    container: ContainerLocator::Id(replacement),
                    drain: if routed { Drain::DEFAULT } else { Drain::NONE },
                    anonymous_volumes: AnonymousVolumes::keep(),
                },
                None,
                Some(handoff.clone()),
            )),
            Act::Start => Box::pin(self.start_handed_off(handoff)),
            Act::BringIn => Box::pin(self.restore_in(handoff.old, handoff.run.clone())),
        }
    }

    async fn handoff_next(&self, handoff: &Handoff) -> Result<Next<ContainerId>, Error> {
        let containers = self.docker()?;
        let marked = containers
            .observation()
            .handoff(&handoff.old)
            .await?
            .is_some_and(|now| now.run == handoff.run);
        let seen = |now: &ployz_core::ContainerNow| {
            now.present().map(|observed| {
                (
                    OldCopy {
                        rotation: observed.rotation().clone(),
                        running: is_running(&observed.runtime),
                    },
                    observed.container_id,
                    observed.deploy_label(),
                )
            })
        };
        let old = seen(
            &self
                .container_now(&ContainerLocator::Id(handoff.old))
                .await?,
        );
        let in_slot = seen(
            &self
                .container_now(&ContainerLocator::Key(handoff.slot.clone()))
                .await?,
        )
        .map(|(copy, id, label)| InSlot {
            id,
            rotation: copy.rotation,
            made_by_run: label.as_ref() == Some(&handoff.run),
        });
        Ok(next(
            &handoff.run,
            marked,
            old.as_ref().map(|(copy, _, _)| copy),
            in_slot.as_ref(),
        ))
    }

    async fn start_handed_off(&self, handoff: &Handoff) -> Result<EnsuredContainer, Error> {
        let locator = ContainerLocator::Id(handoff.old);
        let now = self.container_now(&locator).await?;
        let switch = if !self.in_switch.held()
            && starts_provisioned_holder(&ContainerStep::Start(handoff.old), &now)
        {
            Some(self.lock_switch().await?)
        } else {
            None
        };
        let started = handoff.clone();
        let refusal = self
            .finish_service(&handoff.service, move |local| async move {
                let _switch = switch;
                let containers = local.docker()?;
                let ended = containers
                    .observation()
                    .handoff(&started.old)
                    .await?
                    .is_none_or(|now| now.run != started.run);
                if ended {
                    return Ok(Some(
                        "the hand-off ended before the Restore started the copy",
                    ));
                }
                if containers
                    .lifecycle()
                    .inspect_slot(&local.record().id(), &started.slot)
                    .await?
                    .is_some()
                {
                    return Ok(Some("a copy came into the replacement's slot"));
                }
                local
                    .start_kept(containers, &started.old, Some(&started.run))
                    .await?;
                Ok(None)
            })
            .await?;
        let now = super::redacted(self.container_now(&locator).await?);
        Ok(match refusal {
            None => EnsuredContainer::Ensured {
                now,
                health: None,
                verified: None,
                rotation_written: false,
            },
            Some(why) => EnsuredContainer::Refused {
                now,
                refusal: super::refuse(ployz_core::ContainerRefusalReason::RotationMismatch, why),
            },
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Act {
    TakeOut(ContainerId),
    Remove {
        replacement: ContainerId,
        routed: bool,
    },
    Start,
    BringIn,
}

impl Act {
    fn step(self) -> RestoreStep {
        match self {
            Self::TakeOut(_) | Self::Remove { .. } => RestoreStep::RemoveReplacement,
            Self::Start => RestoreStep::StartOld,
            Self::BringIn => RestoreStep::BringOldIn,
        }
    }
}
