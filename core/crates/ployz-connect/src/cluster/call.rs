//! The one way the Client sends a unary RPC.
//!
//! A call site says what may be sent again ([`replay`]) through the constructor it picks:
//! [`Call::read`], [`Call::keyed`], [`Call::converging`] or [`Call::once`]. Reads, keyed
//! mutations and converging mutations go out again after a failure a resend can fix; a call
//! made once never does. The engine never mints a key. Each RPC's catalog row declares how
//! its Machine tells a resend from a new request ([`ployz_core::Resend`]), and a call whose
//! constructor that declaration doesn't admit ([`Replays`]) does not compile.

use std::{marker::PhantomData, time::Duration};

use ployz_core::{MachineTarget, OpaquePayload, Retry, Rpc, RpcResponse, resend};
use tokio::time::Instant;

use super::Client;
use crate::{
    setup_retry::{self, Expected},
    transport::{ConnectError, TransportError, UNARY_RETRY_DELAYS, keep_lost_call},
};

/// What a call site lets the engine send again, one type per constructor.
pub mod replay {
    /// A read: nothing changes, so every resend is safe.
    #[derive(Clone, Copy, Debug)]
    pub struct Read;
    /// A mutation whose request carries the key the Server dedupes it by.
    #[derive(Clone, Copy, Debug)]
    pub struct Keyed;
    /// A mutation that sets a wanted state, so a resend sets the same state again.
    #[derive(Clone, Copy, Debug)]
    pub struct Converging;
    /// A mutation nothing protects: a lost reply is reported, never repeated.
    #[derive(Clone, Copy, Debug)]
    pub struct Once;
    #[derive(Clone, Copy, Debug)]
    pub struct Unlimited<R>(std::marker::PhantomData<R>);
}

pub mod aim {
    use super::replay::Unlimited;

    #[derive(Clone, Copy, Debug)]
    pub struct Entry;
    #[derive(Clone, Copy, Debug)]
    pub struct ServerWithoutLimit;
    #[derive(Clone, Copy, Debug)]
    pub struct LimitChosen;

    pub trait Aim {
        type Sends<R>;
    }

    impl Aim for Entry {
        type Sends<R> = R;
    }
    impl Aim for ServerWithoutLimit {
        type Sends<R> = Unlimited<R>;
    }
    impl Aim for LimitChosen {
        type Sends<R> = R;
    }
}

/// A [`replay`] that may send an RPC whose catalog row declares `R`, a
/// [`ployz_core::resend`] type.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot send an RPC whose catalog row declares `{R}`",
    label = "this call's constructor doesn't match the route's declared resend",
    note = "Call::read() needs a route the catalog declares Read, Call::keyed() one it declares Keyed and Call::converging() one it declares WantedState; use the constructor matching the row, or Call::once()",
    note = "an `Unlimited` call names one Server and no time limit, and can't send a read: a Server that is off would hold it for over a minute. Use Call::target_read(&target) or Call::target_read_once(&target), add .budget(..) or .within(..), or say why it waits with .without_limit(..)"
)]
pub trait Replays<R> {}

impl Replays<resend::Read> for replay::Read {}
impl Replays<resend::Keyed> for replay::Keyed {}
impl Replays<resend::WantedState> for replay::Converging {}
impl<R> Replays<R> for replay::Once {}
impl Replays<resend::Keyed> for replay::Unlimited<replay::Keyed> {}
impl Replays<resend::WantedState> for replay::Unlimited<replay::Converging> {}
impl Replays<resend::Keyed> for replay::Unlimited<replay::Once> {}
impl Replays<resend::WantedState> for replay::Unlimited<replay::Once> {}
impl Replays<resend::CompareAndSet> for replay::Unlimited<replay::Once> {}
impl Replays<resend::Once> for replay::Unlimited<replay::Once> {}

/// Where a call waits for a Machine that is restarting, in the Machine's own words.
#[derive(Clone, Copy, Debug)]
pub struct Wait<'a> {
    /// How long the call keeps trying.
    pub wait: Duration,
    /// The Server to name in the connectivity notice, when the call knows it.
    pub server: Option<&'a str>,
    /// An outage the caller expects, announced in place of the connectivity notice.
    pub expected: Option<Expected>,
}

impl Wait<'_> {
    /// Keep trying for `wait`, with the connectivity notice.
    #[must_use]
    pub const fn of(wait: Duration) -> Self {
        Self {
            wait,
            server: None,
            expected: None,
        }
    }

    /// [`Self::of`] the time setup gives a Machine to come back.
    #[must_use]
    pub const fn standard() -> Self {
        Self::of(setup_retry::WAIT)
    }
}

