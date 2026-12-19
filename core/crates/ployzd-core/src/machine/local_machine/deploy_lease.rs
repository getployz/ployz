//! This Machine's Deploy leases: one per Environment, kept in memory, so a restart drops
//! them all. Every grant mints a fresh [`DeployLeaseId`], and a step carrying a lease is
//! admitted only while that lease is the current live grant. The TTL runs on this
//! Machine's clock and only frees a silent holder; safety rests on the grant check.
//!
//! The protocol is model-checked in `ployz-verify/src/deploy_lease.rs`.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};

use ployz_core::{
    AcquireDeployLeaseRequest, BreakDeployLeaseRequest, ContainerId, ContainerLocator,
    ContainerWant, DeployLease, DeployLeaseAcquired, DeployLeaseBroken, DeployLeaseId,
    DeployLeaseReleased, DeployLeaseRenewed, DeployLeaseResendKey, DeploymentLogId,
    DockerVolumeName, MAX_DEPLOY_LEASE_TTL_SECONDS, Namespace, ReleaseDeployLeaseRequest,
    RenewDeployLeaseRequest, RunTarget,
};
use tokio::{
    sync::{OwnedRwLockReadGuard, RwLock},
    time::Instant,
};

use subtle::ConstantTimeEq as _;

use super::{Error, LocalMachine, Scope};

#[derive(Debug, Default)]
pub struct DeployLeases {
    environments: Mutex<HashMap<Namespace, Environment>>,
}

#[derive(Debug, Default)]
struct Environment {
    grant: Option<Grant>,
    epoch: u64,
    /// Every admitted step, leased or an Operator's with no lease, holds this shared until
    /// its work ends, so no new grant lands while it still runs.
    steps: Arc<RwLock<()>>,
    /// Held shared by leased steps alone, so a step with no lease never starts beside one
    /// that outlived its lease.
    leased: Arc<RwLock<()>>,
}

#[derive(Debug)]
struct Grant {
    lease_id: DeployLeaseId,
    holder_run: DeploymentLogId,
    resend_key: DeployLeaseResendKey,
    ttl: Duration,
    deadline: Instant,
}

impl Grant {
    fn live(&self, now: Instant) -> bool {
        now < self.deadline
    }

    fn expires_in_seconds(&self, now: Instant) -> u64 {
        self.deadline.saturating_duration_since(now).as_secs()
    }
}

