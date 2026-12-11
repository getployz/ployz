//! `docker events`-invalidated, singleflight cache for [`super::Lifecycle::list_managed`].

use std::{
    collections::HashMap,
    future::Future,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use bollard::{Docker, query_parameters::EventsOptionsBuilder};
use futures_util::StreamExt;
use ployz_core::{ContainerObservation, MachineId};
use tokio::sync::watch;

use super::Error;

const SAFETY_TTL: Duration = Duration::from_secs(5);
const EVENT_RECONNECT_INITIAL: Duration = Duration::from_millis(100);
const EVENT_RECONNECT_MAX: Duration = Duration::from_secs(5);
const WATCHED_EVENTS: [&str; 8] = [
    "create",
    "start",
    "die",
    "stop",
    "destroy",
    "rename",
    "health_status",
    "update",
];

/// Cheap handle that invalidates [`ListCache`] without keeping its background watcher alive.
#[derive(Clone)]
pub(super) struct Invalidator {
    generation: Arc<AtomicU64>,
}

impl Invalidator {
    pub(super) fn bump(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
pub(super) struct ListCache {
    inner: Arc<Inner>,
}

struct Inner {
    docker: Option<Docker>,
    ttl: Duration,
    generation: Arc<AtomicU64>,
    state: Mutex<CacheState>,
    watcher: OnceLock<AbortOnDrop>,
}

#[derive(Default)]
struct CacheState {
    next_flight_id: u64,
    cached: Option<CachedEntry>,
    in_flight: Option<InFlight>,
}

struct CachedEntry {
    generation: u64,
    machine_id: MachineId,
    fetched_at: Instant,
    observations: Arc<Vec<ContainerObservation>>,
}

struct InFlight {
    id: u64,
    machine_id: MachineId,
    generation: u64,
    rx: watch::Receiver<Option<FlightOutcome>>,
}

#[derive(Clone)]
enum FlightOutcome {
    Ok(Arc<Vec<ContainerObservation>>),
    Failed,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct LeaderGuard {
    inner: Arc<Inner>,
    flight_id: u64,
    tx: Option<watch::Sender<Option<FlightOutcome>>>,
}

impl LeaderGuard {
    fn finish(
        mut self,
        machine_id: MachineId,
        gen_before: u64,
        gen_after: u64,
        result: Result<Vec<ContainerObservation>, Error>,
    ) -> Result<Vec<ContainerObservation>, Error> {
        let tx = self.tx.take();
        let mut state = self.inner.state.lock().expect("list cache lock");
        if state
            .in_flight
            .as_ref()
            .is_some_and(|flight| flight.id == self.flight_id)
        {
            state.in_flight = None;
        }
        match result {
            Ok(observations) => {
                let shared = Arc::new(observations);
                if gen_after == gen_before {
                    state.cached = Some(CachedEntry {
                        generation: gen_before,
                        machine_id,
                        fetched_at: Instant::now(),
                        observations: Arc::clone(&shared),
                    });
                }
                drop(state);
                if let Some(tx) = tx {
                    let _ = tx.send(Some(FlightOutcome::Ok(Arc::clone(&shared))));
                }
                Ok(Arc::try_unwrap(shared).unwrap_or_else(|shared| (*shared).clone()))
            }
            Err(error) => {
                drop(state);
                if let Some(tx) = tx {
                    let _ = tx.send(Some(FlightOutcome::Failed));
                }
                Err(error)
            }
        }
    }
}

impl Drop for LeaderGuard {
    fn drop(&mut self) {
        if self.tx.is_some() {
            let mut state = self.inner.state.lock().expect("list cache lock");
            if state
                .in_flight
                .as_ref()
                .is_some_and(|flight| flight.id == self.flight_id)
            {
                state.in_flight = None;
            }
        }
    }
}

impl ListCache {
    pub(super) fn new(docker: Docker) -> Self {
        Self::with_options(Some(docker), SAFETY_TTL)
    }

    fn with_options(docker: Option<Docker>, ttl: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                docker,
                ttl,
                generation: Arc::new(AtomicU64::new(1)),
                state: Mutex::new(CacheState::default()),
                watcher: OnceLock::new(),
            }),
        }
    }

    pub(super) fn invalidator(&self) -> Invalidator {
        Invalidator {
            generation: Arc::clone(&self.inner.generation),
        }
    }

    pub(super) fn invalidate(&self) {
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
    }

    fn ensure_watcher(&self) {
        let Some(docker) = self.inner.docker.as_ref() else {
            return;
        };
        if self.inner.watcher.get().is_some() {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let _ = self.inner.watcher.get_or_init(|| {
            spawn_events_watcher(docker.clone(), Arc::downgrade(&self.inner.generation))
        });
    }

    pub(super) async fn get_or_fetch<F, Fut>(
        &self,
        machine_id: MachineId,
        fetch: F,
    ) -> Result<Vec<ContainerObservation>, Error>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Vec<ContainerObservation>, Error>>,
    {
        self.ensure_watcher();
        let mut fetch = Some(fetch);
        loop {
            let gen_before = self.inner.generation.load(Ordering::Acquire);
            enum Action {
                Hit(Arc<Vec<ContainerObservation>>),
                Wait(watch::Receiver<Option<FlightOutcome>>),
                Lead(LeaderGuard),
            }
            let action = {
                let mut state = self.inner.state.lock().expect("list cache lock");
                if let Some(entry) = state.cached.as_ref()
                    && entry.generation == gen_before
                    && entry.machine_id == machine_id
                    && entry.fetched_at.elapsed() < self.inner.ttl
                {
                    Action::Hit(Arc::clone(&entry.observations))
                } else if let Some(flight) = state.in_flight.as_ref()
                    && flight.generation == gen_before
                    && flight.machine_id == machine_id
                {
                    Action::Wait(flight.rx.clone())
                } else {
                    let flight_id = state.next_flight_id;
                    state.next_flight_id = state.next_flight_id.wrapping_add(1);
                    let (tx, rx) = watch::channel(None);
                    state.in_flight = Some(InFlight {
                        id: flight_id,
                        machine_id,
                        generation: gen_before,
                        rx,
                    });
                    Action::Lead(LeaderGuard {
                        inner: Arc::clone(&self.inner),
                        flight_id,
                        tx: Some(tx),
                    })
                }
            };

            match action {
                Action::Hit(observations) => return Ok((*observations).clone()),
                Action::Wait(mut rx) => {
                    let waited = rx
                        .wait_for(Option::is_some)
                        .await
                        .ok()
                        .and_then(|outcome| outcome.clone());
                    match waited {
                        Some(FlightOutcome::Ok(observations)) => {
                            return Ok(observations.as_ref().clone());
                        }
                        Some(FlightOutcome::Failed) => {
                            let run = fetch.take().expect("fetch runs at most once");
                            return run().await;
                        }
                        None => continue,
                    }
                }
                Action::Lead(guard) => {
                    let run = fetch.take().expect("fetch runs at most once");
                    let result = run().await;
                    let gen_after = self.inner.generation.load(Ordering::Acquire);
                    return guard.finish(machine_id, gen_before, gen_after, result);
                }
            }
        }
    }
}

fn spawn_events_watcher(docker: Docker, generation: Weak<AtomicU64>) -> AbortOnDrop {
    let handle = tokio::spawn(async move {
        let mut backoff = EVENT_RECONNECT_INITIAL;
        loop {
            if generation.upgrade().is_none() {
                return;
            }
            // The cached list holds only managed containers, so no other container's event can stale it.
            let filters: HashMap<&str, Vec<&str>> = HashMap::from([
                ("type", vec!["container"]),
                ("event", WATCHED_EVENTS.to_vec()),
                ("label", vec![ployz_core::labels::MANAGED]),
            ]);
            let options = EventsOptionsBuilder::default().filters(&filters).build();
            let mut stream = Box::pin(docker.events(Some(options)));
            while let Some(event) = stream.next().await {
                let Some(counter) = generation.upgrade() else {
                    return;
                };
                match event {
                    Ok(_) => {
                        backoff = EVENT_RECONNECT_INITIAL;
                        counter.fetch_add(1, Ordering::AcqRel);
                    }
                    Err(_) => {
                        counter.fetch_add(1, Ordering::AcqRel);
                        break;
                    }
                }
            }
            let Some(counter) = generation.upgrade() else {
                return;
            };
            counter.fetch_add(1, Ordering::AcqRel);
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(EVENT_RECONNECT_MAX);
        }
    });
    AbortOnDrop(handle)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    use ployz_core::{
        ContainerId, ContainerKind, ContainerObservation, ContainerObservationParts,
        ContainerRuntimeObservation, Gen, MachineId, Namespace,
    };
    use tokio::sync::{Barrier, Notify};

    use super::ListCache;

    fn sample_observation(machine_id: MachineId, byte: u8) -> ContainerObservation {
        let id = ContainerId::parse(format!("{byte:02x}").repeat(32)).unwrap();
        let spec = crate::docker::test_support::spec_with_sources(Vec::new());
        ContainerObservation::try_from(ContainerObservationParts {
            rotation: None,
            r#gen: Some(Gen::FIRST),
            container_id: id,
            display_name: "api".to_owned(),
            created_at_unix_nanos: 0,
            machine_id,
            namespace: Namespace::parse("default").unwrap(),
            kind: ContainerKind::ServiceContainer,
            runtime: ContainerRuntimeObservation::Created,
            effective_healthcheck: None,
            resolved_spec: spec,
            address: None,
            labels: Default::default(),
            stopped: false,
            run: None,
            log_driver: None,
            admission: None,
            replaced_by: None,
            handed_off: None,
        })
        .unwrap()
    }

    #[tokio::test]
    async fn concurrent_callers_coalesce_onto_one_fetch() {
        let cache = ListCache::with_options(None, Duration::from_secs(5));
        let machine = MachineId::random();
        let fetches = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let expected = vec![sample_observation(machine, 1)];

        let mut tasks = Vec::new();
        for _ in 0..10 {
            let cache = cache.clone();
            let fetches = Arc::clone(&fetches);
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let expected = expected.clone();
            tasks.push(tokio::spawn(async move {
                cache
                    .get_or_fetch(machine, || async move {
                        let call = fetches.fetch_add(1, Ordering::SeqCst);
                        if call == 0 {
                            started.notify_one();
                            release.notified().await;
                        }
                        Ok(expected)
                    })
                    .await
            }));
        }

        started.notified().await;
        tokio::task::yield_now().await;
        release.notify_waiters();

        for task in tasks {
            let observed = task.await.unwrap().unwrap();
            assert_eq!(observed.len(), 1);
            assert_eq!(
                observed.first().map(|item| item.container_id),
                expected.first().map(|item| item.container_id)
            );
        }
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn invalidation_forces_fresh_fetch_immediately() {
        let cache = ListCache::with_options(None, Duration::from_secs(60));
        let machine = MachineId::random();
        let fetches = Arc::new(AtomicUsize::new(0));

        let first = cache
            .get_or_fetch(machine, || {
                let fetches = Arc::clone(&fetches);
                async move {
                    let n = fetches.fetch_add(1, Ordering::SeqCst);
                    Ok(vec![sample_observation(machine, n as u8 + 1)])
                }
            })
            .await
            .unwrap();
        let cached = cache
            .get_or_fetch(machine, || {
                let fetches = Arc::clone(&fetches);
                async move {
                    fetches.fetch_add(1, Ordering::SeqCst);
                    Ok(Vec::new())
                }
            })
            .await
            .unwrap();
        assert_eq!(
            first.first().map(|item| item.container_id),
            cached.first().map(|item| item.container_id)
        );
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        cache.invalidate();

        let refreshed = cache
            .get_or_fetch(machine, || {
                let fetches = Arc::clone(&fetches);
                async move {
                    let n = fetches.fetch_add(1, Ordering::SeqCst);
                    Ok(vec![sample_observation(machine, n as u8 + 1)])
                }
            })
            .await
            .unwrap();
        assert_ne!(
            refreshed.first().map(|item| item.container_id),
            first.first().map(|item| item.container_id)
        );
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn mutation_mid_fetch_does_not_cache_stale_snapshot() {
        let cache = ListCache::with_options(None, Duration::from_secs(60));
        let machine = MachineId::random();
        let stale = sample_observation(machine, 1);
        let fresh = sample_observation(machine, 2);
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Notify::new());

        let leader = {
            let cache = cache.clone();
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            let stale = stale.clone();
            tokio::spawn(async move {
                cache
                    .get_or_fetch(machine, || async move {
                        entered.wait().await;
                        release.notified().await;
                        Ok(vec![stale])
                    })
                    .await
            })
        };

        // Wait until the leader is mid-fetch, then mutate before it finishes.
        entered.wait().await;
        cache.invalidate();
        release.notify_one();

        let from_leader = leader.await.unwrap().unwrap();
        assert_eq!(
            from_leader.first().map(|item| item.container_id),
            Some(stale.container_id)
        );

        // Next call must not see the stale snapshot under the new generation.
        let fetches = Arc::new(AtomicUsize::new(0));
        let after = cache
            .get_or_fetch(machine, || {
                let fetches = Arc::clone(&fetches);
                let fresh = fresh.clone();
                async move {
                    fetches.fetch_add(1, Ordering::SeqCst);
                    Ok(vec![fresh])
                }
            })
            .await
            .unwrap();
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        assert_eq!(
            after.first().map(|item| item.container_id),
            Some(fresh.container_id)
        );
    }
}
