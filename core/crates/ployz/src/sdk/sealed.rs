//! Container log readers that mask the Sealed values they know. The caller feeds the Sealed
//! names the Store holds into a [`SealedNames`] handle; the readers read each Container's env
//! themselves. The Machine masks the values of its own Sealed record before sending a line, so
//! this is a second pass over what the Store says is Sealed.
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use ployz_agent_tools::{Channel, FrameScrub, SealedForms, SealedValues};
use ployz_core::{
    ContainerId, LogBody, LogEntry, LogLevel, LogMetadata, MachineId, RpcError, log_level,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::{Mutex, Notify, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use super::Session;
use super::logs::{ContainerLogInput, ContainerLogStream, LogChannel, container_env};
use crate::connect::Client;

/// How long a reader waits for names read after its Container's env before it shows lines
/// under the names it has.
const NAMES_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// What the Store held Sealed, as of one read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Names {
    /// No read has landed yet: every env value is scrubbed.
    Unread,
    /// The Store owns no such Namespace: every env value is scrubbed.
    Every,
    Only(BTreeSet<String>),
}

impl Names {
    /// The names a caller holds: `None` means the Store owns no such Namespace.
    pub(crate) fn held(names: Option<&BTreeSet<String>>) -> Self {
        names.map_or(Self::Every, |names| Self::Only(names.clone()))
    }

    /// Whether a Container env value under `name` is scrubbed.
    fn admits(&self, name: &str) -> bool {
        match self {
            Self::Unread | Self::Every => true,
            Self::Only(names) => names.contains(name),
        }
    }
}

/// The values of a Container's `env` that `names` seal.
pub(crate) fn values_under(
    env: impl IntoIterator<Item = (String, String)>,
    names: &Names,
) -> SealedValues {
    env.into_iter()
        .filter(|(name, _)| names.admits(name))
        .collect()
}

#[derive(Debug)]
struct Read {
    names: Names,
    /// The `begin` that produced `names`. A read only lands over an older one.
    generation: u64,
}

/// The Sealed names one log request scrubs under, shared by its readers. Until its first read
/// lands, readers wait, then scrub every env value. A failed read changes nothing: readers keep
/// the names they have.
#[derive(Clone)]
pub struct SealedNames {
    shared: Arc<State>,
}

struct State {
    read: watch::Sender<Arc<Read>>,
    begun: AtomicU64,
    wanted: Notify,
    closed: AtomicBool,
    envs: std::sync::Mutex<BTreeMap<(MachineId, ContainerId), EnvRead>>,
}

/// One read of the names in flight. Consumed by `done`, so it lands once; dropped, it lands
/// nothing.
pub struct PendingNames {
    generation: u64,
    shared: Arc<State>,
}

/// One Container's env as its Machine reported it. It never leaves this crate.
struct Env {
    /// None when the Container is gone or its Machine did not answer: only the Machine's own
    /// masking applies to its lines.
    values: Option<BTreeMap<String, String>>,
    /// The newest `begin` before this env was asked for; only a later read covers it.
    after: u64,
    /// The forms compiled for the newest names, kept while a refresh reads the same names.
    forms: std::sync::Mutex<Option<(Names, Arc<SealedForms>)>>,
}

type EnvRead = Shared<BoxFuture<'static, Arc<Env>>>;

impl Default for SealedNames {
    fn default() -> Self {
        Self::new()
    }
}

impl SealedNames {
    #[must_use]
    pub fn new() -> Self {
        Self {
            shared: Arc::new(State {
                read: watch::Sender::new(Arc::new(Read {
                    names: Names::Unread,
                    generation: 0,
                })),
                begun: AtomicU64::new(0),
                wanted: Notify::new(),
                closed: AtomicBool::new(false),
                envs: std::sync::Mutex::default(),
            }),
        }
    }

    /// Start a read of the names. Ask the Store only after this returns.
    #[must_use]
    pub fn begin(&self) -> PendingNames {
        PendingNames {
            generation: self.shared.begun.fetch_add(1, Ordering::SeqCst) + 1,
            shared: Arc::clone(&self.shared),
        }
    }

    /// Resolves once a reader needs names newer than the last read, or at once after `close`.
    pub async fn wanted(&self) {
        let wanted = self.shared.wanted.notified();
        if !self.shared.closed.load(Ordering::SeqCst) {
            wanted.await;
        }
    }

    /// End the request: every `wanted`, pending or later, resolves at once.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.wanted.notify_waiters();
    }

    fn want(&self) {
        self.shared.wanted.notify_one();
    }

    fn read(&self) -> Arc<Read> {
        Arc::clone(&self.shared.read.borrow())
    }

    /// `container`'s env, read once per request however many readers ask. A read that came back
    /// empty is asked again.
    fn env(&self, client: &Client, machine: MachineId, container: ContainerId) -> EnvRead {
        let mut envs = self.shared.envs.lock().expect("sealed env lock");
        if envs
            .get(&(machine, container))
            .and_then(Shared::peek)
            .is_some_and(|env| env.values.is_none())
        {
            envs.remove(&(machine, container));
        }
        envs.entry((machine, container))
            .or_insert_with(|| {
                let after = self.shared.begun.load(Ordering::SeqCst);
                let client = client.clone();
                let values =
                    tokio::spawn(async move { container_env(&client, machine, container).await });
                async move {
                    Arc::new(Env {
                        values: values.await.ok().flatten(),
                        after,
                        forms: std::sync::Mutex::default(),
                    })
                }
                .boxed()
                .shared()
            })
            .clone()
    }

    /// Wait until `deadline` for `env` and for names that cover it.
    async fn settle(&self, env: &EnvRead, deadline: Instant, cancel: &CancellationToken) {
        let mut changes = self.shared.read.subscribe();
        if matches!(changes.borrow().names, Names::Unread) {
            self.want();
        }
        let env = tokio::select! {
            () = cancel.cancelled() => return,
            env = tokio::time::timeout_at(deadline, env.clone()) => match env {
                Ok(env) => env,
                Err(_) => return,
            },
        };
        while !covers(&changes.borrow_and_update(), &env) {
            self.want();
            tokio::select! {
                () = cancel.cancelled() => return,
                changed = tokio::time::timeout_at(deadline, changes.changed()) => {
                    if !matches!(changed, Ok(Ok(()))) {
                        return;
                    }
                }
            }
        }
    }
}

