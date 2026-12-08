//! The owner's half of serving rotation. A copy's rotation moves only here, along
//! [`CopyRotation::edge`]. Each want is checked before any effect, and again under
//! the Service's claim right before the write, against the rotation this Machine
//! recorded. Every rotation write, start, stop and removal of the Service's copies on
//! this Machine takes that claim, so a write waits only on its own Service's work.
//! Replicated rows from other Machines are read before the claim and only narrow what
//! it does, but they lag: an Out written on another Machine is invisible here until it
//! replicates. So `LastIn` marks its copy leaving under the claim, just before the
//! turn, then asks each remote sibling's owner, and counts a sibling only if its owner
//! answers that it is In and not leaving. Of two Outs racing on the last two copies,
//! each marks before it asks, so at least one sees the other's mark and refuses.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::{TryFutureExt, future::join_all};

use ployz_core::{
    Asked, ContainerId, ContainerKind, ContainerLocator, ContainerNow, ContainerObservation,
    ContainerRefusal, ContainerRefusalReason, ContainerRuntimeObservation, ContainerWant,
    CopyRotation, DeploymentLogId, EnsuredContainer, Gen, HealthVerdict, LastInRefused, MachineId,
    QualifiedService, ResolvedServiceSpec, RunRotation, RunTarget, SlotKey,
};
use ployz_decide::handoff::{self, RunEffect};
use ployz_decide::rotation::{Checked, RotationWant, decide};

use super::{AdmittedSpec, Error, LocalMachine, ServiceTurn, not_found_refusal, redacted, refuse};
use crate::docker::{Handoff, published_spec};
use crate::live_routes::Heard;
use crate::mesh_peer::{confirmed_row, supersedes};
use crate::route_acks::Membership;

/// A copy not created yet has no id.
#[derive(Clone, Debug)]
struct CopyState {
    id: Option<ContainerId>,
    service: QualifiedService,
    r#gen: Gen,
    rotation: CopyRotation,
    spec: ResolvedServiceSpec,
    created_by_run: Option<DeploymentLogId>,
}

impl CopyState {
    fn of(observed: &ContainerObservation) -> Self {
        Self {
            id: Some(observed.container_id),
            service: observed.identity(),
            r#gen: observed.copy_gen(),
            rotation: observed.rotation().clone(),
            spec: observed.resolved_spec.clone(),
            created_by_run: observed.deploy_label(),
        }
    }
}

enum HandoffWrite {
    None,
    Mark(Handoff),
    WhileHandedOff {
        old: ContainerId,
        run: DeploymentLogId,
    },
}

struct RouteReads {
    heard: BTreeMap<MachineId, Heard>,
    membership: Membership,
    named: Vec<ContainerObservation>,
}

/// Read before the turn. Only this copy's rotation and this Machine's copies are
/// read again under it.
enum GuardReads {
    None,
    /// Every copy's row, for the OlderThanIn guard, and the full spec each remote newer
    /// sibling's owner answered with.
    NewerIn(
        Vec<ContainerObservation>,
        BTreeMap<ContainerId, ResolvedServiceSpec>,
    ),
    LastIn(RouteReads),
    /// The LastIn guard as decided before the turn, with the copy marked.
    Decided(LastInDecision),
}

enum LastInDecision {
    /// The copy was In, and the guard ran with it marked leaving.
    WhileIn(Option<ContainerRefusal>),
    /// The copy wasn't In, so no guard ran.
    NotIn,
}

enum Written {
    Wrote,
    Met,
    /// The copy no longer runs, so In was not written.
    NotRunning(ContainerRuntimeObservation),
    Refused(ContainerRefusal),
}