/// When a single attempt gives up, and the error it gives up with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Deadline {
    /// The target Machine did not answer within the time.
    Target(Duration),
    /// A readiness check's read did not answer within its five seconds.
    SetupRead,
    /// A live Machine's reply to a mutation did not come within the time. The error does not
    /// claim the target stayed silent.
    MutationReply(Duration),
}

impl Deadline {
    const SETUP_READ: Duration = Duration::from_secs(5);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoLimit {
    ServerAsksItsPeers,
    CallerStopsWaiting,
}

#[derive(Clone, Copy, Debug)]
pub struct Call;

impl Call {
    /// A read, sent again after a failure a resend can fix.
    #[must_use]
    pub const fn read() -> Repeat<'static, replay::Read> {
        Repeat::new()
    }

    /// A [`Self::read`] of one Machine under the targeted-read budget: after it the Machine
    /// counts as silent.
    #[must_use]
    pub fn target_read(target: &MachineTarget) -> Budgeted<'_, replay::Read> {
        Self::read()
            .to(target)
            .budget(crate::transport::target_read_timeout())
    }

    /// [`Self::target_read`] on a client shared by reference: sent once.
    #[must_use]
    pub fn target_read_once(target: &MachineTarget) -> Once<'_, aim::LimitChosen> {
        Self::once()
            .to(target)
            .within(Deadline::Target(crate::transport::target_read_timeout()))
    }

    /// A mutation whose request carries its key, sent again after a failure a resend can fix.
    #[must_use]
    pub const fn keyed() -> Repeat<'static, replay::Keyed> {
        Repeat::new()
    }

    /// A mutation that sets a wanted state, sent again after a failure a resend can fix.
    #[must_use]
    pub const fn converging() -> Repeat<'static, replay::Converging> {
        Repeat::new()
    }

    /// A mutation nothing protects, sent once.
    #[must_use]
    pub const fn once() -> Once<'static> {
        Once::new()
    }
}

/// How one call is sent: what it may repeat, where it goes and how long it keeps trying.
/// Each kind of call is its own type, so a call made once cannot be given the pace of a
/// retrying one, and a caller that never waits for a Machine to restart never carries the
/// wait loop.
pub trait Pacing: sealed::Sealed + Sized {
    /// What this call lets the engine send again, a [`replay`] type.
    type Replay;

    #[doc(hidden)]
    fn send(
        self,
        client: &mut Client,
        path: &'static str,
        payload: OpaquePayload,
    ) -> impl Future<Output = Result<RpcResponse, ConnectError>>;
}

mod sealed {
    pub trait Sealed {}
    impl<R, A> Sealed for super::Repeat<'_, R, A> {}
    impl<R> Sealed for super::Budgeted<'_, R> {}
    impl<R> Sealed for super::Waiting<'_, R> {}
    impl<A> Sealed for super::Once<'_, A> {}
}

/// A call that goes out again: [`Call::read`], [`Call::keyed`] or [`Call::converging`]. Sent
/// as it is, it takes the entry's default retries; a budget or a wait changes how long it
/// keeps trying.
#[derive(Clone, Copy, Debug)]
pub struct Repeat<'a, R, A = aim::Entry> {
    replay: PhantomData<(R, A)>,
    target: Option<&'a MachineTarget>,
}

impl<R> Repeat<'static, R> {
    const fn new() -> Self {
        Self {
            replay: PhantomData,
            target: None,
        }
    }
}

impl<'a, R, A> Repeat<'a, R, A> {
    /// Send to `target` over this client's own connection to it.
    #[must_use]
    pub const fn to<'b>(self, target: &'b MachineTarget) -> Repeat<'b, R, aim::ServerWithoutLimit> {
        self.toward(Some(target))
    }

    /// [`Self::to`], when the call may be for the entry itself.
    #[must_use]
    pub const fn toward<'b>(
        self,
        target: Option<&'b MachineTarget>,
    ) -> Repeat<'b, R, aim::ServerWithoutLimit> {
        Repeat {
            replay: PhantomData,
            target,
        }
    }

    /// Stop trying after one budget across every attempt, so a vanished Machine costs it once.
    #[must_use]
    pub const fn budget(self, budget: Duration) -> Budgeted<'a, R> {
        Budgeted {
            replay: PhantomData,
            target: self.target,
            budget,
        }
    }

    /// Keep trying, a second apart, while the Machine restarts or the Cluster forms.
    #[must_use]
    pub const fn waiting(self, wait: Wait<'a>) -> Waiting<'a, R> {
        Waiting {
            replay: PhantomData,
            target: self.target,
            wait,
        }
    }
}

