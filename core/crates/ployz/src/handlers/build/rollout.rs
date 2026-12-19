//! A rule build's rollout: the new image on every Server of the rule, each step under that
//! Server's Deploy lease for the rule's Environment.
//!
//! The runner takes the leases in `MachineId` order, waiting while another run holds one
//! and skipping a Server it can't reach, and renews them while it works. On each Server it
//! lists the rule's copies, makes one new copy in place of each, and retires the old copy
//! only once the Server reports the new one runs and is routed. A Server counts as done
//! only when its release says the lease was held throughout.
//!
//!   leases ─▶ list every Server ─▶ hook (once) ─▶ per Server: replace ─▶ retire ─▶ release

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use ployz_client::deploy::lease::{Held, LeaseAsk, LeaseCalls, LeaseError, Leases};
use ployz_core::{
    AcquireDeployLeaseRequest, AnswerWhen, ContainerId, ContainerKind, ContainerRuntimeObservation,
    ContainerWant, CopyRotation, CreationKey, DeployLease, DeployLeaseAcquired, DeployLeaseId,
    DeployLeaseReleased, DeployLeaseRenewed, DeploymentLogId, EnsuredContainer, Gen, HealthVerdict,
    MachineId, Namespace, NewContainer, ResolvedUpdateConfig, RpcError, RuleCopy, RuleLeaseStep,
    RuleMachine, RuleRunnerCopies, RuleRunnerDeploy, RuleRunnerLease, RuleRunnerReply,
    RuleRunnerRequest, RuleRunnerRetire, RunRotation, RunTarget, ServiceId, ServiceMode, SlotKey,
    UpdateOrder,
    authority::{AutoDeployRule, BuildClaim},
};
use tokio::sync::Mutex;

use super::BuildCommandError;
use super::rule::{Built, Runner};
use crate::handlers::Error;

const LEASE_TTL: Duration = Duration::from_secs(60);
/// How long a run waits for another run's lease before it gives up.
const LEASE_PATIENCE: Duration = Duration::from_secs(10 * 60);
const RENEW_EVERY: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_secs(1);
/// How long a run waits for every proxy to route a new copy before it retires the old.
const ROUTED_WITHIN: Duration = Duration::from_secs(30);
const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The lease calls of one rule's run, each proven by the built claim of one of its builds.
struct RuleLeases<'a> {
    runner: &'a Runner,
    claim: &'a BuildClaim,
    machines: &'a BTreeMap<MachineId, RuleMachine>,
    /// The Servers this run already said it waits on.
    waiting: std::sync::Mutex<BTreeSet<MachineId>>,
}

impl RuleLeases<'_> {
    async fn step(
        &self,
        machine: MachineId,
        step: RuleLeaseStep,
    ) -> Result<RuleRunnerReply, RpcError> {
        let target = self.machines.get(&machine).ok_or_else(|| {
            RpcError::unanswered_target(
                ployz_core::RpcErrorCode::Unavailable,
                format!("Server {machine} is not one of the rule's"),
            )
        })?;
        let built = self
            .runner
            .built(self.claim)
            .await
            .map_err(|error| error.report())?;
        self.runner
            .ask(
                target,
                &RuleRunnerRequest::Lease(Box::new(RuleRunnerLease { built, step })),
            )
            .await
    }
}

fn answered_otherwise() -> RpcError {
    RpcError::new(
        ployz_core::RpcErrorCode::Internal,
        "the Server answered a lease step with something else",
    )
}