/// Whether two secrets are equal, compared in constant time.
fn same(left: &str, right: &str) -> bool {
    bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

/// An admitted step's hold on its lease, released when the step answers.
#[derive(Debug)]
pub struct DeployFence {
    _steps: Vec<OwnedRwLockReadGuard<()>>,
    /// The Environments the step was admitted in.
    covers: BTreeSet<Namespace>,
}

impl DeployFence {
    /// The Environments the step was admitted in, for a step that learns what it touches
    /// only once it runs.
    #[must_use]
    pub fn covers(&self) -> &BTreeSet<Namespace> {
        &self.covers
    }
}

impl DeployLeases {
    fn environments(&self) -> std::sync::MutexGuard<'_, HashMap<Namespace, Environment>> {
        self.environments
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub fn acquire(&self, request: AcquireDeployLeaseRequest, now: Instant) -> DeployLeaseAcquired {
        let ttl = Duration::from_secs(request.ttl_seconds.clamp(1, MAX_DEPLOY_LEASE_TTL_SECONDS));
        let mut environments = self.environments();
        let environment = environments.entry(request.environment).or_default();
        if let Some(grant) = &environment.grant
            && grant.live(now)
        {
            return if same(grant.resend_key.as_str(), request.resend_key.as_str()) {
                DeployLeaseAcquired::Granted {
                    lease_id: grant.lease_id,
                    epoch: environment.epoch,
                    expires_in_seconds: grant.expires_in_seconds(now),
                }
            } else {
                DeployLeaseAcquired::Held {
                    holder_run: Some(grant.holder_run.clone()),
                    expires_in_seconds: grant.expires_in_seconds(now),
                }
            };
        }
        // A step admitted before, under a lease since ended or with none, still runs: the
        // next grant waits for it.
        if environment.steps.try_write().is_err() {
            return DeployLeaseAcquired::Held {
                holder_run: None,
                expires_in_seconds: 0,
            };
        }
        environment.epoch += 1;
        let grant = Grant {
            lease_id: DeployLeaseId::random(),
            holder_run: request.holder_run,
            resend_key: request.resend_key,
            ttl,
            deadline: now + ttl,
        };
        let granted = DeployLeaseAcquired::Granted {
            lease_id: grant.lease_id,
            epoch: environment.epoch,
            expires_in_seconds: grant.expires_in_seconds(now),
        };
        environment.grant = Some(grant);
        granted
    }

    /// Whether `lease_id` is `environment`'s grant here, live or lapsed.
    #[must_use]
    pub fn granted(&self, environment: &Namespace, lease_id: DeployLeaseId) -> bool {
        self.environments()
            .get(environment)
            .and_then(|environment| environment.grant.as_ref())
            .is_some_and(|grant| grant.lease_id == lease_id)
    }

    #[must_use]
    pub fn renew(&self, request: &RenewDeployLeaseRequest, now: Instant) -> DeployLeaseRenewed {
        let mut environments = self.environments();
        let Some(grant) = environments
            .values_mut()
            .filter_map(|environment| environment.grant.as_mut())
            .find(|grant| {
                same(grant.lease_id.as_str(), request.lease_id.as_str()) && grant.live(now)
            })
        else {
            return DeployLeaseRenewed::Lost;
        };
        grant.deadline = now + grant.ttl;
        DeployLeaseRenewed::Renewed {
            expires_in_seconds: grant.expires_in_seconds(now),
        }
    }

    #[must_use]
    pub fn release(
        &self,
        request: &ReleaseDeployLeaseRequest,
        now: Instant,
    ) -> DeployLeaseReleased {
        let mut environments = self.environments();
        let Some(environment) = environments.values_mut().find(|environment| {
            environment
                .grant
                .as_ref()
                .is_some_and(|grant| same(grant.lease_id.as_str(), request.lease_id.as_str()))
        }) else {
            return DeployLeaseReleased::Lost;
        };
        let held_throughout = environment
            .grant
            .take()
            .is_some_and(|grant| grant.live(now));
        DeployLeaseReleased::Released { held_throughout }
    }

    /// End `environment`'s grant at once, then wait until every step admitted under it has
    /// ended. A new grant waits for them too, so a cancelled break still leaves none live.
    pub async fn break_lease(&self, request: BreakDeployLeaseRequest) -> DeployLeaseBroken {
        let now = Instant::now();
        let (ended, steps) = {
            let mut environments = self.environments();
            let environment = environments.entry(request.environment).or_default();
            (environment.grant.take(), Arc::clone(&environment.steps))
        };
        let _quiet = steps.write().await;
        DeployLeaseBroken {
            holder_run: ended
                .filter(|grant| grant.live(now))
                .map(|grant| grant.holder_run),
        }
    }

    /// Admit a step carrying `lease`: it must be the current live grant for its Environment.
    fn admit(&self, lease: &DeployLease, now: Instant) -> Option<DeployFence> {
        let environments = self.environments();
        let held = environments.get(&lease.environment)?;
        held.grant.as_ref().filter(|grant| {
            same(grant.lease_id.as_str(), lease.lease_id.as_str()) && grant.live(now)
        })?;
        // Fails only while a break waits for the steps before it.
        let step = Arc::clone(&held.steps).try_read_owned().ok()?;
        let leased = Arc::clone(&held.leased).try_read_owned().ok()?;
        Some(DeployFence {
            _steps: vec![leased, step],
            covers: BTreeSet::from([lease.environment.clone()]),
        })
    }

    /// Admit a step with no lease in `environments`: refused while another run holds a live
    /// lease on any of them, or a step of an ended lease still runs there, and otherwise
    /// held so no grant lands until the step's work ends.
    fn admit_unleased(
        &self,
        environments: &BTreeSet<Namespace>,
        now: Instant,
    ) -> Option<DeployFence> {
        let mut held = self.environments();
        let mut steps = Vec::new();
        for name in environments {
            let environment = held.entry(name.clone()).or_default();
            if environment
                .grant
                .as_ref()
                .is_some_and(|grant| grant.live(now))
            {
                return None;
            }
            // Held only for this check: no leased step can start while the steps lock
            // below is held, since no grant can land.
            drop(Arc::clone(&environment.leased).try_write_owned().ok()?);
            steps.push(Arc::clone(&environment.steps).try_read_owned().ok()?);
        }
        Some(DeployFence {
            _steps: steps,
            covers: environments.clone(),
        })
    }
}

/// What a fenced step changes or reads on this Machine, so the Machine can check it lies in
/// the Environment of the lease the step carries.
#[derive(Clone, Copy, Debug)]
pub enum Touches<'a> {
    /// A copy listing, which reads for a first-copy decision in the lease's own Environment.
    Listing,
    Want(&'a ContainerWant),
    Container(&'a ContainerId),
    Environment(&'a Namespace),
    Volumes(&'a [&'a DockerVolumeName]),
    /// Kept Volumes, anonymous, whose Environment only this Machine's record of each knows.
    KeptVolumes(&'a [DockerVolumeName]),
}

/// The Environments a step touches, and whether some part of it lies in none.
#[derive(Debug, Default)]
struct Touched {
    environments: BTreeSet<Namespace>,
    outside: bool,
}

impl Touched {
    fn add(&mut self, environment: Option<Namespace>) {
        match environment {
            Some(environment) => {
                self.environments.insert(environment);
            }
            None => self.outside = true,
        }
    }
}

/// Runs `work` in its own task under `fence`, so a caller that stops waiting never frees
/// the Environment while the step it admitted still runs.
///
/// # Errors
///
/// The task's join error, when the work panicked or the runtime is shutting down.
pub async fn under<F>(
    fence: Option<DeployFence>,
    work: F,
) -> Result<F::Output, tokio::task::JoinError>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let Some(fence) = fence else {
        return Ok(work.await);
    };
    detached(async move {
        let _fence = fence;
        work.await
    })
    .await
}

/// Runs `work` in its own task, for a step that takes its fence inside, so a caller that
/// stops waiting never drops that fence while the step still runs.
///
/// # Errors
///
/// The task's join error, when the work panicked or the runtime is shutting down.
pub async fn detached<F>(work: F) -> Result<F::Output, tokio::task::JoinError>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(crate::progress::carried(work)).await
}

impl LocalMachine {
    #[expect(clippy::unused_async, reason = "served by the pass-through handlers")]
    pub async fn acquire_deploy_lease(
        &self,
        request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, Error> {
        self.refuse_read_only()?;
        Ok(self.deploy_leases.acquire(request, Instant::now()))
    }

    #[expect(clippy::unused_async, reason = "served by the pass-through handlers")]
    pub async fn renew_deploy_lease(
        &self,
        request: RenewDeployLeaseRequest,
    ) -> Result<DeployLeaseRenewed, Error> {
        self.refuse_read_only()?;
        Ok(self.deploy_leases.renew(&request, Instant::now()))
    }

    #[expect(clippy::unused_async, reason = "served by the pass-through handlers")]
    pub async fn release_deploy_lease(
        &self,
        request: ReleaseDeployLeaseRequest,
    ) -> Result<DeployLeaseReleased, Error> {
        self.refuse_read_only()?;
        Ok(self.deploy_leases.release(&request, Instant::now()))
    }

    pub async fn break_deploy_lease(
        &self,
        request: BreakDeployLeaseRequest,
    ) -> Result<DeployLeaseBroken, Error> {
        self.refuse_read_only()?;
        Ok(self.deploy_leases.break_lease(request).await)
    }

    /// Admit a step that carries `lease`, held until its work ends ([`under`]). A step with
    /// no lease passes from a Full caller, a person at this Server or a Device of theirs,
    /// who can break any lease anyway. An Operator's is refused while another run holds a
    /// live lease on an Environment it touches, and otherwise holds those Environments so
    /// no grant lands mid-step.
    ///
    /// # Errors
    ///
    /// [`Error::DeployLeaseLost`] when `lease` is not this Machine's current live grant for
    /// its Environment, or the step touches anything outside that Environment,
    /// [`Error::DeployLeaseHeld`] for an Operator's step with no lease in a leased
    /// Environment, and [`Error::ReadOnly`] for a read-only caller with a lease.
    pub async fn deploy_fence(
        &self,
        lease: Option<&DeployLease>,
        touches: Touches<'_>,
    ) -> Result<Option<DeployFence>, Error> {
        let Some(lease) = lease else {
            if matches!(self.scope_now()?, Scope::Full(_)) {
                return Ok(None);
            }
            // A part of the step in no Environment is outside every lease, so only the
            // Environments it does touch are held.
            let touched = self.touched(touches).await?;
            return self
                .deploy_leases
                .admit_unleased(&touched.environments, Instant::now())
                .map(Some)
                .ok_or(Error::DeployLeaseHeld);
        };
        self.refuse_read_only()?;
        // A lapsed lease is refused as lost before a lookup of a Container the newer run
        // may have removed answers in its place.
        if self.deploy_leases.admit(lease, Instant::now()).is_none() {
            return Err(Error::DeployLeaseLost);
        }
        let touched = self.touched(touches).await?;
        if touched.outside
            || touched
                .environments
                .iter()
                .any(|environment| *environment != lease.environment)
        {
            return Err(Error::DeployLeaseLost);
        }
        self.deploy_leases
            .admit(lease, Instant::now())
            .map(Some)
            .ok_or(Error::DeployLeaseLost)
    }

    async fn touched(&self, touches: Touches<'_>) -> Result<Touched, Error> {
        let mut touched = Touched::default();
        match touches {
            Touches::Listing => {}
            Touches::Environment(environment) => touched.add(Some(environment.clone())),
            // A Container already gone touches nothing, so a resent removal converges.
            Touches::Container(id) => {
                if let Some(environment) = self.container_environment(id).await? {
                    touched.add(Some(environment));
                }
            }
            Touches::KeptVolumes(names) => {
                let lifecycle = self.docker()?.lifecycle();
                for name in names {
                    // A name this Machine kept no Volume under: its removal answers that,
                    // and touches nothing.
                    if let Some(environment) = lifecycle.kept_environment(name).await? {
                        touched.add(Some(environment));
                    }
                }
            }
            Touches::Volumes(names) => {
                for name in names {
                    touched.add(self.volume_environment(name).await?);
                }
            }
            Touches::Want(want) => {
                let locator = match want {
                    ContainerWant::Running {
                        container: RunTarget::New(new),
                        ..
                    } => {
                        touched.add(Some(new.slot.namespace.clone()));
                        let mounted: Vec<_> = new
                            .resolved_spec
                            .volume_graph()
                            .mounted_volumes()
                            .filter_map(|volume| volume.source.managed_docker_volume_name())
                            .collect();
                        for name in mounted {
                            touched.add(self.volume_environment(name).await?);
                        }
                        return Ok(touched);
                    }
                    ContainerWant::Running {
                        container: RunTarget::Existing(locator),
                        ..
                    }
                    | ContainerWant::Stopped {
                        container: locator, ..
                    }
                    | ContainerWant::Gone {
                        container: locator, ..
                    }
                    | ContainerWant::Out {
                        container: locator, ..
                    } => locator,
                    ContainerWant::Held {
                        container: locator,
                        handoff,
                        ..
                    } => {
                        // The slot that takes this copy's place is touched too: a Restore
                        // of the hand-off may remove what fills it.
                        if let Some(slot) = handoff {
                            touched.add(Some(slot.namespace.clone()));
                        }
                        locator
                    }
                };
                match locator {
                    ContainerLocator::Key(slot) => touched.add(Some(slot.namespace.clone())),
                    ContainerLocator::Id(id) => {
                        if let Some(environment) = self.container_environment(id).await? {
                            touched.add(Some(environment));
                        }
                    }
                }
            }
        }
        Ok(touched)
    }

    /// The Environment of Container `id`, or `None` when Docker has no such Container.
    async fn container_environment(&self, id: &ContainerId) -> Result<Option<Namespace>, Error> {
        match self
            .docker()?
            .observation()
            .inspect_managed(id, &self.record().id())
            .await
        {
            Ok(observed) => Ok(Some(observed.identity().namespace)),
            Err(crate::docker::Error::ContainerNotFound(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn volume_environment(
        &self,
        name: &DockerVolumeName,
    ) -> Result<Option<Namespace>, Error> {
        Ok(self.docker()?.volumes().volume_environment(name).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(name: &str) -> Namespace {
        Namespace::parse(name).unwrap()
    }

    fn run(name: &str) -> DeploymentLogId {
        DeploymentLogId::parse(name).unwrap()
    }

    /// The resend key run `holder` keeps to itself.
    fn key(holder: &str) -> DeployLeaseResendKey {
        let sum: u32 = holder.bytes().map(u32::from).sum();
        DeployLeaseResendKey::parse(format!("{sum:032x}")).unwrap()
    }

    fn ask(leases: &DeployLeases, holder: &str, now: Instant) -> DeployLeaseAcquired {
        ask_with(leases, holder, key(holder), now)
    }

    fn ask_with(
        leases: &DeployLeases,
        holder: &str,
        resend_key: DeployLeaseResendKey,
        now: Instant,
    ) -> DeployLeaseAcquired {
        leases.acquire(
            AcquireDeployLeaseRequest {
                environment: environment("web"),
                holder_run: run(holder),
                resend_key,
                ttl_seconds: 30,
            },
            now,
        )
    }

    #[tokio::test]
    async fn a_break_ends_the_grant_at_once_even_if_cancelled_mid_wait() {
        let leases = DeployLeases::default();
        let start = Instant::now();
        let lease = granted(ask(&leases, "deploy-1", start));
        let step = leases.admit(&on("web", lease), start).unwrap();
        {
            let mut broken = std::pin::pin!(leases.break_lease(BreakDeployLeaseRequest {
                environment: environment("web"),
            }));
            assert!(futures_util::poll!(broken.as_mut()).is_pending());
        }
        assert!(
            leases.admit(&on("web", lease), start).is_none(),
            "the cancelled break already ended the grant"
        );
        drop(step);
        assert_eq!(
            leases
                .break_lease(BreakDeployLeaseRequest {
                    environment: environment("web"),
                })
                .await,
            DeployLeaseBroken { holder_run: None },
            "nothing left to break"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_break_of_a_lapsed_grant_names_no_holder() {
        let leases = DeployLeases::default();
        granted(ask(&leases, "deploy-1", Instant::now()));
        tokio::time::advance(Duration::from_secs(31)).await;
        assert_eq!(
            leases
                .break_lease(BreakDeployLeaseRequest {
                    environment: environment("web"),
                })
                .await,
            DeployLeaseBroken { holder_run: None }
        );
    }

    #[test]
    fn no_unleased_step_starts_beside_a_step_of_an_ended_lease() {
        let leases = DeployLeases::default();
        let start = Instant::now();
        let lease = granted(ask(&leases, "deploy-1", start));
        let step = leases.admit(&on("web", lease), start).unwrap();
        assert_eq!(
            leases.release(&ReleaseDeployLeaseRequest { lease_id: lease }, start),
            DeployLeaseReleased::Released {
                held_throughout: true
            }
        );
        let web = BTreeSet::from([environment("web")]);
        assert!(leases.admit_unleased(&web, start).is_none());
        drop(step);
        assert!(leases.admit_unleased(&web, start).is_some());
    }

    #[test]
    fn knowing_the_holder_s_run_name_gets_no_lease() {
        let leases = DeployLeases::default();
        let start = Instant::now();
        let lease = granted(ask(&leases, "deploy-1", start));
        let stolen = ask_with(&leases, "deploy-1", DeployLeaseResendKey::random(), start);
        assert_eq!(
            stolen,
            DeployLeaseAcquired::Held {
                holder_run: Some(run("deploy-1")),
                expires_in_seconds: 30,
            },
            "a resend without the run's key learns no lease ID"
        );
        assert_eq!(granted(ask(&leases, "deploy-1", start)), lease);
    }

    fn on(environment_name: &str, lease_id: DeployLeaseId) -> DeployLease {
        DeployLease {
            environment: environment(environment_name),
            lease_id,
        }
    }

    fn granted(acquired: DeployLeaseAcquired) -> DeployLeaseId {
        match acquired {
            DeployLeaseAcquired::Granted { lease_id, .. } => lease_id,
            held @ DeployLeaseAcquired::Held { .. } => panic!("expected a grant, got {held:?}"),
        }
    }

    #[test]
    fn a_lapsed_lease_is_refused_and_passes_to_the_next_run() {
        let leases = DeployLeases::default();
        let start = Instant::now();
        let first = granted(ask(&leases, "deploy-1", start));
        assert!(matches!(
            ask(&leases, "deploy-2", start),
            DeployLeaseAcquired::Held { .. }
        ));
        assert_eq!(
            granted(ask(&leases, "deploy-1", start)),
            first,
            "a resend gets its grant"
        );

        let lapsed = start + Duration::from_secs(31);
        assert!(leases.admit(&on("web", first), lapsed).is_none());
        assert_eq!(
            leases.renew(&RenewDeployLeaseRequest { lease_id: first }, lapsed),
            DeployLeaseRenewed::Lost
        );
        let second = granted(ask(&leases, "deploy-2", lapsed));
        assert_ne!(first, second);
        assert!(leases.admit(&on("web", first), lapsed).is_none());
        assert!(leases.admit(&on("web", second), lapsed).is_some());
        assert!(leases.admit(&on("api", second), lapsed).is_none());
        assert_eq!(
            leases.release(&ReleaseDeployLeaseRequest { lease_id: first }, lapsed),
            DeployLeaseReleased::Lost
        );
        assert_eq!(
            leases.release(&ReleaseDeployLeaseRequest { lease_id: second }, lapsed),
            DeployLeaseReleased::Released {
                held_throughout: true
            }
        );
    }

    #[test]
    fn a_release_after_the_ttl_lapsed_reports_it_was_not_held_throughout() {
        let leases = DeployLeases::default();
        let start = Instant::now();
        let lease = granted(ask(&leases, "deploy-1", start));
        assert_eq!(
            leases.renew(
                &RenewDeployLeaseRequest { lease_id: lease },
                start + Duration::from_secs(20)
            ),
            DeployLeaseRenewed::Renewed {
                expires_in_seconds: 30
            }
        );
        assert!(
            leases
                .admit(&on("web", lease), start + Duration::from_secs(45))
                .is_some()
        );
        assert_eq!(
            leases.release(
                &ReleaseDeployLeaseRequest { lease_id: lease },
                start + Duration::from_secs(51)
            ),
            DeployLeaseReleased::Released {
                held_throughout: false
            }
        );
        assert_eq!(
            leases.release(
                &ReleaseDeployLeaseRequest { lease_id: lease },
                start + Duration::from_secs(51)
            ),
            DeployLeaseReleased::Lost,
            "a resent release never reads as success"
        );
    }

    #[test]
    fn no_new_grant_lands_while_a_step_of_a_released_lease_runs() {
        let leases = DeployLeases::default();
        let start = Instant::now();
        let lease = granted(ask(&leases, "deploy-1", start));
        let step = leases.admit(&on("web", lease), start).unwrap();
        assert_eq!(
            leases.release(&ReleaseDeployLeaseRequest { lease_id: lease }, start),
            DeployLeaseReleased::Released {
                held_throughout: true
            }
        );
        assert_eq!(
            ask(&leases, "deploy-2", start),
            DeployLeaseAcquired::Held {
                holder_run: None,
                expires_in_seconds: 0,
            }
        );
        drop(step);
        granted(ask(&leases, "deploy-2", start));
    }

    #[tokio::test]
    async fn no_new_grant_or_break_lands_while_a_step_of_the_lapsed_lease_runs() {
        let leases = DeployLeases::default();
        let start = Instant::now();
        let lease = granted(ask(&leases, "deploy-1", start));
        let step = leases.admit(&on("web", lease), start).unwrap();
        let lapsed = start + Duration::from_secs(31);
        assert!(matches!(
            ask(&leases, "deploy-2", lapsed),
            DeployLeaseAcquired::Held {
                expires_in_seconds: 0,
                ..
            }
        ));
        let mut broken = std::pin::pin!(leases.break_lease(BreakDeployLeaseRequest {
            environment: environment("web"),
        }));
        assert!(futures_util::poll!(broken.as_mut()).is_pending());
        drop(step);
        assert_eq!(
            broken.await,
            DeployLeaseBroken {
                holder_run: Some(run("deploy-1"))
            }
        );
        granted(ask(&leases, "deploy-2", lapsed));
    }
}