impl<'a, R> Repeat<'a, R, aim::ServerWithoutLimit> {
    #[must_use]
    pub const fn without_limit(self, _why: NoLimit) -> Repeat<'a, R, aim::LimitChosen> {
        Repeat {
            replay: PhantomData,
            target: self.target,
        }
    }
}

impl<R, A: aim::Aim> Pacing for Repeat<'_, R, A> {
    type Replay = A::Sends<R>;

    async fn send(
        self,
        client: &mut Client,
        path: &'static str,
        payload: OpaquePayload,
    ) -> Result<RpcResponse, ConnectError> {
        client
            .repeat(path, payload, self.target, Limit::Unbounded)
            .await
    }
}

/// A [`Repeat`] with one budget across every attempt: [`Repeat::budget`].
#[derive(Clone, Copy, Debug)]
pub struct Budgeted<'a, R> {
    replay: PhantomData<R>,
    target: Option<&'a MachineTarget>,
    budget: Duration,
}

impl<R> Pacing for Budgeted<'_, R> {
    type Replay = R;

    async fn send(
        self,
        client: &mut Client,
        path: &'static str,
        payload: OpaquePayload,
    ) -> Result<RpcResponse, ConnectError> {
        let limit = Limit::of(Some(Deadline::Target(self.budget)));
        client.repeat(path, payload, self.target, limit).await
    }
}

/// A [`Repeat`] that waits for a restarting Machine: [`Repeat::waiting`].
#[derive(Clone, Copy, Debug)]
pub struct Waiting<'a, R> {
    replay: PhantomData<R>,
    target: Option<&'a MachineTarget>,
    wait: Wait<'a>,
}

impl<R> Pacing for Waiting<'_, R> {
    type Replay = R;

    async fn send(
        self,
        client: &mut Client,
        path: &'static str,
        payload: OpaquePayload,
    ) -> Result<RpcResponse, ConnectError> {
        client.wait_for(path, payload, self.target, self.wait).await
    }
}

/// A call made once: [`Call::once`].
#[derive(Clone, Copy, Debug)]
pub struct Once<'a, A = aim::Entry> {
    aim: PhantomData<A>,
    target: Option<&'a MachineTarget>,
    deadline: Option<Deadline>,
}

impl<'a> Once<'a> {
    const fn new() -> Once<'static> {
        Once {
            aim: PhantomData,
            target: None,
            deadline: None,
        }
    }

    /// Send to `target` over this client's own connection to it.
    #[must_use]
    pub const fn to<'b>(self, target: &'b MachineTarget) -> Once<'b, aim::ServerWithoutLimit> {
        self.toward(Some(target))
    }

    /// [`Self::to`], when the call may be for the entry itself.
    #[must_use]
    pub const fn toward<'b>(
        self,
        target: Option<&'b MachineTarget>,
    ) -> Once<'b, aim::ServerWithoutLimit> {
        Once {
            aim: PhantomData,
            target,
            deadline: None,
        }
    }
}

impl<'a> Once<'a, aim::LimitChosen> {
    #[must_use]
    pub const fn to<'b>(self, target: &'b MachineTarget) -> Once<'b, aim::LimitChosen> {
        Once {
            aim: PhantomData,
            target: Some(target),
            deadline: self.deadline,
        }
    }
}

impl<'a, A> Once<'a, A> {
    /// Give up when `deadline` passes.
    #[must_use]
    pub const fn within(self, deadline: Deadline) -> Once<'a, aim::LimitChosen> {
        Once {
            aim: PhantomData,
            target: self.target,
            deadline: Some(deadline),
        }
    }
}

impl<'a> Once<'a, aim::ServerWithoutLimit> {
    #[must_use]
    pub const fn without_limit(self, _why: NoLimit) -> Once<'a, aim::LimitChosen> {
        Once {
            aim: PhantomData,
            target: self.target,
            deadline: None,
        }
    }
}

impl<A: aim::Aim> Pacing for Once<'_, A> {
    type Replay = A::Sends<replay::Once>;

    async fn send(
        self,
        client: &mut Client,
        path: &'static str,
        payload: OpaquePayload,
    ) -> Result<RpcResponse, ConnectError> {
        client
            .attempt_once(path, payload, self.target, Limit::of(self.deadline))
            .await
    }
}

