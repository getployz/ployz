use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use ployz_core::{
    ContainerDetails, ContainerId, ContainerLimitsUpdated, ContainerNow, ContainerObservation,
    ContainerPlacementUpdated, ContainerWant, DeployWarning, DeploymentLogId, EnsuredContainer,
    HandoffsRestored, HealthVerdict, ImagePulled, IngressDoorsSet, LiveRoutesRead, MachineId,
    MachineName, PrivateAccessSet, QualifiedService, ResolvedServiceSpec, Retry, RouteQuestion,
    RoutesRead, RpcError, RpcErrorCode, SealedLogin, SetIngressDoorsRequest,
    SetPrivateAccessRequest, SlotKey,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::deploy::progress::Progress;
use crate::image::ImageHolders;

use super::route_watch::RouteWatch;
use super::{
    CopyLifecycle, DeployOperations, Listed, Observer, ProxyPlacement, RedialFailure, Session,
};
use crate::deploy::cleanup::ACK_POLL;

pub(in crate::deploy) const RESTART_WAIT: Duration = Duration::from_secs(60);
pub(in crate::deploy) const RESTART_POLL: Duration = Duration::from_millis(250);

pub struct RestartTolerant<'a, C> {
    inner: &'a C,
    cancellation: &'a CancellationToken,
    redials: tokio::sync::Mutex<Redials>,
    /// The run's route-ack reads, shared by every Service waiting on them.
    routes: RouteWatch,
    unanswered_reads: Option<UnansweredReads<'a>>,
}

#[derive(Default)]
struct Redials {
    tried: u64,
    last: Option<Result<(), RedialFailure>>,
}

struct UnansweredReads<'a> {
    progress: &'a Progress,
    names: &'a BTreeMap<MachineId, MachineName>,
    warned: Mutex<BTreeSet<Observer>>,
}

impl<'a, C: Session> RestartTolerant<'a, C> {
    pub fn new(inner: &'a C, cancellation: &'a CancellationToken) -> Self {
        Self {
            inner,
            cancellation,
            redials: tokio::sync::Mutex::default(),
            routes: RouteWatch::default(),
            unanswered_reads: None,
        }
    }

    pub(in crate::deploy) fn warning_of_unanswered_reads(
        self,
        progress: &'a Progress,
        names: &'a BTreeMap<MachineId, MachineName>,
    ) -> Self {
        Self {
            unanswered_reads: Some(UnansweredReads {
                progress,
                names,
                warned: Mutex::default(),
            }),
            ..self
        }
    }

    async fn session(&self) -> u64 {
        self.redials.lock().await.tried
    }

    async fn redial_since(&self, seen: u64) -> Option<Result<(), RedialFailure>> {
        let mut redials = self.redials.lock().await;
        if redials.tried != seen {
            return redials.last.clone();
        }
        let answer = self.inner.redial().await;
        redials.tried += 1;
        redials.last.clone_from(&answer);
        answer
    }
}

impl<C: Session> RestartTolerant<'_, C> {
    /// `op`'s answer, sent again while the Machine restarts.
    async fn waited<T, Fut>(&self, op: impl FnMut() -> Fut) -> Result<T, RpcError>
    where
        Fut: Future<Output = Result<T, RpcError>>,
    {
        let seen = &AtomicU64::new(self.session().await);
        wait_out_restart(self.cancellation, op, move || async move {
            let answer = self.redial_since(seen.load(Ordering::Relaxed)).await;
            seen.store(self.session().await, Ordering::Relaxed);
            answer
        })
        .await
    }
}

/// Whether a creation's sends may still make a Container on their Machine: one went out
/// and lost its answer, or was cut off while out. Once set it stays set, since a later
/// answer speaks only for its own send.
#[derive(Default)]
pub struct Outstanding {
    out: AtomicBool,
    lost: AtomicBool,
}

impl Outstanding {
    pub fn any(&self) -> bool {
        self.out.load(Ordering::Relaxed) || self.lost.load(Ordering::Relaxed)
    }
}

