//! The owner's Restore of a stop-first hand-off.
//!
//! A run that held an In copy for a stop-first replacement marked the copy with its new
//! copy's slot. A Restore of that run refuses the run's later effects on the Service under
//! the Service's claim, waits out the create under way, and then takes each marked copy
//! back one [`next`] step at a time. Every step takes its own claims, as the same want
//! from a caller would, so the Restore never holds the Service's claim across work that
//! takes it again. A step on the old copy acts only while its mark stands: a person's stop
//! or an Out ends the mark under the same claim, and no Restore starts the copy again.
//!
//! The mark goes when the Restore ends for the copy. A restart before then leaves it, with
//! the run refused, and the daemon finishes that Restore when it starts.

use futures_util::future::BoxFuture;
use ployz_core::{
    AnonymousVolumes, ContainerId, ContainerLocator, ContainerWant, Drain, EnsuredContainer,
    HandoffOutcome, HandoffRestored, HandoffsRestored, HealthVerdict, ManagementScope,
    RestoreHandoffRequest, RestoreStep, ServerPhase,
};
use ployz_decide::handoff::{InSlot, Next, Seen, next};
use ployz_decide::rotation::RotationWant;

use super::{ContainerStep, Error, LocalMachine, is_running, starts_provisioned_holder};
use crate::docker::Handoff;
use crate::machine::local_machine::{Call, Caller};

impl LocalMachine {
    /// Restore the copies `run` handed off to a stop-first replacement of `service` on
    /// this Machine, refusing the run's later effects on the Service first.
    ///
    /// # Errors
    ///
    /// Returns when the caller's access no longer holds, or Docker or the Machine database
    /// cannot be read. A hand-off still open then is picked up by a resend.
    pub(crate) async fn restore_handoff(
        &self,
        request: RestoreHandoffRequest,
    ) -> Result<HandoffsRestored, Error> {
        let RestoreHandoffRequest { run, service } = request;
        crate::progress::phase(ServerPhase::Rotating);
        let open = self
            .finish_service(&service.clone(), move |local| async move {
                Ok(local
                    .docker()?
                    .lifecycle()
                    .refuse_run(&run, &service)
                    .await?)
            })
            .await?;
        self.wait_for_creates().await;
        let mut copies = Vec::with_capacity(open.len());
        for handoff in open {
            let old = handoff.old;
            let outcome = self.restore_copy(handoff).await?;
            copies.push(HandoffRestored { old, outcome });
        }
        Ok(HandoffsRestored { copies })
    }

    /// Finish each Restore a restart cut off, as an Operator's: every start in it is checked
    /// as an Operator's is.
    pub(crate) async fn resume_restores(&self) {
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
        let local = self
            .clone()
            .at(Call::new(Caller::Routed, ManagementScope::Operator, false));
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

    /// Takes one handed-off copy back. A step that fails, or leaves the copy as it was,
    /// ends the Restore of it as `Failed` once a fresh read shows no other end.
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
            .release_handoff(&handoff.old, Some(&handoff.run))
            .await?;
        Ok(outcome)
    }

    /// One step of the Restore of `handoff`, boxed out of the loop's frame: each is as
    /// large as an ensure.
    fn step<'a>(
        &'a self,
        act: Act,
        handoff: &'a Handoff,
    ) -> BoxFuture<'a, Result<EnsuredContainer, Error>> {
        match act {
            Act::TakeOut(replacement) => Box::pin(self.rotate(
                ContainerLocator::Id(replacement),
                RotationWant::Out { allow_empty: true },
                None,
                None,
            )),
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
            )),
            Act::Start => Box::pin(self.start_handed_off(handoff)),
            Act::BringIn => Box::pin(self.restore_in(handoff.old, handoff.run.clone())),
        }
    }

    /// What the Restore of `handoff` does next.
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
                    Seen {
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

    /// Starts the handed-off copy under its Service's claim, holding the switch as any
    /// start of a copy that mounts a Provisioned Volume does, and only while the hand-off
    /// stands and nothing holds the replacement's slot.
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
                local.start_checked(containers, &started.old).await?;
                Ok(None)
            })
            .await?;
        let now = super::redacted(self.container_now(&locator).await?);
        Ok(match refusal {
            None => EnsuredContainer::Ensured {
                now,
                health: None,
                verified: None,
            },
            Some(why) => EnsuredContainer::Refused {
                now,
                refusal: super::refuse(ployz_core::ContainerRefusalReason::RotationMismatch, why),
            },
        })
    }
}

/// A step a Restore takes.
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