impl Client {
    /// Issue one unary RPC, as `call` says. The response type is derived from the RPC, so a
    /// request cannot be paired with the wrong response.
    ///
    /// A call made once sends once. A read, keyed or converging mutation redials the same connection to
    /// the same Machine and sends again, up to three more times: transient transport drops
    /// (`Attempt`, tonic `Unavailable` and `DeadlineExceeded`) retry. Domain `Remote` errors,
    /// other gRPC status codes and a target with no route are not retried, and no retry
    /// goes to another Server.
    ///
    /// # Errors
    ///
    /// Returns an encoding, transport, or remote RPC error when the call does not succeed
    /// within what `call` allows.
    pub async fn call<T: Rpc>(
        &mut self,
        request: T::Request,
        call: impl Pacing<Replay: Replays<T::ResendKind>>,
    ) -> Result<T::Response, ConnectError> {
        let payload = T::into_request(request).encode()?;
        call.send(self, T::PATH, payload)
            .await?
            .decode::<T>()
            .map_err(ConnectError::Codec)
    }

    /// A call made once, on a client shared by reference, as a Deploy's is. A client that is
    /// shared is never redialed between attempts, so only a call made once can go through it.
    ///
    /// # Errors
    ///
    /// As [`Self::call`].
    pub async fn call_shared<T: Rpc>(
        &self,
        request: T::Request,
        once: Once<'_, impl aim::Aim<Sends<replay::Once>: Replays<T::ResendKind>>>,
    ) -> Result<T::Response, ConnectError> {
        let payload = T::into_request(request).encode()?;
        self.attempt_once(T::PATH, payload, once.target, Limit::of(once.deadline))
            .await?
            .decode::<T>()
            .map_err(ConnectError::Codec)
    }

    /// One unary RPC from an already-shaped request body, sent once. The path is the one the
    /// body's Op names.
    pub async fn call_raw(
        &self,
        request: &ployz_core::RpcRequest,
        path: &'static str,
        once: Once<'_, impl Sized>,
    ) -> Result<ployz_core::RpcResponse, ConnectError> {
        let payload = request.encode().map_err(ConnectError::Codec)?;
        self.attempt_once(path, payload, once.target, Limit::of(once.deadline))
            .await
    }