impl<C: CopyLifecycle + Session> RestartTolerant<'_, C> {
    /// [`CopyLifecycle::ensure_new`], sent again while the Machine restarts, noting in
    /// `outstanding` every send that may still act.
    pub async fn ensure_new_noting(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
        outstanding: &Outstanding,
    ) -> Result<EnsuredContainer, RpcError> {
        self.waited(|| async {
            outstanding.out.store(true, Ordering::Relaxed);
            let answer = self.inner.ensure_new(machine_id, want.clone()).await;
            outstanding.out.store(false, Ordering::Relaxed);
            if let Err(error) = &answer
                && (error.reply_lost() || error.target_unanswered())
            {
                outstanding.lost.store(true, Ordering::Relaxed);
            }
            answer
        })
        .await
    }
}

impl<C: CopyLifecycle + Session> RestartTolerant<'_, C> {
    async fn watched_routes_once(
        &self,
        observer: Observer,
        question: &RouteQuestion,
    ) -> Result<RoutesRead, RpcError> {
        let observer = self.resolved(observer);
        self.routes
            .read(observer, question, |questions| async move {
                let seen = self.session().await;
                let batch = self
                    .inner
                    .read_live_routes(observer, &questions, ACK_POLL)
                    .await;
                match &batch {
                    Err(error) if crate::connect::on_closed_session(error) => {
                        match self.redial_since(seen).await {
                            Some(Err(RedialFailure::Refused(refusal))) => Err(refusal),
                            Some(Ok(()) | Err(RedialFailure::Failed)) | None => batch,
                        }
                    }
                    Ok(_) | Err(_) => batch,
                }
            })
            .await
    }
}

impl<C: Session> RestartTolerant<'_, C> {
    fn resolved(&self, observer: Observer) -> Observer {
        match observer {
            Observer::Machine(machine) if Some(machine) == self.inner.entry() => Observer::Entry,
            observer @ (Observer::Entry | Observer::Machine(_)) => observer,
        }
    }
}

impl<C: Session> Session for RestartTolerant<'_, C> {
    fn route_read_unanswered(&self, observer: Observer) {
        let Some(reads) = &self.unanswered_reads else {
            return;
        };
        let observer = self.resolved(observer);
        let first = reads
            .warned
            .lock()
            .expect("unanswered reads lock")
            .insert(observer);
        if !first {
            return;
        }
        let machine = observer
            .machine()
            .or_else(|| self.inner.entry())
            .map(|machine| {
                reads
                    .names
                    .get(&machine)
                    .map_or_else(|| machine.to_string(), ToString::to_string)
            });
        reads
            .progress
            .warn(DeployWarning::RouteReadUnanswered { machine });
    }
}

macro_rules! restart_policy {
    ($($trait:ident { $($policy:ident $(($reason:literal))? fn $name:ident(&self $(, $arg:ident: $ty:ty)*) -> $ret:ty;)* })*) => {
        $(
            impl<C: $trait> $trait for RestartTolerant<'_, C> {
                $(
                    async fn $name(&self $(, $arg: $ty)*) -> $ret {
                        restart_policy!(@send $policy $(($reason))? self $name $($arg)*)
                    }
                )*
            }
        )*
    };
    (@send wait $self:ident $name:ident $($arg:ident)*) => {{
        $self.waited(|| $self.inner.$name($(Clone::clone(&$arg)),*)).await
    }};
    (@send once($reason:literal) $self:ident $name:ident $($arg:ident)*) => {
        $self.inner.$name($($arg),*).await
    };
    (@send watched $self:ident $name:ident $($arg:ident)*) => {
        $self.watched_routes_once($($arg),*).await
    };
}