impl PendingNames {
    /// The Store's answer: the names it holds Sealed, or None when it owns no such Namespace.
    pub fn done(self, names: Option<BTreeSet<String>>) {
        self.land(names.map_or(Names::Every, Names::Only));
    }

    fn land(self, names: Names) {
        let generation = self.generation;
        self.shared.read.send_if_modified(|read| {
            if read.generation > generation {
                return false;
            }
            *read = Arc::new(Read { names, generation });
            true
        });
    }
}

/// Whether `read` was asked for after `env` was: a Deploy may have Sealed a name and started
/// the Container just before its env was read.
fn covers(read: &Read, env: &Env) -> bool {
    !matches!(read.names, Names::Unread) && read.generation > env.after
}

impl Env {
    fn forms(&self, read: &Read) -> Arc<SealedForms> {
        let mut cached = self.forms.lock().expect("sealed forms lock");
        if let Some((names, forms)) = &*cached
            && *names == read.names
        {
            return Arc::clone(forms);
        }
        let values = values_under(
            self.values
                .iter()
                .flatten()
                .map(|(name, value)| (name.clone(), value.clone())),
            &read.names,
        );
        let forms = Arc::new(SealedForms::compile(&values));
        *cached = Some((read.names.clone(), Arc::clone(&forms)));
        forms
    }
}

/// A Container's output with the Sealed values the reader knows masked. `level` is read from
/// the scrubbed text.
#[derive(Clone, Debug, Serialize, TS)]
pub struct LiveLogRecord {
    pub source: LogMetadata,
    pub timestamp_nanos: String,
    pub channel: LogChannel,
    pub level: LogLevel,
    pub message: String,
}

/// A live Container log reader that scrubs the Sealed values it knows.
pub struct ScrubbedLogStream {
    raw: ContainerLogStream,
    names: SealedNames,
    env: Arc<Env>,
    read: Mutex<LiveRead>,
}

#[derive(Default)]
struct LiveRead {
    scrub: FrameScrub,
    /// The newest frame's source and time, which bytes released at the end carry.
    last: Option<(LogMetadata, i64)>,
    ready: VecDeque<Result<LiveLogRecord, RpcError>>,
    ended: bool,
}