    /// Send, and after a failure a resend can fix, send again at [`UNARY_RETRY_DELAYS`]. One
    /// budget spans every attempt when there is one: fast failures retry inside it, and a
    /// vanished Machine costs the budget once instead of once per attempt.
    async fn repeat(
        &mut self,
        path: &'static str,
        payload: OpaquePayload,
        target: Option<&MachineTarget>,
        limit: Limit,
    ) -> Result<RpcResponse, ConnectError> {
        let mut delays = UNARY_RETRY_DELAYS.iter().copied();
        let mut redial = false;
        // A reply on an earlier attempt means the target was not silent throughout.
        let mut replied = false;
        // An earlier attempt that went out and lost its answer may have been done.
        let mut lost: Option<ConnectError> = None;
        loop {
            let error = match self
                .attempt(path, payload.clone(), target, redial, limit)
                .await
            {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            if error.timed_out() {
                if replied && let ConnectError::Rpc(timeout) = error {
                    return Err(ConnectError::Rpc(timeout.after_a_reply()));
                }
                return Err(error);
            }
            if error.retry() != Retry::Now {
                return Err(keep_lost_call(lost, error));
            }
            let Some(delay) = delays.next() else {
                return Err(keep_lost_call(lost, error));
            };
            if let Limit::Until(deadline, _) = limit
                && Instant::now() + delay >= deadline
            {
                return Err(keep_lost_call(lost, error));
            }
            tokio::time::sleep(delay).await;
            redial = true;
            if error.target_replied() {
                // The target answered after the loss: that answer is the news now.
                lost = None;
                replied = true;
            } else if error.unreplied() {
                lost = Some(error);
            }
        }
    }

    async fn attempt(
        &mut self,
        path: &'static str,
        payload: OpaquePayload,
        target: Option<&MachineTarget>,
        redial: bool,
        limit: Limit,
    ) -> Result<RpcResponse, ConnectError> {
        if redial && let Some(target) = target.filter(|target| !self.session.last_entry_is(target))
        {
            self.routes.redial(target.as_str()).await;
        } else if redial {
            match limit {
                Limit::Unbounded => self.session.reconnect(target).await?,
                Limit::Until(deadline, _) => {
                    match tokio::time::timeout_at(deadline, self.session.reconnect(target)).await {
                        Ok(confirmed) => confirmed?,
                        Err(_) => {
                            return Err(tonic::Status::deadline_exceeded(
                                "entry Machine reconnect timed out",
                            )
                            .into());
                        }
                    }
                }
            }
        }
        self.attempt_once(path, payload, target, limit).await
    }

    async fn attempt_once(
        &self,
        path: &'static str,
        payload: OpaquePayload,
        target: Option<&MachineTarget>,
        limit: Limit,
    ) -> Result<RpcResponse, ConnectError> {
        limit.apply(self.send_path(path, payload, target)).await
    }

    /// Send again a second apart until the [`Wait`] runs out. An attempt that outlives five
    /// seconds fails as a setup read does, redial included.
    async fn wait_for(
        &mut self,
        path: &'static str,
        payload: OpaquePayload,
        target: Option<&MachineTarget>,
        wait: Wait<'_>,
    ) -> Result<RpcResponse, ConnectError> {
        let progress = match (wait.server, target) {
            (Some(server), _) => format!("Could not reach Server {server}"),
            (None, Some(target)) => {
                format!("Could not reach Server {}", target.as_str().escape_debug())
            }
            (None, None) => format!("Could not reach {}", self.connection()),
        };
        let mut redial = false;
        setup_retry::run_expecting(
            self,
            &crate::transport::WaitNotices,
            &progress,
            wait.expected,
            wait.wait,
            ConnectError::is_setup_retryable,
            async |client| {
                let reconnect = redial;
                redial = true;
                tokio::time::timeout(
                    Deadline::SETUP_READ,
                    client.attempt(path, payload.clone(), target, reconnect, Limit::Unbounded),
                )
                .await
                .unwrap_or_else(|_| Err(Words::SetupRead.expired()))
            },
        )
        .await
        .map_err(|error| match error {
            setup_retry::Error::Permanent(error) => error,
            exhausted => ConnectError::Exhausted(Box::new(exhausted)),
        })
    }
}

/// What a deadline on the target's answer reports, here and in [`Deadline::Target`].
fn target_silent() -> ConnectError {
    ConnectError::Rpc(TransportError::budget_expired(
        "target Machine RPC timed out",
    ))
}

/// How long and in what words a call's attempts run out.
#[derive(Clone, Copy)]
enum Limit {
    /// No deadline: an attempt runs until the transport ends it.
    Unbounded,
    /// One instant across every attempt, redials included.
    Until(Instant, Words),
}

/// What an attempt that runs past its deadline says.
#[derive(Clone, Copy)]
enum Words {
    Target,
    SetupRead,
    MutationReply,
}

impl Limit {
    fn of(deadline: Option<Deadline>) -> Self {
        let Some(deadline) = deadline else {
            return Self::Unbounded;
        };
        let (after, words) = match deadline {
            Deadline::Target(after) => (after, Words::Target),
            Deadline::SetupRead => (Deadline::SETUP_READ, Words::SetupRead),
            Deadline::MutationReply(after) => (after, Words::MutationReply),
        };
        Self::Until(Instant::now() + after, words)
    }

    async fn apply<V>(
        self,
        attempt: impl Future<Output = Result<V, ConnectError>>,
    ) -> Result<V, ConnectError> {
        match self {
            Self::Unbounded => attempt.await,
            Self::Until(deadline, words) => tokio::time::timeout_at(deadline, attempt)
                .await
                .unwrap_or_else(|_| Err(words.expired())),
        }
    }
}

impl Words {
    fn expired(self) -> ConnectError {
        match self {
            Self::Target => target_silent(),
            Self::SetupRead => {
                tonic::Status::deadline_exceeded("Machine setup read timed out").into()
            }
            Self::MutationReply => {
                tonic::Status::deadline_exceeded("Machine setup mutation reply timed out").into()
            }
        }
    }
}

/// A setup call's error as the wait loop reported it, for a caller that tells a wait that
/// ran out from an error no retry fixes.
#[must_use]
pub fn setup_outcome(error: ConnectError) -> setup_retry::Error<ConnectError> {
    let ConnectError::Exhausted(exhausted) = error else {
        return setup_retry::Error::Permanent(error);
    };
    match exhausted.downcast::<setup_retry::Error<ConnectError>>() {
        Ok(exhausted) => *exhausted,
        Err(other) => setup_retry::Error::Permanent(ConnectError::Exhausted(other)),
    }
}
