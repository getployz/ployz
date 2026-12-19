//! Machine admission, taken only here. Each piece of work takes the claims
//! [`ployz_decide::order::Work`] gives it, in that order: the create lock, then its
//! Service's claim, then the access gate (the admission lock), shared for effects and
//! exclusive for work that runs alone, then the installation guard that keeps an upgrade
//! or `ployzd install` out. The switch, when work takes it, comes before all of them, as
//! [`super::switch`] sets out, so no two callers take them in different orders.
//!
//! A rotation write, start, stop or removal holds only its own Service's claim and the
//! gate shared, so it waits on its own Service's work and on work that runs alone, never
//! on another Service's Docker create. Creates run one at a time under the create lock,
//! and take their Service's claim and the gate only for the start that follows. Work that
//! runs alone takes the create lock first, so it waits out the create under way without
//! holding the gate, and every effect queued behind it still runs. Membership work (a
//! Register, a join approval, a Forget) takes the membership lock and the gate shared, so
//! a join answers while a Deploy's creates queue, and still waits for work that runs alone
//! and for a key change, which hold the gate exclusive.
//!
//! Admitted work is detached from its RPC: a caller that stops waiting does not abandon
//! it halfway, and the task holds its claims until the work ends. Work run through
//! [`LocalMachine::finish_shared_with_caller`] is the one exception: it learns when its
//! caller stops waiting, and a registry pull, or a peer image transfer not yet tagging,
//! then stops. The sweep
//! of its staging names runs off the gate.
//!
//! Each piece of admitted work checks the caller's access once its claims are taken,
//! against the keys as they stand, and acts at the scope that check found: removing a key
//! takes the switch, the create lock and the gate exclusive, so a caller removed while its
//! work waited is refused before any effect, and one that lost only its Device slot acts
//! as an Operator.

use ployz_core::{QualifiedService, RpcErrorCode};
use ployz_decide::order::{Claim, Side, Work};
use tracing::Instrument as _;

use super::{Checked, Error, LocalMachine};

const PROGRESS_SYNC_PROBE: &str = "progress-sync-probe";

/// This Machine inside work admitted to run, which no one else can build: `finish_*` hands
/// one to the work after the call passed admission under its claims, at the scope its
/// caller holds then, owning the handle so the work outlives its RPC.
pub(crate) struct Admission(Checked);

impl std::ops::Deref for Admission {
    type Target = Checked;

    fn deref(&self) -> &Checked {
        &self.0
    }
}

/// This Machine inside work that holds the installation guard and no claim, which only
/// [`LocalMachine::finish_installed`] makes. The work takes the claims it needs for each
/// effect itself, so a drain inside it holds none, and takes each through
/// [`Installed::exclusive_turn`] or [`Installed::removal_turn`]. It reads no scope until
/// then.
pub(crate) struct Installed(LocalMachine);

/// Claims taken in [`Claim`]'s order, held until dropped.
pub(crate) struct Claimed {
    _held: Vec<Box<dyn std::any::Any + Send + Sync>>,
}

impl super::call::Held for Claimed {}

/// Every effect's claims for work that runs alone, held by work
/// [`LocalMachine::finish_installed`] runs, and this Machine serving the call at the
/// access its caller holds under them. Only [`Installed::exclusive_turn`] makes one, so
/// an effect that takes one never runs for a caller removed while the work waited, nor
/// at a scope the caller lost meanwhile.
pub(crate) struct ExclusiveTurn {
    local: Checked,
    _claims: Claimed,
}

/// One Service's claim and the gate shared, held for one effect on a copy of that
/// Service (or the gate alone, for a Container Docker no longer has), and this Machine serving the call at the access its caller holds under them.
/// Only [`Installed::removal_turn`], [`Admission::service_turn`] and
/// [`LocalMachine::finish_service`] make one.
pub(crate) struct ServiceTurn {
    local: Checked,
    _claims: Claimed,
}

impl std::ops::Deref for Installed {
    type Target = LocalMachine;

    fn deref(&self) -> &LocalMachine {
        &self.0
    }
}

impl std::ops::Deref for ExclusiveTurn {
    type Target = Checked;