impl LocalMachine {
    /// Out or Held. The guards that read other copies run once, inside `write`.
    pub(super) async fn rotate(
        &self,
        locator: ContainerLocator,
        want: RotationWant,
        expect: Option<CopyRotation>,
        handoff: Option<SlotKey>,
    ) -> Result<EnsuredContainer, Error> {
        let now = self.container_now(&locator).await?;
        let Some(observed) = now.present() else {
            return Ok(refused(now, not_found_refusal(&locator)));
        };
        let copy = CopyState::of(observed);
        match decide(&copy.rotation, &want, expect.as_ref()) {
            Checked::Met => Ok(EnsuredContainer::Ensured {
                now: redacted(now),
                health: None,
                verified: None,
                rotation_written: false,
            }),
            Checked::Refused(refusal) => Ok(refused(now, refusal)),
            Checked::Allowed(_) => {
                let handoff = match (&want, handoff) {
                    (RotationWant::Held(run), Some(slot)) => HandoffWrite::Mark(Handoff {
                        old: observed.container_id,
                        run: run.clone(),
                        service: copy.service.clone(),
                        slot,
                    }),
                    _ => HandoffWrite::None,
                };
                if let HandoffWrite::Mark(_) = &handoff
                    && let Some(refusal) = self.unrestartable_mark(observed).await?
                {
                    return Ok(refused(now, refusal));
                }
                self.write(copy, (want, None), expect, None, handoff).await
            }
        }
    }

    async fn unrestartable_mark(
        &self,
        observed: &ployz_core::ContainerObservation,
    ) -> Result<Option<ployz_core::ContainerRefusal>, Error> {
        if super::is_running(&observed.runtime)
            || !matches!(self.scope_now()?, super::Scope::Operator)
        {
            return Ok(None);
        }
        let refusal = self
            .operator_start_refusal(self.docker()?, &observed.container_id, None)
            .await?;
        Ok(refusal.map(|refusal| {
            refuse(
                ployz_core::ContainerRefusalReason::RotationMismatch,
                super::super::admission::refusal_text(&refusal),
            )
        }))
    }

    /// Writes In only once the copy is healthy. An unhealthy copy keeps its rotation,
    /// and the answer carries the verdict.
    pub(super) async fn route_in(
        &self,
        container: RunTarget,
        (run, expect): (Option<DeploymentLogId>, Option<CopyRotation>),
        tagged: Option<DeploymentLogId>,
        admitted: Option<AdmittedSpec>,
    ) -> Result<EnsuredContainer, Error> {
        let want = RotationWant::In { run: run.clone() };
        let acting = super::acting_run(&container, tagged.as_ref());
        let locator = match &container {
            RunTarget::New(new) => ContainerLocator::Key(new.slot.clone()),
            RunTarget::Existing(locator) => locator.clone(),
        };
        let now = self.container_now(&locator).await?;
        if acting.is_none()
            && let ContainerLocator::Id(id) = &locator
            && let Some(run) = self.docker()?.observation().open_restore(id).await?
        {
            return Ok(refused(now, handoff::restoring(&run)));
        }
        let copy = match (&now, &container) {
            (ContainerNow::Present(observed), _) => CopyState::of(observed),
            (ContainerNow::Absent { .. }, RunTarget::New(new)) => CopyState {
                id: None,
                service: QualifiedService::new(
                    new.slot.namespace.clone(),
                    new.resolved_spec.name.clone(),
                ),
                r#gen: new.r#gen,
                rotation: CopyRotation::Pending,
                spec: new.resolved_spec.clone(),
                created_by_run: new.deployment_id.clone(),
            },
            (ContainerNow::Absent { .. }, RunTarget::Existing(_)) => {
                return Ok(refused(now, not_found_refusal(&locator)));
            }
        };
        let checked = match decide(&copy.rotation, &want, expect.as_ref()) {
            Checked::Allowed(_) => {
                let reads = self.guard_reads(&copy, &want).await?;
                self.check(&copy, &want, expect.as_ref(), reads).await?
            }
            decided @ (Checked::Met | Checked::Refused(_)) => decided,
        };
        let met = match checked {
            Checked::Refused(refusal) => return Ok(refused(now, refusal)),
            Checked::Met => {
                if let Some(run) = &acting
                    && self
                        .docker()?
                        .observation()
                        .run_refused(run, &copy.service)
                        .await?
                {
                    return Ok(refused(now, handoff::refusal(run)));
                }
                true
            }
            Checked::Allowed(_) => false,
        };
        // A copy already In still runs: Met only skips the rotation write.
        let started = self
            .ensure_docker(
                ContainerWant::Running {
                    container,
                    rotation: RunRotation::In {
                        run: run.clone(),
                        expect: expect.clone(),
                    },
                    run: tagged,
                },
                admitted,
                None,
            )
            .await?;
        if met {
            return Ok(started);
        }
        let EnsuredContainer::Ensured {
            now: ContainerNow::Present(observed),
            health,
            ..
        } = &started
        else {
            return Ok(started);
        };
        let id = ContainerLocator::Id(observed.container_id);
        let health = match health {
            Some(settled) => settled.clone(),
            None if expect.is_some()
                && self
                    .settled_by(&observed.container_id, run.as_ref())
                    .await? =>
            {
                HealthVerdict::Healthy
            }
            None => {
                let ContainerNow::Present(observed) = self.container_now(&id).await? else {
                    return Ok(refused(
                        ContainerNow::Absent { of: id.clone() },
                        not_found_refusal(&id),
                    ));
                };
                self.settle_health(&observed.container_id, &observed.resolved_spec, run)
                    .await?
            }
        };
        if health != HealthVerdict::Healthy {
            return Ok(EnsuredContainer::Ensured {
                now: redacted(self.container_now(&id).await?),
                health: Some(health),
                verified: None,
                rotation_written: false,
            });
        }
        // `started` went through wire redaction, so keep the full spec read before it.
        let copy = CopyState {
            spec: copy.spec,
            ..CopyState::of(observed)
        };
        self.write(
            copy,
            (want, acting),
            expect,
            Some(health),
            HandoffWrite::None,
        )
        .await
    }

