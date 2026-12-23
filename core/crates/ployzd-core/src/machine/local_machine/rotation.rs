//! The owner's half of serving rotation. A copy's rotation moves only here, along
//! [`CopyRotation::edge`]. Each want is checked before any effect, and again under
//! the Service's claim right before the write, against the rotation this Machine
//! recorded. Every rotation write, start, stop and removal of the Service's copies on
//! this Machine takes that claim, so a write waits only on its own Service's work.
//! A copy's siblings are the other copies of its Service ID, whatever name each routes
//! under, so a rename's new copies stand in for the old ones.
//! Reads before the claim can race an Out on another Machine. So `LastIn`
//! marks its copy leaving under the claim before the turn. It then asks each
//! remote sibling's owner, and counts a sibling only if its owner
//! answers that it is In and not leaving. Of two Outs racing on the last two copies,
//! each marks before it asks, so at least one sees the other's mark and refuses.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::{join_all, try_join_all};

use ployz_core::{
    Asked, ContainerId, ContainerKind, ContainerLocator, ContainerNow, ContainerObservation,
    ContainerRefusal, ContainerRefusalReason, ContainerRuntimeObservation, ContainerWant,
    CopyRotation, DeploymentLogId, EnsuredContainer, Gen, HealthVerdict, LastInRefused, MachineId,
    MachineName, QualifiedService, ResolvedServiceSpec, RunRotation, RunTarget, ServiceId,
    ServiceKey, SlotKey,
};
use ployz_decide::handoff::{self, RunEffect};
use ployz_decide::rotation::{Checked, RotationWant, decide};

use super::{AdmittedSpec, Error, LocalMachine, ServiceTurn, not_found_refusal, redacted, refuse};
use crate::docker::{Handoff, published_spec};
use crate::live_routes::Heard;
use crate::mesh_peer::{PeerAnswers, confirmed_row, supersedes};
use crate::route_acks::Membership;

/// A copy not created yet has no id.
#[derive(Clone, Debug)]
struct CopyState {
    id: Option<ContainerId>,
    service: QualifiedService,
    service_id: ServiceId,
    r#gen: Gen,
    rotation: CopyRotation,
    spec: ResolvedServiceSpec,
    created_by_run: Option<DeploymentLogId>,
}

impl CopyState {
    fn key(&self) -> ServiceKey {
        ServiceKey::new(self.service.namespace.clone(), self.service_id)
    }

    fn of(observed: &ContainerObservation) -> Self {
        Self {
            id: Some(observed.container_id),
            service: observed.identity(),
            service_id: observed.service_id(),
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
    /// What each proxy answered, per name the siblings route under.
    heard: BTreeMap<QualifiedService, BTreeMap<MachineId, Heard>>,
    membership: Membership,
    named: Vec<ContainerObservation>,
    /// Servers that didn't say which copies they run.
    silent: Vec<MachineName>,
}

/// Read before the turn. Only this copy's rotation and this Machine's copies are
/// read again under it.
enum GuardReads {
    None,
    /// The newer copies In on the Servers that answered. A silent one holds nothing back: off,
    /// it serves nothing, and each side of a split finishes its own Deploy.
    NewerIn(Vec<(ContainerId, Gen)>),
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
            // The copy a stop-first Deploy hands off is replaced only by its own Service, so a
            // Restore of it never removes another Service's Container. Sameness is by
            // ServiceId: the slot may carry a new name, since a rename keeps the Service.
            Checked::Allowed(_) if self.foreign_handoff(&copy, handoff.as_ref()).await? => {
                Ok(refused(
                    now,
                    refuse(
                        ContainerRefusalReason::StaleReplaces,
                        "the hand-off names a slot of another Service",
                    ),
                ))
            }
            Checked::Allowed(_) => {
                let handoff = match (&want, handoff) {
                    (RotationWant::Held(run), Some(slot)) => HandoffWrite::Mark(Handoff {
                        old: observed.container_id,
                        run: run.clone(),
                        service: copy.key(),
                        slot,
                    }),
                    _ => HandoffWrite::None,
                };
                self.write(copy, (want, None), expect, None, handoff).await
            }
        }
    }

    /// Whether `slot` lies in another Environment, or holds a Container of another Service
    /// than `copy`'s. An empty slot waits for the run's own replacement.
    async fn foreign_handoff(
        &self,
        copy: &CopyState,
        slot: Option<&SlotKey>,
    ) -> Result<bool, Error> {
        let Some(slot) = slot else {
            return Ok(false);
        };
        if slot.namespace != copy.service.namespace {
            return Ok(true);
        }
        Ok(self
            .container_now(&ContainerLocator::Key(slot.clone()))
            .await?
            .present()
            .is_some_and(|occupant| occupant.service_id() != copy.service_id))
    }