restart_policy! {
    CopyLifecycle {
        wait fn service_containers(&self, service: &QualifiedService) -> Result<Vec<ContainerObservation>, RpcError>;
        wait fn listed_copies(&self, service: &QualifiedService) -> Result<Listed, RpcError>;
        wait fn listed_copies_on(&self, machines: &BTreeSet<MachineId>, service: &QualifiedService) -> Result<Listed, RpcError>;
        wait fn target_copies(&self, machine_id: &MachineId, service: &QualifiedService) -> Result<Vec<ContainerObservation>, RpcError>;
        once("a failed read leaves the gen to the live answers") fn replicated_containers(&self) -> Result<Vec<ContainerObservation>, RpcError>;
        once("the dependency wait reads again on its own poll") fn containers_in_own_store(&self, machine_id: &MachineId) -> Result<Vec<ContainerObservation>, RpcError>;
        wait fn ensure_container(&self, machine_id: &MachineId, want: ContainerWant) -> Result<(ContainerNow, Option<HealthVerdict>), RpcError>;
        wait fn ensure_unsettled(&self, machine_id: &MachineId, want: ContainerWant) -> Result<EnsuredContainer, RpcError>;
        wait fn ensure_new(&self, machine_id: &MachineId, want: ContainerWant) -> Result<EnsuredContainer, RpcError>;
        wait fn check_new(&self, machine_id: &MachineId, want: ContainerWant) -> Result<(), RpcError>;
        wait fn inspect_container(&self, machine_id: &MachineId, container_id: &ContainerId) -> Result<ContainerDetails, RpcError>;
        wait fn restore_and_fence_handoff(&self, machine_id: &MachineId, run: &DeploymentLogId, service: &QualifiedService) -> Result<HandoffsRestored, RpcError>;
        wait fn read_live_routes(&self, observer: Observer, questions: &[RouteQuestion], within: Duration) -> Result<LiveRoutesRead, RpcError>;
        wait fn read_routes(&self, observer: Observer, question: &RouteQuestion) -> Result<RoutesRead, RpcError>;
        watched fn poll_routes(&self, observer: Observer, question: &RouteQuestion) -> Result<RoutesRead, RpcError>;
        once("best-effort hint; Corrosion gossip delivers the same row if dropped") fn push_route_hints(&self, proxies: &[MachineId], observations: &[ContainerObservation]) -> ();
    }
    DeployOperations {
        wait fn prepare_volumes(&self, machine_id: &MachineId, specs: &[ployz_core::ServiceStorageSpec]) -> Result<ployz_core::PreparedVolumes, RpcError>;
        wait fn remove_volume(&self, id: &ployz_core::ObservedVolume) -> Result<(), RpcError>;
        wait fn update_container_limits(&self, machine_id: &MachineId, container_id: &ContainerId, spec: &ResolvedServiceSpec) -> Result<ContainerLimitsUpdated, RpcError>;
        wait fn update_container_placement(&self, machine_id: &MachineId, container_id: &ContainerId, spec: &ResolvedServiceSpec) -> Result<ContainerPlacementUpdated, RpcError>;
        wait fn runs_global(&self, machine_id: &MachineId, slot: &SlotKey, spec: &ResolvedServiceSpec) -> Result<bool, RpcError>;
        wait fn ensure_image(&self, machine_id: &MachineId, spec: &ResolvedServiceSpec, auth: Option<SealedLogin>, holders: &ImageHolders) -> Result<ImagePulled, RpcError>;
        wait fn baton_status(&self, machine_id: &MachineId) -> Result<ployz_core::baton::BatonStatus, RpcError>;
        wait fn mirror_volume(&self, machine_id: &MachineId, request: ployz_core::MirrorVolumeRequest) -> Result<ployz_core::baton::VolumeMirrors, RpcError>;
        wait fn baton_hand(&self, machine_id: &MachineId, request: ployz_core::BatonHandRequest) -> Result<ployz_core::baton::BatonHanded, RpcError>;
        once("a missed snapshot only warns, so it never holds the Deploy") fn snapshot_volume(&self, machine_id: &MachineId, request: ployz_core::baton::SnapshotVolumeRequest) -> Result<ployz_core::baton::VolumeSnapshotTaken, RpcError>;
    }
    ProxyPlacement {
        wait fn set_ingress_doors(&self, machine_id: &MachineId, request: SetIngressDoorsRequest) -> Result<IngressDoorsSet, RpcError>;
        wait fn set_private_access(&self, machine_id: &MachineId, request: SetPrivateAccessRequest) -> Result<PrivateAccessSet, RpcError>;
    }
}