    fn deref(&self) -> &Checked {
        &self.local
    }
}

impl std::ops::Deref for ServiceTurn {
    type Target = Checked;

    fn deref(&self) -> &Checked {
        &self.local
    }
}

impl Installed {
    /// The claims of work that runs alone, with the caller's access checked under them.
    ///
    /// # Errors
    /// Returns [`Error::ManagementRevoked`] when this Machine no longer accepts the
    /// caller's key.
    pub(crate) async fn exclusive_turn(&self) -> Result<ExclusiveTurn, Error> {
        let claims = self.0.claim_all(&Work::Whole).await;
        Ok(ExclusiveTurn {
            local: self.0.clone().checked_under(&claims)?,
            _claims: claims,
        })
    }

    /// `service`'s claim, for removing one of its copies, and the claim of the copy that
    /// replaced it when that copy runs under another name since a rename: the removal reads
    /// whether the replacement still runs and routes, which its own rotation writes and
    /// stops change under its own name's claim.
    ///
    /// # Errors
    /// Returns [`Error::ManagementRevoked`] when this Machine no longer accepts the
    /// caller's key.
    pub(crate) async fn removal_turn(
        &self,
        service: &QualifiedService,
        replacement: Option<&ployz_core::ContainerId>,
    ) -> Result<ServiceTurn, Error> {
        let renamed = match replacement {
            Some(id) => match self.0.service_of(id).await {
                Ok(replacement) => Some(replacement),
                // A replacement Docker no longer has routes nothing, and the removal keeps
                // the Volumes it would have relied on it for.
                Err(Error::Docker(error)) if error.rpc_code() == RpcErrorCode::NotFound => None,
                Err(error) => return Err(error),
            },
            None => None,
        };
        match renamed {
            Some(replacement) => {
                self.0
                    .commit_turn(&Work::Retire {
                        copy: service.clone(),
                        replacement,
                    })
                    .await
            }
            None => self.0.service_turn(service).await,
        }
    }

    /// The gate shared alone, for an effect on records of a Container Docker no longer
    /// has, with the caller's access checked under it.
    ///
    /// # Errors
    /// Returns [`Error::ManagementRevoked`] when this Machine no longer accepts the
    /// caller's key.
    pub(crate) async fn free_turn(&self) -> Result<ServiceTurn, Error> {
        self.0.commit_turn(&Work::Free).await
    }

    /// `service`'s claim shared and the gate shared, for a stop of one of its copies:
    /// other stops of the Service run beside it, and its rotation writes, starts and
    /// removals wait for it. The caller's access is checked under them.
    ///
    /// # Errors
    /// Returns [`Error::ManagementRevoked`] when this Machine no longer accepts the
    /// caller's key.
    pub(crate) async fn stop_turn(&self, service: &QualifiedService) -> Result<ServiceTurn, Error> {
        self.0.commit_turn(&Work::Stop(service.clone())).await
    }

    /// `service`'s claim shared alone, for withdrawing one of its copies from routing, so
    /// a removal reading the copy's withdrawal finishes before it or reads it.
    pub(crate) async fn withdrawal_claim(&self, service: &QualifiedService) -> Claimed {
        self.0.claim(Work::Withdraw(service.clone()).commit()).await
    }
}

impl Admission {
    /// `service`'s claim and the gate shared, for the start that follows a create, with
    /// the caller's access checked again under them.
    ///
    /// # Errors
    /// Returns [`Error::ManagementRevoked`] when this Machine no longer accepts the
    /// caller's key.
    pub(crate) async fn service_turn(
        &self,
        service: &QualifiedService,
    ) -> Result<ServiceTurn, Error> {
        self.0.service_turn(service).await
    }
}

impl LocalMachine {
    /// Admit work under installation exclusion only, taking no claim in Machine
    /// admission. Builds and image ingest use it alone; admitted work adds its claims.
    pub(crate) fn admit_installation(&self) -> Result<crate::mutation::MutationGuard, Error> {
        self.require_management_access()?;
        Ok(self.owner.mutation_gate().try_mutation()?)
    }