impl Session {
    /// [`Session::container_logs`], scrubbed of the Sealed values in `names`. Reads the
    /// Container's env and waits for names that cover it before the Docker stream opens. An env
    /// read that failed, as one can while the connection to the Machine comes up, is asked again
    /// once the stream is open.
    /// # Errors
    /// Returns invalid input, closed-session, or Machine transport errors.
    pub async fn scrubbed_logs(
        &self,
        input: ContainerLogInput,
        names: &SealedNames,
    ) -> Result<ScrubbedLogStream, RpcError> {
        let client = self.client()?;
        let (machine, container) = (input.machine_id, input.container_id);
        let env = names.env(&client, machine, container);
        let deadline = Instant::now() + NAMES_WAIT;
        names.settle(&env, deadline, &self.inner.cancel).await;
        let mut env = env.await;
        let raw = self.container_logs(input).await?;
        if env.values.is_none() {
            env = names.env(&client, machine, container).await;
            names.want();
        }
        Ok(ScrubbedLogStream {
            raw,
            names: names.clone(),
            env,
            read: Mutex::default(),
        })
    }
}

impl ScrubbedLogStream {
    /// The next output record, skipping heartbeats.
    /// # Errors
    /// Returns malformed-frame and Machine transport failures, after what was held is shown.
    pub async fn next(&self) -> Result<Option<LiveLogRecord>, RpcError> {
        let mut read = self.read.lock().await;
        loop {
            if let Some(record) = read.ready.pop_front() {
                return record.map(Some);
            }
            if read.ended {
                return Ok(None);
            }
            match self.raw.entry().await {
                Ok(Some(entry)) => read.take(entry, &self.forms()),
                Ok(None) => read.end(&self.forms()),
                Err(error) => {
                    read.end(&self.forms());
                    read.ready.push_back(Err(error));
                }
            }
        }
    }

    /// Stop this reader only.
    pub fn cancel(&self) {
        self.raw.cancel();
    }

    fn forms(&self) -> Arc<SealedForms> {
        self.env.forms(&self.names.read())
    }
}

impl LiveRead {
    fn take(&mut self, entry: LogEntry, forms: &SealedForms) {
        let (channel, bytes) = match entry.body {
            LogBody::Stdout(bytes) => (Channel::Stdout, bytes),
            LogBody::Stderr(bytes) => (Channel::Stderr, bytes),
            LogBody::Error(message) => {
                self.end(forms);
                self.ready.push_back(Ok(LiveLogRecord {
                    source: entry.metadata,
                    timestamp_nanos: entry.timestamp_unix_nanos.to_string(),
                    channel: LogChannel::Error,
                    level: LogLevel::Error,
                    message,
                }));
                return;
            }
            LogBody::Heartbeat => return,
        };
        self.last = Some((entry.metadata.clone(), entry.timestamp_unix_nanos));
        let shown = self.scrub.push(channel, &bytes, forms);
        self.show(channel, shown, entry.metadata, entry.timestamp_unix_nanos);
    }

    /// Show what is held, scrubbed, and end the stream.
    fn end(&mut self, forms: &SealedForms) {
        self.ended = true;
        let scrub = std::mem::take(&mut self.scrub);
        let Some((source, timestamp)) = self.last.take() else {
            return;
        };
        for (channel, shown) in scrub.finish(forms) {
            self.show(channel, shown, source.clone(), timestamp);
        }
    }

    fn show(&mut self, channel: Channel, shown: Vec<u8>, source: LogMetadata, timestamp: i64) {
        if shown.is_empty() {
            return;
        }
        self.ready.push_back(Ok(LiveLogRecord {
            source,
            timestamp_nanos: timestamp.to_string(),
            channel: log_channel(channel),
            level: log_level(&shown),
            message: String::from_utf8_lossy(&shown).into_owned(),
        }));
    }
}

const fn log_channel(channel: Channel) -> LogChannel {
    match channel {
        Channel::Stdout => LogChannel::Stdout,
        Channel::Stderr => LogChannel::Stderr,
    }
}

impl Drop for ScrubbedLogStream {
    fn drop(&mut self) {
        self.raw.cancel();
    }
}

#[cfg(test)]
#[path = "sealed_tests.rs"]
mod tests;