    pub(super) async fn restore_in(
        &self,
        old: ContainerId,
        run: DeploymentLogId,
    ) -> Result<EnsuredContainer, Error> {
        let locator = ContainerLocator::Id(old);
        let now = self.container_now(&locator).await?;
        let Some(observed) = now.present() else {
            return Ok(refused(now, not_found_refusal(&locator)));
        };
        let health = self
            .settle_health(&old, &observed.resolved_spec, None)
            .await?;
        if health != HealthVerdict::Healthy {
            return Ok(EnsuredContainer::Ensured {
                now: redacted(self.container_now(&locator).await?),
                health: Some(health),
                verified: None,
                rotation_written: false,
            });
        }
        let want = RotationWant::In {
            run: Some(run.clone()),
        };
        let expect = Some(CopyRotation::Held(run.clone()));
        self.write(
            CopyState::of(observed),
            (want, None),
            expect,
            Some(health),
            HandoffWrite::WhileHandedOff { old, run },
        )
        .await
    }

    pub(super) async fn take_out_replacement(
        &self,
        replacement: ContainerId,
        old: ContainerId,
        run: DeploymentLogId,
    ) -> Result<EnsuredContainer, Error> {
        let locator = ContainerLocator::Id(replacement);
        let now = self.container_now(&locator).await?;
        let Some(observed) = now.present() else {
            return Ok(refused(now, not_found_refusal(&locator)));
        };
        let expect = Some(CopyRotation::Held(run.clone()));
        self.write(
            CopyState::of(observed),
            (RotationWant::Out { allow_empty: true }, None),
            expect,
            None,
            HandoffWrite::WhileHandedOff { old, run },
        )
        .await
    }

    /// Starts an existing copy of `service` for an In want, as [`start_fenced`] does,
    /// holding `switch` until the start ends.
    pub(super) async fn start_routed(
        &self,
        service: QualifiedService,
        id: ContainerId,
        (run, expect): (Option<DeploymentLogId>, Option<CopyRotation>),
        acting: Option<DeploymentLogId>,
        switch: Option<super::SwitchGuard>,
    ) -> Result<Option<ContainerRefusal>, Error> {
        self.finish_service(&service.clone(), move |local| async move {
            let _switch = switch;
            local.refuse_operator_hook(&id).await?;
            start_fenced(
                &local,
                &service,
                &id,
                (run, expect.as_ref()),
                acting.as_ref(),
            )
            .await
        })
        .await
    }