    async fn unrestartable(
        &self,
        containers: &crate::docker::ContainerRuntime,
        id: &ContainerId,
    ) -> Result<bool, Error> {
        if !matches!(self.scope_now()?, super::Scope::Operator) {
            return Ok(false);
        }
        let runtime = containers.observation().inspect_runtime(id).await?;
        Ok(!super::is_running(&runtime)
            && self
                .operator_start_refusal(containers, id, None)
                .await?
                .is_some())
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
                service_id: new.resolved_spec.service_id,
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
                        .run_refused(run, &copy.key())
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
        service: ServiceKey,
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
        let membership = self.record();
        let reads = self.guard_reads(&copy, &want).await?;
        let guarded = !matches!(reads, GuardReads::None);
        let written = self
            .finish_service(&copy.key(), {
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
                                    .run_refused(run, &copy.key())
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
                            .run_refused(run, &copy.key())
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
                        HandoffWrite::Mark(_) if local.unrestartable(containers, &id).await? => {
                            None
                        }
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
                    }
                    if guarded {
                        local.check_inventory_record(&membership)?;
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

    async fn peer_copies_of(
        &self,
        copy: &CopyState,
    ) -> Result<PeerAnswers<ContainerObservation>, Error> {
        self.peer_service_copies(&copy.service.namespace, copy.service_id)
            .await
    }

    /// Read outside the turn.
    async fn guard_reads(
        &self,
        copy: &CopyState,
        want: &RotationWant,
    ) -> Result<GuardReads, Error> {
        Ok(match want {
            RotationWant::In { run } => {
                let answered = self.peer_copies_of(copy).await?.rows;
                GuardReads::NewerIn(self.confirm_newer(copy, run.as_ref(), &answered).await?)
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
            (GuardReads::NewerIn(newer), _) => {
                let run = match want {
                    RotationWant::In { run } => run.as_ref(),
                    RotationWant::Held(_) | RotationWant::Out { .. } => None,
                };
                self.newer_in(copy, run, newer).await?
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
    /// created since the owner reads still counts and no health check runs under
    /// the turn.
    ///
    /// A copy that `run` created replaced this one whatever the specs show, as when a
    /// Deploy restores the copy it held after starting a replacement it forced or that
    /// a limits change needed. Only an inspection can confirm changes to private values.
    async fn newer_in(
        &self,
        copy: &CopyState,
        run: Option<&DeploymentLogId>,
        mut newer: Vec<(ContainerId, Gen)>,
    ) -> Result<Option<ContainerRefusal>, Error> {
        let containers = self.docker()?;
        for local in containers
            .observation()
            .service_copies(&copy.service.namespace, copy.service_id)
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

    /// Inspect only newer siblings whose public fields don't already prove replacement.
    async fn confirm_newer(
        &self,
        copy: &CopyState,
        run: Option<&DeploymentLogId>,
        observed: &[ContainerObservation],
    ) -> Result<Vec<(ContainerId, Gen)>, Error> {
        let published = published_spec(copy.spec.clone());
        let newer = observed.iter().filter(|row| {
            is_sibling(copy, row)
                && *row.rotation() == CopyRotation::In
                && row.copy_gen() > copy.r#gen
        });
        let answers = try_join_all(newer.map(|row| {
            let published = &published;
            async move {
                let replaced = created_by(row.deploy_label().as_ref(), run)
                    || supersedes(&published_spec(row.resolved_spec.clone()), published)
                    || {
                        let answer = self
                            .inspect_peer(row.machine_id, row.container_id)
                            .await
                            .ok_or(Error::Unavailable("could not inspect a newer copy"))?;
                        let spec = confirmed_row(row, answer.container).ok_or(
                            Error::Unavailable("the newer copy changed during inspection"),
                        )?;
                        supersedes(&spec, &copy.spec)
                    };
                Ok::<_, Error>(replaced.then_some((row.container_id, row.copy_gen())))
            }
        }))
        .await?;
        Ok(answers.into_iter().flatten().collect())
    }

    async fn routed(&self, copy: &CopyState) -> Result<RouteReads, Error> {
        let local = self
            .docker()?
            .lifecycle()
            .list_managed(&self.record().id())
            .await?;
        let (remote, membership) =
            tokio::try_join!(self.peer_copies_of(copy), self.route_membership())?;
        let observed = local
            .into_iter()
            .filter(|row| same_service(copy, row))
            .chain(remote.rows);
        let silent = remote.silent;
        if !copy.spec.publishes_hostname() {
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
                silent,
            });
        }
        let machine_id = self.record().id();
        let named = observed
            .filter(|candidate| {
                is_sibling(copy, candidate)
                    && (candidate.machine_id == machine_id
                        || *candidate.rotation() == CopyRotation::In)
            })
            .collect::<Vec<ContainerObservation>>();
        let heard = match (self.route_waits(), copy.id) {
            (Some(waits), Some(_)) if membership.ackers.complete() && !named.is_empty() => {
                let mut by_name = BTreeMap::<QualifiedService, BTreeSet<ContainerId>>::new();
                for candidate in &named {
                    by_name
                        .entry(candidate.identity())
                        .or_default()
                        .insert(candidate.container_id);
                }
                let proxies = membership.proxies();
                let here: BTreeSet<_> = (named.iter())
                    .filter(|candidate| candidate.machine_id == machine_id)
                    .map(|candidate| candidate.container_id)
                    .collect();
                join_all(by_name.into_iter().map(|(service, candidates)| {
                    let (waits, proxies, ackers) = (&waits, &proxies, &membership.ackers);
                    let (here, silent) = (&here, &silent);
                    async move {
                        let heard = waits
                            .read_out(
                                service.clone(),
                                Asked::Copies(candidates.clone()),
                                proxies,
                                |heard| {
                                    candidates
                                        .iter()
                                        .any(|candidate| heard.routes_in(&service, candidate))
                                },
                                |heard| {
                                    candidates.iter().any(|candidate| {
                                        let acked = |proxy: &MachineId| {
                                            heard.get(proxy).is_some_and(|heard| {
                                                heard.routes_in(&service, candidate)
                                            })
                                        };
                                        let beside = here.contains(candidate);
                                        ackers.holding_back(acked, beside, silent).is_empty()
                                    })
                                },
                            )
                            .await;
                        (service, heard)
                    }
                }))
                .await
                .into_iter()
                .collect()
            }
            _ => BTreeMap::new(),
        };
        Ok(RouteReads {
            heard,
            membership,
            named,
            silent,
        })
    }

    async fn last_in(
        &self,
        copy: &CopyState,
        RouteReads {
            heard,
            membership,
            named,
            silent,
        }: RouteReads,
    ) -> Result<Option<ContainerRefusal>, Error> {
        let machine_id = self.record().id();
        let unpublished = !copy.spec.publishes_hostname();
        let live = self.in_siblings(copy, named).await?;
        let asked = join_all(live.into_iter().map(|sibling| async move {
            let id = sibling.container_id;
            let routed_as = sibling.identity();
            if sibling.machine_id == machine_id {
                // As a remote owner answers: another Out on this Machine marks its copy
                // leaving before it asks, so of two racing here at least one sees the other.
                let Some(details) = self.local_details(id).await else {
                    return Err(format!("couldn't read copy {id} here"));
                };
                if details.leaving {
                    return Err(format!("copy {id} is being taken out too"));
                }
                if unpublished
                    && !(details.container.runtime.may_serve()
                        && details.container.address.is_some())
                {
                    return Err(format!("copy {id} can't serve here"));
                }
                return Ok((id, routed_as, true));
            }
            let Some(answer) = self.inspect_peer(sibling.machine_id, id).await else {
                return Err(format!("couldn't confirm copy {id} with its owner"));
            };
            if answer.container.machine_id != sibling.machine_id
                || answer.container.container_id != id
                || answer.container.copy_gen() != sibling.copy_gen()
                || !is_sibling(copy, &answer.container)
                || *answer.container.rotation() != CopyRotation::In
            {
                return Err(format!("copy {id} is no longer In on its owner"));
            }
            if unpublished
                && !(answer.container.runtime.may_serve() && answer.container.address.is_some())
            {
                return Err(format!("copy {id} can't serve on its owner"));
            }
            if answer.leaving {
                return Err(format!("copy {id} is being taken out too"));
            }
            Ok((id, routed_as, false))
        }))
        .await;
        let (siblings, doubts): (Vec<_>, Vec<_>) = asked.into_iter().partition(Result::is_ok);
        let siblings = siblings.into_iter().flatten().collect::<Vec<_>>();
        let doubts = doubts
            .into_iter()
            .filter_map(Result::err)
            .chain(silent.iter().map(|name| format!("{name} didn't answer")))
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
        if unpublished {
            return Ok(None);
        }
        // Each sibling counts once no proxy, routing it as it serves, holds this Out back.
        let (routed_as, unacked) = siblings
            .iter()
            .map(|(sibling, routed_as, beside)| {
                let heard = heard.get(routed_as);
                let acked = |proxy: &MachineId| {
                    heard
                        .and_then(|heard| heard.get(proxy))
                        .is_some_and(|heard| heard.routes_in(routed_as, sibling))
                };
                let unacked = membership.ackers.holding_back(acked, *beside, &silent);
                (routed_as.clone(), unacked)
            })
            .min_by_key(|(_, unacked)| unacked.len())
            .map_or((copy.service.clone(), Vec::new()), |best| best);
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
            siblings: (siblings.into_iter().map(|(sibling, ..)| sibling)).collect(),
            service: Some(Box::new(routed_as)),
        });
        Ok(Some(refusal))
    }

    async fn local_details(&self, container: ContainerId) -> Option<ployz_core::ContainerDetails> {
        self.docker()
            .ok()?
            .observation()
            .inspect_managed_details(&container, &self.record().id())
            .await
            .ok()
    }

    /// Re-read local rotation under the claim.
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
        && same_service(copy, observed)
}

/// Whether `observed` is a copy of `copy`'s Service: the same Service ID in the same
/// Namespace, under whatever name it routes.
fn same_service(copy: &CopyState, observed: &ContainerObservation) -> bool {
    observed.namespace == copy.service.namespace && observed.service_id() == copy.service_id
}

/// Starts `id` for an In want with `run` and `expect` only if the want still holds
/// against this Machine's record, so a refused In starts nothing. The caller holds the
/// copy's Service claim.
pub(super) async fn start_fenced(
    local: &ServiceTurn,
    service: &ServiceKey,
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