pub(in crate::deploy) async fn wait_out_restart<T, Fut, Redial>(
    cancellation: &CancellationToken,
    mut op: impl FnMut() -> Fut,
    mut redial: impl FnMut() -> Redial,
) -> Result<T, RpcError>
where
    Fut: Future<Output = Result<T, RpcError>>,
    Redial: Future<Output = Option<Result<(), RedialFailure>>>,
{
    let deadline = Instant::now() + RESTART_WAIT;
    // What earlier attempts showed of the Machine. A real answer clears the other two, and
    // a lost reply and a silence each clear the other. A Machine that answered was not
    // silent throughout: its answer stands in for a later silence, as `Client::repeat` keeps it.
    let mut answer: Option<RpcError> = None;
    // A send whose answer was lost: the Machine may have done it.
    let mut lost: Option<RpcError> = None;
    // A Machine that didn't answer: stronger news than an earlier lost reply, as
    // `keep_lost_call` holds. That fold and `keep_target_reply` are this one's twin for
    // `Client::repeat`; they differ only in a refused redial, where this wait keeps saying
    // what the lost send may have done (`still_lost`) and `keep_lost_call` does not.
    let mut silent: Option<RpcError> = None;
    loop {
        let error = match op().await {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        // An ended client's refusal of its entry never reached the Machine and says nothing
        // of it: it ends the wait in its own words, still saying what earlier sends may have
        // done. Other unreached failures, as a refused dial, go through the bookkeeping below
        // as before.
        if error.never_reached() && error.code == RpcErrorCode::Unauthenticated {
            return Err(still_lost(error, lost.as_ref().or(silent.as_ref())));
        }
        if error.timed_out() {
            return Err(lost.map_or(error.clone(), |lost| still_lost(error, Some(&lost))));
        }
        let closed = crate::connect::on_closed_session(&error);
        // A send that never reached the Machine, or met a closed session, says nothing of
        // it, so it is never kept.
        let unreached = error.never_reached() || closed;
        if error.reply_lost() {
            silent = None;
            lost = Some(error.clone());
        } else if error.target_unanswered() && !unreached {
            lost = None;
            silent = Some(error.clone());
        } else if !unreached {
            lost = None;
            silent = None;
            answer = Some(error.clone());
        }
        let reported = lost
            .clone()
            .or_else(|| answer.clone())
            .or_else(|| silent.clone())
            .unwrap_or_else(|| error.clone());
        let retry = if unreached { &error } else { &reported }.code.retry();
        let error = reported;
        let again = retry != Retry::Never
            && Instant::now() < deadline
            && !cancellation.is_cancelled()
            // Nothing sent on a closed session reaches a daemon again.
            && (!closed
                || redialed(&mut redial, deadline, cancellation)
                    .await
                    .map_err(|refusal| still_lost(refusal, lost.as_ref().or(silent.as_ref())))?);
        if !again {
            return Err(error);
        }
        tokio::select! {
            () = cancellation.cancelled() => return Err(error),
            () = tokio::time::sleep(RESTART_POLL) => {}
        }
    }
}

/// `refusal`, still saying the Machine may have done the `earlier` send whose reply was
/// lost, or that it left unanswered.
fn still_lost(refusal: RpcError, earlier: Option<&RpcError>) -> RpcError {
    let machine =
        earlier.and_then(|earlier| earlier.details.get("machine_id")?.as_str()?.parse().ok());
    match machine {
        Some(machine) => refusal.reply_lost_from(&machine),
        None => refusal,
    }
}

/// Dial the entry again until it answers, `deadline` passes or the Deploy is
/// cancelled. False then, or when the client can't dial again; the refusal when the
/// entry refuses the dial.
async fn redialed<Redial>(
    redial: &mut impl FnMut() -> Redial,
    deadline: Instant,
    cancellation: &CancellationToken,
) -> Result<bool, RpcError>
where
    Redial: Future<Output = Option<Result<(), RedialFailure>>>,
{
    loop {
        let answer = tokio::select! {
            () = cancellation.cancelled() => return Ok(false),
            answer = tokio::time::timeout_at(deadline, redial()) => answer,
        };
        match answer {
            Ok(Some(Ok(()))) => return Ok(true),
            Ok(Some(Err(RedialFailure::Refused(error)))) => return Err(error),
            Ok(Some(Err(RedialFailure::Failed))) => {}
            Ok(None) | Err(_) => return Ok(false),
        }
        tokio::select! {
            () = cancellation.cancelled() => return Ok(false),
            () = tokio::time::sleep_until(deadline) => return Ok(false),
            () = tokio::time::sleep(RESTART_POLL) => {}
        }
    }
}