    /// Re-checks `want` under the Service's claim against this Machine's record, which
    /// every removal of the copy takes too. In is written only on a copy that still runs.
    async fn write(
        &self,
        copy: CopyState,
        (want, acting): (RotationWant, Option<DeploymentLogId>),
        expect: Option<CopyRotation>,
        health: Option<HealthVerdict>,
        handoff: HandoffWrite,
    ) -> Result<EnsuredContainer, Error> {
        let id = copy
            .id
            .expect("only an existing copy reaches the rotation write");
        let locator = ContainerLocator::Id(id);
        let reads = self.guard_reads(&copy, &want).await?;
        let written = self
            .finish_service(&copy.service.clone(), {
                let locator = locator.clone();
                move |local| async move {
                    let containers = local.docker()?;
                    // Only work under this claim takes a copy away from In, so a copy read In
                    // here is In at the turn. Adoption can give In to a copy with no record
                    // without a claim; `check` refuses if the turn finds In where this read
                    // didn't, and the write refuses if adoption lands after the turn's read.
                    let (_leaving, reads) = match reads {
                        GuardReads::LastIn(routed) => {
                            let recorded = containers
                                .observation()
                                .rotations(vec![id])
                                .await?
                                .remove(&id)
                                .unwrap_or_default();
                            if recorded == CopyRotation::In {
                                let leaving = containers.lifecycle().leave(id);
                                let refusal = local.last_in(&copy, routed).await?;
                                (
                                    Some(leaving),
                                    GuardReads::Decided(LastInDecision::WhileIn(refusal)),
                                )
                            } else {
                                (None, GuardReads::Decided(LastInDecision::NotIn))
                            }
                        }
                        reads @ (GuardReads::None
                        | GuardReads::NewerIn(..)
                        | GuardReads::Decided(_)) => (None, reads),
                    };
                    let turn = match containers.lifecycle().rotation_turn(&id).await {
                        Ok(turn) => turn,
                        Err(crate::docker::Error::ContainerNotFound(_)) => {
                            return Ok(Written::Refused(not_found_refusal(&locator)));
                        }
                        Err(error) => return Err(error.into()),
                    };
                    let copy = CopyState {
                        rotation: turn.rotation().clone(),
                        ..copy
                    };
                    let to = match local.check(&copy, &want, expect.as_ref(), reads).await? {
                        Checked::Met => {
                            if let Some(run) = &acting
                                && containers
                                    .observation()
                                    .run_refused(run, &copy.service)
                                    .await?
                            {
                                return Ok(Written::Refused(handoff::refusal(run)));
                            }
                            return Ok(Written::Met);
                        }
                        Checked::Refused(refusal) => return Ok(Written::Refused(refusal)),
                        Checked::Allowed(to) => to,
                    };
                    let effect = match (&want, &handoff) {
                        (_, HandoffWrite::WhileHandedOff { .. })
                        | (RotationWant::Out { .. }, _) => None,
                        (RotationWant::Held(run), _) => Some(RunEffect::Hold { run }),
                        (RotationWant::In { .. }, _) => Some(RunEffect::bring_up(
                            acting.as_ref(),
                            copy.created_by_run.as_ref(),
                            &copy.rotation,
                        )),
                    };
                    if let Some(run) = effect.and_then(RunEffect::fenced_run)
                        && containers
                            .observation()
                            .run_refused(run, &copy.service)
                            .await?
                    {
                        return Ok(Written::Refused(handoff::refusal(run)));
                    }
                    if let Some(RunEffect::PublishPending { .. } | RunEffect::BringUpUnclaimed) =
                        effect
                        && let Some(run) = containers.observation().open_restore(&id).await?
                    {
                        return Ok(Written::Refused(handoff::restoring(&run)));
                    }
                    let mark = match handoff {
                        HandoffWrite::None => None,
                        HandoffWrite::Mark(mark) => Some(mark),
                        HandoffWrite::WhileHandedOff { old, run } => {
                            if containers
                                .observation()
                                .handoff(&old)
                                .await?
                                .is_none_or(|handoff| handoff.run != run)
                            {
                                return Ok(Written::Refused(refuse(
                                    ContainerRefusalReason::RotationMismatch,
                                    "the hand-off ended before this step of the Restore",
                                )));
                            }
                            None
                        }
                    };
                    if let RotationWant::In { .. } = want {
                        let runtime = containers.observation().inspect_runtime(&id).await?;
                        if !super::is_running(&runtime) {
                            return Ok(Written::NotRunning(runtime));
                        }
                        local.mark_served(containers, &id).await?;
                    }
                    turn.write(&to, mark.as_ref()).await?;
                    Ok(Written::Wrote)
                }
            })
            .await?;
        let now = self.container_now(&locator).await?;
        Ok(match written {
            written @ (Written::Wrote | Written::Met) => EnsuredContainer::Ensured {
                now: redacted(now),
                health,
                verified: None,
                rotation_written: matches!(written, Written::Wrote),
            },
            Written::NotRunning(observation) => EnsuredContainer::Ensured {
                now: redacted(now),
                health: Some(HealthVerdict::Failed {
                    observation,
                    last_check: None,
                    oom_killed: false,
                    last_exit_code: None,
                    departing: None,
                }),
                verified: None,
                rotation_written: false,
            },
            Written::Refused(refusal) => refused(now, refusal),
        })
    }