    /// Run `work` alone: no other admitted work runs on this Machine meanwhile.
    pub(super) async fn finish_mutation<T, F, Fut>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let claims = self.claim_all(&Work::Whole).await;
        self.finish_admitted(claims, work).await
    }

    /// [`Self::finish_mutation`], unless `abandon` resolves before its claims are all
    /// taken: `None` then. Once admitted, `work` runs to its end.
    pub(super) async fn finish_mutation_unless<T, F, Fut>(
        &self,
        abandon: impl std::future::Future<Output = ()>,
        work: F,
    ) -> Result<Option<T>, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let claims = tokio::select! {
            biased;
            () = abandon => return Ok(None),
            claims = self.claim_all(&Work::Whole) => claims,
        };
        self.finish_admitted(claims, work).await.map(Some)
    }

    /// Run `work`, membership work, one at a time and beside effects: it waits for work
    /// that runs alone and a key change, never for a create.
    pub(super) async fn finish_members<T, F, Fut>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let claims = self.claim_all(&Work::Members).await;
        self.finish_admitted(claims, work).await
    }

    /// Boot-only membership recovery before the daemon serves requests. Takes the in-process
    /// membership claims without `MutationGate`, because `ployzd install` and `upgrade-worker`
    /// hold the installation lock while restarting the daemon.
    pub(super) async fn boot_members_claim(
        &self,
        _boot: &crate::machine::waypost::BootRecovery,
    ) -> Claimed {
        self.claim_all(&Work::Members).await
    }

    /// Run `work`, a change to the keys this Machine trusts, alone and between switch
    /// steps.
    pub(super) async fn finish_keys<T, F, Fut>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let claims = self.claim_all(&Work::Keys).await;
        self.finish_admitted(claims, work).await
    }

    pub(super) async fn finish_volume_delete<T, F, Fut>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let claims = self.claim_all(&Work::VolumeDelete).await;
        self.finish_admitted(claims, work).await
    }

    /// Run `work` on one of `service`'s copies, beside work on other Services.
    pub(super) async fn finish_service<T, F, Fut>(
        &self,
        service: &QualifiedService,
        work: F,
    ) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(ServiceTurn) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let claims = self.claim_all(&Work::Service(service.clone())).await;
        let local = self.clone().checked_under(&claims)?;
        let installation = local.admit_installation()?;
        let turn = ServiceTurn {
            local,
            _claims: claims,
        };
        tokio::spawn(
            crate::progress::carried(async move {
                let _installation = installation;
                work(turn).await
            })
            .in_current_span(),
        )
        .await?
    }

    /// Run a create of a copy of `service` under the create lock, one at a time. The work
    /// takes `service`'s claim and the gate for its start through
    /// [`Admission::service_turn`].
    pub(super) async fn finish_create<T, F, Fut>(
        &self,
        service: &QualifiedService,
        work: F,
    ) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let claims = self.claim(Work::Create(service.clone()).admit()).await;
        self.finish_admitted(claims, work).await
    }

    /// Run `work` beside other shared work, while no work that runs alone runs.
    pub(super) async fn finish_shared<T, F, Fut>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let claims = self.claim_all(&Work::Free).await;
        self.finish_admitted(claims, work).await
    }

    /// [`Self::finish_shared`], handing `work` a token cancelled once this call's caller
    /// stops waiting, so work that stops on it frees the gate for the next caller.
    pub(super) async fn finish_shared_with_caller<T, F, Fut>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission, tokio_util::sync::CancellationToken) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let gone = tokio_util::sync::CancellationToken::new();
        let _caller = gone.clone().drop_guard();
        self.finish_shared(move |local| work(local, gone)).await
    }

    async fn finish_admitted<T, F, Fut>(&self, claims: Claimed, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Admission) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let local = self.clone().checked_under(&claims)?;
        let installation = local.admit_installation()?;
        let admission = Admission(local);
        tokio::spawn(
            crate::progress::carried(async move {
                let _held = (claims, installation);
                work(admission).await
            })
            .in_current_span(),
        )
        .await?
    }

    /// Run `work` holding the installation guard and no claim. The caller's access is
    /// checked now, so a removed caller drains nothing, and again under each turn the work
    /// takes, which serves the call at the scope that check finds.
    pub(super) async fn finish_installed<T, F, Fut>(&self, work: F) -> Result<T, Error>
    where
        T: Send + 'static,
        F: FnOnce(Installed) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let installation = self.admit_installation()?;
        let running = self.owner.installed_work().read_owned().await;
        let installed = Installed(self.clone());
        tokio::spawn(
            crate::progress::carried(async move {
                let _held = (installation, running);
                work(installed).await
            })
            .in_current_span(),
        )
        .await?
    }

    #[must_use]
    pub fn progress(&self) -> (crate::progress::Pulse, crate::progress::Probe) {
        use futures_util::FutureExt as _;
        let local = self.clone();
        let probe: crate::progress::Probe = std::sync::Arc::new(move || {
            let docker = local
                .containers()
                .map(crate::docker::ContainerRuntime::local_docker);
            let liveness = &local.owner.claims().liveness;
            let sync = liveness.synced_write(local.owner.data_dir().join(PROGRESS_SYNC_PROBE));
            liveness
                .check(move || {
                    let ping = async move {
                        match docker {
                            Some(docker) => docker.ping().await,
                            None => false,
                        }
                    };
                    crate::progress::answers(ping, sync).boxed()
                })
                .boxed()
        });
        (self.owner.claims().pulse.clone(), probe)
    }

    async fn service_turn(&self, service: &QualifiedService) -> Result<ServiceTurn, Error> {
        self.commit_turn(&Work::Service(service.clone())).await
    }

    pub(crate) async fn unless_departing(&self) -> Result<ServiceTurn, Error> {
        let turn = self.commit_turn(&Work::Free).await?;
        self.refuse_departing()?;
        Ok(turn)
    }

    /// `service`'s claim, held until dropped, as an effect on one of its copies holds it.
    #[cfg(test)]
    pub(super) async fn claim_service(&self, service: &QualifiedService) -> Claimed {
        self.claim(Work::Service(service.clone()).commit()).await
    }

    #[cfg(test)]
    pub(super) async fn claim_whole(&self) -> Claimed {
        self.claim_all(&Work::Whole).await
    }

    /// `work`'s commit claims, with the caller's access checked under them.
    async fn commit_turn(&self, work: &Work<QualifiedService>) -> Result<ServiceTurn, Error> {
        let claims = self.claim(work.commit()).await;
        Ok(ServiceTurn {
            local: self.clone().checked_under(&claims)?,
            _claims: claims,
        })
    }

    /// `work`'s admission and commit claims, for work whose one effect holds both.
    async fn claim_all(&self, work: &Work<QualifiedService>) -> Claimed {
        self.claim(work.admit().into_iter().chain(work.commit()).collect())
            .await
    }

    /// Take `claims`, which the decision gives in order, checking nothing. Work holding
    /// them never asks for the installation guard after them, since only `finish_*`
    /// takes that.
    async fn claim(&self, claims: Vec<Claim<QualifiedService>>) -> Claimed {
        let mut held: Vec<Box<dyn std::any::Any + Send + Sync>> = Vec::with_capacity(claims.len());
        for claim in claims {
            let span = tracing::info_span!(
                target: crate::trace::TARGET,
                "claim",
                otel.name = claim_name(&claim),
            );
            let line = matches!(claim, Claim::Creates).then_some(&self.owner.claims().creates_line);
            held.push(
                crate::progress::queued(line, async {
                    match claim {
                        Claim::Switch => Box::new(self.take_switch().await)
                            as Box<dyn std::any::Any + Send + Sync>,
                        Claim::Creates => Box::new(self.owner.claims().creates().await),
                        Claim::Members => Box::new(self.owner.claims().members().await),
                        Claim::Service(service, Side::Shared) => {
                            Box::new(self.owner.claims().service(&service).read_owned().await)
                        }
                        Claim::Service(service, Side::Exclusive) => {
                            Box::new(self.owner.claims().service(&service).write_owned().await)
                        }
                        Claim::Gate(Side::Shared) => {
                            Box::new(self.owner.admission_lock().read_owned().await)
                        }
                        Claim::Gate(Side::Exclusive) => {
                            Box::new(self.owner.admission_lock().write_owned().await)
                        }
                        Claim::Stops => Box::new(self.owner.claims().stop_slot().await),
                    }
                })
                .instrument(span)
                .await,
            );
        }
        Claimed { _held: held }
    }

    /// Wait until no create is under way: one that has made a slot's Container has also
    /// written its spec.
    pub(super) async fn wait_for_creates(&self) {
        let claims = self.owner.claims();
        drop(crate::progress::queued(Some(&claims.creates_line), claims.creates()).await);
    }

    /// Release the data directory once no admitted work runs, waiting at most `within`.
    /// Work from [`Self::finish_installed`] holds no claim between its steps, so a stop
    /// that drops its claims before the removal that follows it would otherwise lose them
    /// to this wait, and the daemon would exit with the copy stopped, not removed.
    /// `None` when work still runs then: the record stays claimed until exit rather than
    /// failing that work halfway through.
    pub async fn close_when_idle(
        &self,
        within: std::time::Duration,
    ) -> Option<Result<(), crate::machine::RecordOwnerStopped>> {
        let _idle = tokio::time::timeout(within, async {
            let installed = self.owner.installed_work().write_owned().await;
            (installed, self.claim_all(&Work::Whole).await)
        })
        .await
        .ok()?;
        Some(self.owner.close().await)
    }

    /// The claims of work that runs alone and the installation itself, taken only when
    /// all are free now, for an upgrade that replaces this daemon, with this Machine
    /// serving the call at the scope its caller holds under them.
    ///
    /// # Errors
    /// Returns [`crate::mutation::Error::Busy`] when admitted work holds a claim,
    /// [`Error::ManagementRevoked`] for a revoked management client, and the gate's
    /// refusal when an installation or mutation is active.
    pub(super) fn try_exclusive_installation(&self) -> Result<ExclusiveInstallation, Error> {
        let creates = self
            .owner
            .claims()
            .try_creates()
            .ok_or(crate::mutation::Error::Busy)?;
        let gate = self
            .owner
            .admission_lock()
            .try_write_owned()
            .map_err(|_| crate::mutation::Error::Busy)?;
        let turn = Claimed {
            _held: vec![Box::new(creates), Box::new(gate)],
        };
        let local = self.clone().checked_under(&turn)?;
        let installation = self.owner.mutation_gate().try_installation()?;
        Ok(ExclusiveInstallation {
            local,
            turn,
            installation,
        })
    }

    /// Wait until no admitted work holds a claim.
    #[cfg(test)]
    pub(crate) async fn wait_for_admitted_work(&self) {
        drop(self.claim_all(&Work::Whole).await);
    }

    #[cfg(test)]
    pub(crate) fn create_lock_handles_for_test(&self) -> usize {
        self.owner.claims().create_lock_handles_for_test()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn hold_mutation_for_test(
        &self,
        started: std::sync::Arc<tokio::sync::Notify>,
        release: std::sync::Arc<tokio::sync::Notify>,
    ) -> Result<(), Error> {
        self.finish_mutation(move |_| async move {
            started.notify_one();
            release.notified().await;
            Ok(())
        })
        .await
    }
}

/// The claims of work that runs alone and the installation, which an upgrade holds until
/// the worker it launches takes the installation over, and this Machine serving the call
/// at the scope its caller holds under them.
pub(super) struct ExclusiveInstallation {
    pub(super) local: Checked,
    pub(super) turn: Claimed,
    pub(super) installation: crate::mutation::InstallationGuard,
}

/// A claim's span name: how long a call waited for it is how long it queued behind other work.
fn claim_name(claim: &Claim<QualifiedService>) -> &'static str {
    match claim {
        Claim::Switch => "claim.switch",
        Claim::Creates => "claim.creates",
        Claim::Members => "claim.members",
        Claim::Service(_, Side::Shared) => "claim.service_shared",
        Claim::Service(_, Side::Exclusive) => "claim.service_exclusive",
        Claim::Gate(Side::Shared) => "claim.gate_shared",
        Claim::Gate(Side::Exclusive) => "claim.gate_exclusive",
        Claim::Stops => "claim.stops",
    }
}