impl LeaseCalls for RuleLeases<'_> {
    async fn acquire(
        &self,
        machine: MachineId,
        request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, RpcError> {
        // The Server names the Environment from the rule, never from the runner.
        let step = RuleLeaseStep::Acquire {
            holder_run: request.holder_run,
            resend_key: request.resend_key,
            ttl_seconds: request.ttl_seconds,
        };
        let RuleRunnerReply::LeaseAcquired(acquired) = self.step(machine, step).await? else {
            return Err(answered_otherwise());
        };
        if let DeployLeaseAcquired::Held { holder_run, .. } = &acquired
            && self
                .waiting
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(machine)
        {
            crate::ui::note(format!(
                "{} holds this Environment on Server {machine}. Waiting for it to finish.",
                holder_run.as_ref().map_or_else(
                    || "A step outside any Deploy".to_owned(),
                    |run| format!("Deploy {run}")
                )
            ));
        }
        Ok(acquired)
    }

    async fn renew(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseRenewed, RpcError> {
        let RuleRunnerReply::LeaseRenewed(renewed) = self
            .step(machine, RuleLeaseStep::Renew { lease_id })
            .await?
        else {
            return Err(answered_otherwise());
        };
        Ok(renewed)
    }

    async fn release(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseReleased, RpcError> {
        let RuleRunnerReply::LeaseReleased(released) = self
            .step(machine, RuleLeaseStep::Release { lease_id })
            .await?
        else {
            return Err(answered_otherwise());
        };
        Ok(released)
    }
}

pub(super) struct Rolled {
    pub(super) held: BTreeMap<MachineId, Held>,
    pub(super) unreached: BTreeSet<MachineId>,
    pub(super) failures: Vec<String>,
}

impl Rolled {
    pub(super) fn complete(&self) -> bool {
        self.failures.is_empty()
            && self.unreached.is_empty()
            && self.held.values().all(|held| *held == Held::Throughout)
    }
}

pub(super) async fn roll_out(
    runner: &Runner,
    rule: &AutoDeployRule,
    machines: &BTreeMap<MachineId, RuleMachine>,
    built: &[Built],
    run: &DeploymentLogId,
) -> Result<Rolled, Error> {
    let Some(first) = built.first() else {
        return Ok(Rolled {
            held: BTreeMap::new(),
            unreached: BTreeSet::new(),
            failures: Vec::new(),
        });
    };
    let calls = RuleLeases {
        runner,
        claim: &first.claim,
        machines,
        waiting: std::sync::Mutex::default(),
    };
    let ask = LeaseAsk {
        environment: rule.namespace.clone(),
        holder_run: run.clone(),
        ttl: LEASE_TTL,
        patience: LEASE_PATIENCE,
    };
    let signed: BTreeSet<MachineId> = rule.machines.iter().copied().collect();
    let leases = match Leases::acquire(&calls, &ask, &signed).await {
        Ok(leases) => leases,
        Err(LeaseError::Held {
            machine,
            holder_run,
        }) => {
            let holder = holder_run.map_or_else(
                || "a step outside any Deploy".to_owned(),
                |run| format!("Deploy {run}"),
            );
            return Err(BuildCommandError::Leased(format!(
                "{holder} still holds this Environment on Server {machine}"
            ))
            .into());
        }
        Err(LeaseError::Refused { machine, source }) => {
            return Err(Error::from(source)
                .context(format!("Server {machine} refused this run's Deploy lease")));
        }
    };
    let unreached = leases.unreached().clone();
    let leases = Mutex::new(leases);
    let failures = {
        let deploy = replace_everywhere(
            runner,
            &rule.namespace,
            (machines, &signed),
            built,
            run,
            &leases,
        );
        tokio::pin!(deploy);
        loop {
            tokio::select! {
                failures = &mut deploy => break failures,
                () = tokio::time::sleep(RENEW_EVERY) => leases.lock().await.renew(&calls).await,
            }
        }
    };
    let held = leases.into_inner().release(&calls).await;
    Ok(Rolled {
        held,
        unreached,
        failures,
    })
}

/// Every Service's new copies on every leased Server, in `MachineId` order. Returns what
/// failed; a Server that failed keeps its old copies.
async fn replace_everywhere(
    runner: &Runner,
    namespace: &Namespace,
    (machines, signed): (&BTreeMap<MachineId, RuleMachine>, &BTreeSet<MachineId>),
    built: &[Built],
    run: &DeploymentLogId,
    leases: &Mutex<Leases>,
) -> Vec<String> {
    let mut failures = Vec::new();
    let mut listed = BTreeMap::new();
    for (id, machine) in machines {
        let Some(lease) = leases.lock().await.lease(id) else {
            continue;
        };
        let settled = settle(runner, machine, built, &lease).await;
        match settled {
            Ok(copies) => {
                listed.insert(*id, (machine, copies));
            }
            Err(error) => failures.push(format!("Server {id}: {error}")),
        }
    }
    let mut index = 0;
    for service in built {
        let all: Vec<&RuleCopy> = listed
            .values()
            .flat_map(|(_, copies)| copies.iter())
            .filter(|copy| copy.service == service.service)
            .collect();
        let service_id = all
            .iter()
            .find(|copy| copy.kind == ContainerKind::ServiceContainer)
            .map_or_else(ServiceId::random, |copy| copy.service_id);
        let next = Gen::new(all.iter().map(|copy| copy.r#gen.get()).max().unwrap_or(0) + 1);
        let order = service
            .template
            .update
            .order
            .unwrap_or(UpdateOrder::StartFirst);
        if order != UpdateOrder::StartFirst {
            failures.push(format!(
                "{}: a runner replaces copies start-first only, and this Service stops first",
                service.service
            ));
            continue;
        }
        let resolved = {
            let mut template = service.template.clone();
            template.container.image.clone_from(&service.image);
            match template.to_resolved(
                service_id,
                ResolvedUpdateConfig {
                    order,
                    monitor_millis: service.template.update.monitor_millis,
                    snapshot_before_start: service.template.update.snapshot_before_start.clone(),
                },
            ) {
                Ok(resolved) => resolved,
                Err(error) => {
                    failures.push(format!("{}: {error}", service.service));
                    continue;
                }
            }
        };
        let slot = |kind, index| SlotKey {
            namespace: namespace.clone(),
            service: service.service.clone(),
            kind,
            creation_key: CreationKey::for_slot(run, &service.image, index),
        };
        let new = |kind, index, r#gen, replaces| ContainerWant::Running {
            container: RunTarget::New(NewContainer {
                slot: slot(kind, index),
                resolved_spec: resolved.clone(),
                r#gen,
                deployment_id: Some(run.clone()),
                registry_auth: None,
                registry_login: None,
                image_prepared: false,
                answer: AnswerWhen::Settled,
                image_id: None,
                replaces,
                source_built: None,
            }),
            rotation: if kind == ContainerKind::ServiceContainer {
                RunRotation::In {
                    run: None,
                    expect: None,
                }
            } else {
                RunRotation::Pending
            },
            run: Some(run.clone()),
        };
        let placed: Vec<MachineId> = if all
            .iter()
            .any(|copy| copy.kind == ContainerKind::ServiceContainer)
        {
            // A global Service runs on every Server: fill one that holds none.
            if service.template.mode == ServiceMode::Global {
                listed
                    .iter()
                    .filter(|(_, (_, copies))| {
                        !copies.iter().any(|copy| {
                            copy.service == service.service
                                && copy.kind == ContainerKind::ServiceContainer
                        })
                    })
                    .map(|(id, _)| *id)
                    .collect()
            } else {
                Vec::new()
            }
        } else {
            // No copy listed anywhere is evidence of none only when every Server answered.
            let answered = listed.keys().copied().collect();
            let first_copy = leases.lock().await.first_copy(signed, &answered);
            if let Err(refused) = first_copy {
                failures.push(format!(
                    "{}: its first copy needs every Server of the rule listed, and these weren't: {:?}",
                    service.service, refused.unleased
                ));
                continue;
            }
            first_placement(&service.template.mode, listed.keys().copied())
        };
        // The hook runs once per build, on the first Server leased, before any new copy.
        if service.template.pre_deploy.is_some()
            && let Some((machine, copies)) = listed.values().next()
        {
            let lease = leases.lock().await.lease(&machine.id);
            let hooked = match lease {
                Some(lease) => {
                    index += 1;
                    run_hook(
                        runner,
                        machine,
                        service,
                        &lease,
                        new(ContainerKind::PreDeployHook, index, Gen::FIRST, None),
                        copies,
                    )
                    .await
                }
                None => Err(format!("the lease on Server {} was lost", machine.id)),
            };
            match hooked {
                Ok(Hooked::Ran) => {}
                // The command runs once per build, so this run can't deploy past it: the
                // build is done only if an earlier run already rolled it out everywhere.
                Ok(Hooked::Earlier) => {
                    // A Server may rightly hold none, so the build counts as rolled out
                    // when something routes it and nothing routed runs another image.
                    let routed: Vec<&RuleCopy> = listed
                        .values()
                        .flat_map(|(_, copies)| copies.iter())
                        .filter(|copy| {
                            copy.service == service.service
                                && copy.kind == ContainerKind::ServiceContainer
                                && copy.rotation == Some(CopyRotation::In)
                        })
                        .collect();
                    let rolled = !routed.is_empty()
                        && placed.is_empty()
                        && routed.iter().all(|copy| copy.image == service.image);
                    if !rolled {
                        failures.push(format!(
                            "{}: an earlier run of this build already ran its pre-deploy command and didn't finish rolling it out. Push a new commit to deploy again.",
                            service.service
                        ));
                    }
                    continue;
                }
                Err(error) => {
                    failures.push(format!("{} pre-deploy hook: {error}", service.service));
                    continue;
                }
            }
        }
        for (id, (machine, copies)) in &listed {
            let olds: Vec<&RuleCopy> = copies
                .iter()
                .filter(|copy| {
                    // A Server records a replacement only of a copy it routes.
                    copy.service == service.service
                        && copy.kind == ContainerKind::ServiceContainer
                        && copy.rotation == Some(CopyRotation::In)
                        && copy.replaced_by.is_none()
                })
                .collect();
            let mut asks: Vec<Option<&RuleCopy>> = olds.into_iter().map(Some).collect();
            if placed.contains(id) {
                asks.push(None);
            }
            for old in asks {
                let Some(lease) = leases.lock().await.lease(id) else {
                    failures.push(format!("Server {id}: this run's lease there was lost"));
                    break;
                };
                index += 1;
                let want = new(
                    ContainerKind::ServiceContainer,
                    index,
                    next,
                    old.map(|old| old.id),
                );
                if let Err(error) = replace(runner, machine, service, &lease, want, old).await {
                    failures.push(format!("{} on Server {id}: {error}", service.service));
                    break;
                }
            }
        }
    }
    failures
}

/// List `machine`'s copies of the rule, after finishing what an earlier run left there: a
/// copy out of routing, such as a new copy that never came up healthy, is removed, and an
/// old copy whose routed replacement already runs is retired.
async fn settle(
    runner: &Runner,
    machine: &RuleMachine,
    built: &[Built],
    lease: &DeployLease,
) -> Result<Vec<RuleCopy>, String> {
    let Some(first) = built.first() else {
        return Ok(Vec::new());
    };
    let listed = copies(runner, machine, &first.claim, lease).await?;
    let routed = |id: &ContainerId| {
        listed.iter().any(|copy| {
            copy.id == *id && copy.rotation == Some(CopyRotation::In) && copy.runtime.is_running()
        })
    };
    let mut settled = false;
    // Oldest first, so each retired copy's replacement still stands when it goes.
    let mut oldest_first: Vec<&RuleCopy> = listed.iter().collect();
    oldest_first.sort_by_key(|copy| copy.r#gen);
    for copy in oldest_first {
        let Some(service) = built.iter().find(|service| service.service == copy.service) else {
            continue;
        };
        let stale = copy.kind == ContainerKind::ServiceContainer
            && (matches!(
                copy.rotation,
                Some(CopyRotation::Pending | CopyRotation::Out) | None
            ) || copy.rotation == Some(CopyRotation::In)
                && copy.replaced_by.as_ref().is_some_and(routed));
        if !stale {
            continue;
        }
        let retired = retire(runner, machine, service, lease, copy.id).await;
        // A copy out of routing this rule didn't make, such as one a person is starting,
        // stays.
        if retired.is_err() && copy.rotation != Some(CopyRotation::In) {
            continue;
        }
        retired?;
        settled = true;
    }
    if settled {
        return copies(runner, machine, &first.claim, lease).await;
    }
    Ok(listed)
}

/// Where a Service with no copy anywhere starts: every Server for a global one, else the
/// first `replicas` Servers in `MachineId` order.
fn first_placement(mode: &ServiceMode, leased: impl Iterator<Item = MachineId>) -> Vec<MachineId> {
    match mode {
        ServiceMode::Global => leased.collect(),
        ServiceMode::Replicated { replicas } => leased
            .take(usize::try_from(replicas.get()).unwrap_or(usize::MAX))
            .collect(),
    }
}

async fn copies(
    runner: &Runner,
    machine: &RuleMachine,
    claim: &BuildClaim,
    lease: &DeployLease,
) -> Result<Vec<RuleCopy>, String> {
    let request = RuleRunnerRequest::Copies(Box::new(RuleRunnerCopies {
        built: runner
            .built(claim)
            .await
            .map_err(|error| error.to_string())?,
        deploy_lease: lease.clone(),
    }));
    let RuleRunnerReply::Copies(copies) = runner
        .ask(machine, &request)
        .await
        .map_err(|error| error.message)?
    else {
        return Err("the Server answered a listing with something else".to_owned());
    };
    Ok(copies)
}

async fn ensured(
    runner: &Runner,
    machine: &RuleMachine,
    request: &RuleRunnerRequest,
) -> Result<EnsuredContainer, String> {
    let RuleRunnerReply::Ensured(ensured) = runner
        .ask(machine, request)
        .await
        .map_err(|error| error.message)?
    else {
        return Err("the Server answered with something else than a Container".to_owned());
    };
    Ok(*ensured)
}

async fn replace(
    runner: &Runner,
    machine: &RuleMachine,
    service: &Built,
    lease: &DeployLease,
    want: ContainerWant,
    old: Option<&RuleCopy>,
) -> Result<(), String> {
    let request = RuleRunnerRequest::Deploy(Box::new(RuleRunnerDeploy {
        built: runner
            .built(&service.claim)
            .await
            .map_err(|error| error.to_string())?,
        deploy_lease: lease.clone(),
        want,
    }));
    match ensured(runner, machine, &request).await? {
        EnsuredContainer::Ensured {
            health: Some(HealthVerdict::Healthy) | None,
            ..
        } => {}
        EnsuredContainer::Ensured {
            health: Some(verdict),
            now,
            ..
        } => {
            // Out of routing, it serves nothing: removing it frees the copy it would replace.
            if let ployz_core::ContainerNow::Present(new) = now {
                let _ = retire(runner, machine, service, lease, new.container_id).await;
            }
            return Err(format!("the new copy did not come up healthy: {verdict:?}"));
        }
        EnsuredContainer::Refused { refusal, .. } => {
            return Err(format!("the Server refused the new copy: {refusal:?}"));
        }
    }
    let Some(old) = old else {
        return Ok(());
    };
    retire(runner, machine, service, lease, old.id).await
}

async fn retire(
    runner: &Runner,
    machine: &RuleMachine,
    service: &Built,
    lease: &DeployLease,
    old: ContainerId,
) -> Result<(), String> {
    let request = RuleRunnerRequest::Retire(Box::new(RuleRunnerRetire {
        built: runner
            .built(&service.claim)
            .await
            .map_err(|error| error.to_string())?,
        deploy_lease: lease.clone(),
        container: old,
    }));
    // An old copy leaves routing only once every live proxy routes its replacement.
    let deadline = tokio::time::Instant::now() + ROUTED_WITHIN;
    loop {
        match ensured(runner, machine, &request).await? {
            EnsuredContainer::Ensured { .. } => return Ok(()),
            EnsuredContainer::Refused { refusal, .. } => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(format!("the Server kept the old copy {old}: {refusal:?}"));
                }
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

enum Hooked {
    Ran,
    /// An earlier run of this same build already ran it there, so that run owns the rollout.
    Earlier,
}

/// Run this build's hook, wait for it to exit 0, then remove the hooks earlier builds left.
async fn run_hook(
    runner: &Runner,
    machine: &RuleMachine,
    service: &Built,
    lease: &DeployLease,
    want: ContainerWant,
    listed: &[RuleCopy],
) -> Result<Hooked, String> {
    let request = RuleRunnerRequest::RunHook(Box::new(RuleRunnerDeploy {
        built: runner
            .built(&service.claim)
            .await
            .map_err(|error| error.to_string())?,
        deploy_lease: lease.clone(),
        want,
    }));
    let reply = match runner.ask(machine, &request).await {
        Err(refusal)
            if refusal
                .details
                .get("reason")
                .and_then(serde_json::Value::as_str)
                == Some(ployz_core::RULE_RUNNER_HOOK_RAN) =>
        {
            return Ok(Hooked::Earlier);
        }
        reply => reply.map_err(|error| error.message)?,
    };
    let RuleRunnerReply::Ensured(ensured) = reply else {
        return Err("the Server answered a hook with something else".to_owned());
    };
    let hook = match *ensured {
        EnsuredContainer::Ensured {
            now: ployz_core::ContainerNow::Present(observed),
            ..
        } => observed.container_id,
        EnsuredContainer::Ensured { .. } => {
            return Err("the hook ended before it was seen".to_owned());
        }
        EnsuredContainer::Refused { refusal, .. } => {
            return Err(format!("the Server refused the hook: {refusal:?}"));
        }
    };
    let timeout = service
        .template
        .pre_deploy
        .as_ref()
        .and_then(|hook| hook.timeout_millis)
        .map_or(DEFAULT_HOOK_TIMEOUT, Duration::from_millis);
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let now = copies(runner, machine, &service.claim, lease).await?;
        match now
            .iter()
            .find(|copy| copy.id == hook)
            .map(|copy| &copy.runtime)
        {
            Some(ContainerRuntimeObservation::Exited { code: 0 }) => break,
            Some(ContainerRuntimeObservation::Exited { code }) => {
                return Err(format!("the hook exited {code}"));
            }
            None => return Err("the hook is gone".to_owned()),
            Some(_) => {}
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "the hook ran past its {}s timeout",
                timeout.as_secs()
            ));
        }
        tokio::time::sleep(POLL).await;
    }
    for ended in listed.iter().filter(|copy| {
        copy.service == service.service
            && copy.kind == ContainerKind::PreDeployHook
            && copy.id != hook
            && !copy.runtime.is_running()
    }) {
        retire(runner, machine, service, lease, ended.id).await?;
    }
    Ok(Hooked::Ran)
}