    /// Read outside the turn.
    async fn guard_reads(
        &self,
        copy: &CopyState,
        want: &RotationWant,
    ) -> Result<GuardReads, Error> {
        Ok(match want {
            RotationWant::In { run } => {
                let observed = self
                    .replicated()?
                    .service_containers(&copy.service)
                    .await?
                    .observations;
                let confirmed = self.confirm_newer(copy, run.as_ref(), &observed).await;
                GuardReads::NewerIn(observed, confirmed)
            }
            RotationWant::Out { allow_empty: false } => {
                GuardReads::LastIn(self.routed(copy).await?)
            }
            RotationWant::Out { allow_empty: true } | RotationWant::Held(_) => GuardReads::None,
        })
    }

    async fn check(
        &self,
        copy: &CopyState,
        want: &RotationWant,
        expect: Option<&CopyRotation>,
        reads: GuardReads,
    ) -> Result<Checked, Error> {
        let to = match decide(&copy.rotation, want, expect) {
            Checked::Allowed(to) => to,
            decided @ (Checked::Met | Checked::Refused(_)) => return Ok(decided),
        };
        let guard = match (reads, &copy.rotation) {
            (GuardReads::NewerIn(observed, confirmed), _) => {
                let run = match want {
                    RotationWant::In { run } => run.as_ref(),
                    RotationWant::Held(_) | RotationWant::Out { .. } => None,
                };
                self.newer_in(copy, run, observed, &confirmed).await?
            }
            (GuardReads::Decided(LastInDecision::WhileIn(refusal)), CopyRotation::In) => refusal,
            // `write` decides every LastIn read before the turn, with the copy marked. One
            // that reaches the turn undecided, or finds the copy In when the decision
            // didn't, is refused rather than guarded without the mark.
            (
                GuardReads::LastIn(_) | GuardReads::Decided(LastInDecision::NotIn),
                CopyRotation::In,
            ) => Some(refuse(
                ContainerRefusalReason::LastIn,
                "the copy came In while this Out waited; send the Out again".to_owned(),
            )),
            (GuardReads::LastIn(_) | GuardReads::Decided(_) | GuardReads::None, _) => None,
        };
        Ok(guard.map_or(Checked::Allowed(to), Checked::Refused))
    }

    /// Refuse In while a newer copy of the Service that supersedes this one is already
    /// In. This Machine's copies are listed afresh from their labels and record, so one
    /// created since `observed` was read still counts and no health check runs under
    /// the turn.
    ///
    /// A copy that `run` created replaced this one whatever the specs show, as when a
    /// Deploy restores the copy it held after starting a replacement it forced or that
    /// a limits change needed. A replicated row carries no environment or Config
    /// content, so for a newer copy on another Machine the full spec its owner
    /// `confirmed` decides. An owner that didn't answer shows nothing, so its copy
    /// counts only by its row, as before.
    async fn newer_in(
        &self,
        copy: &CopyState,
        run: Option<&DeploymentLogId>,
        observed: Vec<ContainerObservation>,
        confirmed: &BTreeMap<ContainerId, ResolvedServiceSpec>,
    ) -> Result<Option<ContainerRefusal>, Error> {
        let machine_id = self.record().id();
        let containers = self.docker()?;
        let published = published_spec(copy.spec.clone());
        let mut newer = observed
            .into_iter()
            .filter(|observed| {
                observed.machine_id != machine_id
                    && is_sibling(copy, observed)
                    && *observed.rotation() == CopyRotation::In
                    && observed.copy_gen() > copy.r#gen
                    && (created_by(observed.deploy_label().as_ref(), run)
                        || supersedes(&observed.resolved_spec, &published)
                        || confirmed
                            .get(&observed.container_id)
                            .is_some_and(|spec| supersedes(spec, &copy.spec)))
            })
            .map(|observed| (observed.container_id, observed.copy_gen()))
            .collect::<Vec<_>>();
        for local in containers
            .observation()
            .service_copies(&copy.service)
            .await?
        {
            if local.rotation != CopyRotation::In
                || Some(local.container_id) == copy.id
                || local.r#gen <= copy.r#gen
            {
                continue;
            }
            if created_by(local.deployment.as_ref(), run) {
                newer.push((local.container_id, local.r#gen));
                continue;
            }
            let spec = containers.observation().spec(&local.container_id).await?;
            if spec.is_none_or(|spec| supersedes(&spec, &copy.spec)) {
                newer.push((local.container_id, local.r#gen));
            }
        }
        let newer = newer.into_iter().max_by_key(|(_, r#gen)| *r#gen);
        Ok(newer.map(|(id, r#gen)| {
            refuse(
                ContainerRefusalReason::OlderThanIn,
                format!(
                    "copy {id} of {} is In at gen {}, newer than this copy's gen {}",
                    copy.service, r#gen, copy.r#gen
                ),
            )
        }))
    }

    /// Asks the owner of each remote newer In sibling that neither `run` nor its row
    /// shows replaced `copy` for its full spec. A row carries no environment or Config
    /// content, so only the owner's answer shows a change to those alone. An owner that
    /// doesn't answer, or no longer reports the copy In at the row's gen, shows nothing,
    /// so it leaves the copy to the rest of the guard, as before.
    async fn confirm_newer(
        &self,
        copy: &CopyState,
        run: Option<&DeploymentLogId>,
        observed: &[ContainerObservation],
    ) -> BTreeMap<ContainerId, ResolvedServiceSpec> {
        let machine_id = self.record().id();
        let published = published_spec(copy.spec.clone());
        let unseen = observed.iter().filter(|observed| {
            observed.machine_id != machine_id
                && is_sibling(copy, observed)
                && *observed.rotation() == CopyRotation::In
                && observed.copy_gen() > copy.r#gen
                && !created_by(observed.deploy_label().as_ref(), run)
                && !supersedes(&observed.resolved_spec, &published)
        });
        join_all(unseen.map(|row| async {
            let answer = self
                .inspect_peer(row.machine_id, row.container_id)
                .await?
                .container;
            confirmed_row(row, answer).map(|spec| (row.container_id, spec))
        }))
        .await
        .into_iter()
        .flatten()
        .collect()
    }

    async fn routed(&self, copy: &CopyState) -> Result<RouteReads, Error> {
        let replicated = self.replicated()?;
        let (observed, membership) = tokio::try_join!(
            replicated
                .service_containers(&copy.service)
                .map_err(Error::from),
            self.route_membership()
        )?;
        let observed = observed.observations.into_iter();
        if !membership.ackers.must_ack(&copy.spec) {
            let named = observed
                .filter(|candidate| {
                    Some(candidate.container_id) != copy.id
                        && candidate.runtime.may_serve()
                        && candidate.address.is_some()
                })
                .collect();
            return Ok(RouteReads {
                heard: BTreeMap::new(),
                membership,
                named,
            });
        }
        let machine_id = self.record().id();
        let named = observed
            .filter(|candidate| {
                is_sibling(copy, candidate)
                    && !membership.down.contains(&candidate.machine_id)
                    && (candidate.machine_id == machine_id
                        || *candidate.rotation() == CopyRotation::In)
            })
            .collect::<Vec<ContainerObservation>>();
        let heard = match (self.route_waits(), copy.id) {
            (Some(waits), Some(_)) if membership.ackers.complete() && !named.is_empty() => {
                let candidates = named
                    .iter()
                    .map(|candidate| candidate.container_id)
                    .collect::<BTreeSet<_>>();
                waits
                    .read_out(
                        copy.service.clone(),
                        Asked::Copies(candidates.clone()),
                        &membership.proxies(),
                        |heard| {
                            candidates
                                .iter()
                                .any(|candidate| heard.routes_in(&copy.service, candidate))
                        },
                        |heard| {
                            candidates.iter().any(|candidate| {
                                membership
                                    .ackers
                                    .unacked(|proxy| {
                                        heard.get(proxy).is_some_and(|heard| {
                                            heard.routes_in(&copy.service, candidate)
                                        })
                                    })
                                    .is_empty()
                            })
                        },
                    )
                    .await
            }
            _ => BTreeMap::new(),
        };
        Ok(RouteReads {
            heard,
            membership,
            named,
        })
    }

    async fn last_in(
        &self,
        copy: &CopyState,
        RouteReads {
            heard,
            membership,
            named,
        }: RouteReads,
    ) -> Result<Option<ContainerRefusal>, Error> {
        let machine_id = self.record().id();
        let none_must_ack = !membership.ackers.must_ack(&copy.spec);
        let live = self
            .in_siblings(copy, named)
            .await?
            .into_iter()
            .filter(|sibling| !membership.down.contains(&sibling.machine_id));
        let asked = join_all(live.map(|sibling| async move {
            let id = sibling.container_id;
            if sibling.machine_id == machine_id {
                if none_must_ack && !self.serves_here(id).await {
                    return Err(format!("copy {id} can't serve here"));
                }
                return Ok(id);
            }
            let Some(answer) = self.inspect_peer(sibling.machine_id, id).await else {
                return Err(format!("couldn't confirm copy {id} with its owner"));
            };
            if answer.container.machine_id != sibling.machine_id
                || *answer.container.rotation() != CopyRotation::In
            {
                return Err(format!("copy {id} is no longer In on its owner"));
            }
            if none_must_ack
                && !(answer.container.runtime.may_serve() && answer.container.address.is_some())
            {
                return Err(format!("copy {id} can't serve on its owner"));
            }
            if answer.leaving {
                return Err(format!("copy {id} is being taken out too"));
            }
            Ok(id)
        }))
        .await;
        let (siblings, doubts): (Vec<_>, Vec<_>) = asked.into_iter().partition(Result::is_ok);
        let siblings = siblings.into_iter().flatten().collect::<Vec<_>>();
        let doubts = doubts
            .into_iter()
            .filter_map(Result::err)
            .collect::<Vec<_>>();
        let why = if doubts.is_empty() {
            String::new()
        } else {
            format!(" ({})", doubts.join("; "))
        };
        if siblings.is_empty() {
            let mut refusal = refuse(
                ContainerRefusalReason::LastIn,
                format!(
                    "no other copy of {} is In and routed{why}; send allow_empty to empty the Service",
                    copy.service
                ),
            );
            refusal.last_in = Some(LastInRefused::SiblingOwners);
            return Ok(Some(refusal));
        }
        if none_must_ack {
            return Ok(None);
        }
        let unacked = siblings
            .iter()
            .map(|sibling| {
                membership.ackers.unacked(|proxy| {
                    heard
                        .get(proxy)
                        .is_some_and(|heard| heard.routes_in(&copy.service, sibling))
                })
            })
            .min_by_key(Vec::len)
            .unwrap_or_default();
        let known = membership.ackers.complete();
        if known && unacked.is_empty() {
            return Ok(None);
        }
        let waiting = if unacked.is_empty() {
            "no proxy Machine is known".to_owned()
        } else {
            format!("not confirmed by {}", unacked.join(", "))
        };
        let mut refusal = refuse(
            ContainerRefusalReason::LastIn,
            format!(
                "no other In copy of {} is routed by every live proxy: {waiting}{why}",
                copy.service
            ),
        );
        refusal.last_in = Some(LastInRefused::Routes {
            siblings: siblings.into_iter().collect(),
        });
        Ok(Some(refusal))
    }

    async fn serves_here(&self, container: ContainerId) -> bool {
        let Ok(docker) = self.docker() else {
            return false;
        };
        docker
            .observation()
            .inspect_managed_details(&container, &self.record().id())
            .await
            .is_ok_and(|details| {
                details.container.runtime.may_serve() && details.container.address.is_some()
            })
    }

    /// A local copy reads this Machine's own record, since its replicated row may lag.
    async fn in_siblings(
        &self,
        copy: &CopyState,
        observed: Vec<ContainerObservation>,
    ) -> Result<Vec<ContainerObservation>, Error> {
        let machine_id = self.record().id();
        let others = observed
            .into_iter()
            .filter(|observed| is_sibling(copy, observed))
            .collect::<Vec<_>>();
        let local = others
            .iter()
            .filter(|observed| observed.machine_id == machine_id)
            .map(|observed| observed.container_id)
            .collect::<Vec<_>>();
        let recorded = if local.is_empty() {
            BTreeMap::new()
        } else {
            let containers = self.docker()?;
            containers.observation().rotations(local).await?
        };
        Ok(others
            .into_iter()
            .filter(|observed| {
                let rotation = if observed.machine_id == machine_id {
                    recorded.get(&observed.container_id)
                } else {
                    Some(observed.rotation())
                };
                rotation == Some(&CopyRotation::In)
            })
            .collect())
    }
}

fn created_by(deployment: Option<&DeploymentLogId>, run: Option<&DeploymentLogId>) -> bool {
    run.is_some() && deployment == run
}

fn is_sibling(copy: &CopyState, observed: &ContainerObservation) -> bool {
    observed.kind == ContainerKind::ServiceContainer
        && Some(observed.container_id) != copy.id
        && observed.identity() == copy.service
}

/// Starts `id` for an In want with `run` and `expect` only if the want still holds
/// against this Machine's record, so a refused In starts nothing. The caller holds the
/// copy's Service claim.
pub(super) async fn start_fenced(
    local: &ServiceTurn,
    service: &QualifiedService,
    id: &ContainerId,
    (run, expect): (Option<DeploymentLogId>, Option<&CopyRotation>),
    acting: Option<&DeploymentLogId>,
) -> Result<Option<ContainerRefusal>, Error> {
    let containers = local.docker()?;
    let turn = containers.lifecycle().rotation_turn(id).await?;
    match decide(
        turn.rotation(),
        &RotationWant::In { run: run.clone() },
        expect,
    ) {
        Checked::Refused(refusal) => return Ok(Some(refusal)),
        Checked::Met | Checked::Allowed(_) => {}
    }
    if let Some(refusal) = super::restored_start(local, service, id, acting).await? {
        return Ok(Some(refusal));
    }
    local
        .start_checked(containers, id, acting.or(run.as_ref()))
        .await?;
    drop(turn);
    Ok(None)
}

fn refused(now: ContainerNow, refusal: ContainerRefusal) -> EnsuredContainer {
    EnsuredContainer::Refused {
        now: redacted(now),
        refusal,
    }
}
