//! Bounded, freshness-checked route hints pushed ahead of Corrosion gossip.
//!
//! Corrosion remains the durable anti-entropy source of truth. Hints expire after
//! [`HINT_TTL`] and are evicted as soon as Corrosion catches up.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use ployz_core::{ContainerId, ContainerObservation, CopyRotation, Gen};
use tokio::{sync::Notify, time::Instant};

/// How long an unconfirmed hint stays active before expiring.
pub const HINT_TTL: Duration = Duration::from_secs(30);

/// Upper bound on active hints held in memory.
const MAX_HINTS: usize = 4096;

#[derive(Clone, Debug)]
struct HintEntry {
    observation: ContainerObservation,
    expires_at: Instant,
}

/// Ephemeral overlay of fresher [`ContainerObservation`]s shared between
/// `MachineService::push_route_hint` and the ingress watch loop.
#[derive(Clone, Default)]
pub struct RouteHints {
    entries: Arc<Mutex<BTreeMap<ContainerId, HintEntry>>>,
    wake: Arc<Notify>,
}

impl RouteHints {
    /// Store any observation that is strictly fresher than what is currently held
    /// for its container, and wake the ingress watch loop if at least one was accepted.
    #[must_use]
    pub fn push(&self, observations: Vec<ContainerObservation>) -> bool {
        self.push_at(observations, Instant::now())
    }

    pub(crate) fn push_at(&self, observations: Vec<ContainerObservation>, now: Instant) -> bool {
        if observations.is_empty() {
            return false;
        }
        let expires_at = now + HINT_TTL;
        let mut woke = false;
        {
            let mut entries = self.entries.lock().expect("route hints lock");
            entries.retain(|_, entry| entry.expires_at > now);
            for observation in observations {
                let id = observation.container_id;
                let dominated = entries.get(&id).is_some_and(|existing| {
                    freshness_key(&observation) <= freshness_key(&existing.observation)
                });
                if dominated {
                    continue;
                }
                entries.insert(
                    id,
                    HintEntry {
                        observation,
                        expires_at,
                    },
                );
                woke = true;
            }
            while entries.len() > MAX_HINTS {
                let Some(oldest) = entries
                    .iter()
                    .min_by_key(|(id, entry)| (entry.expires_at, **id))
                    .map(|(id, _)| *id)
                else {
                    break;
                };
                entries.remove(&oldest);
            }
        }
        if woke {
            self.wake.notify_one();
        }
        woke
    }

    /// Overlay active hints that are strictly fresher than Corrosion's `observations`,
    /// evicting expired hints and any hint Corrosion has caught up to.
    pub fn merge(&self, observations: &mut Vec<ContainerObservation>) {
        self.merge_at(observations, Instant::now());
    }

    pub(crate) fn merge_at(&self, observations: &mut Vec<ContainerObservation>, now: Instant) {
        let mut entries = self.entries.lock().expect("route hints lock");
        entries.retain(|_, entry| entry.expires_at > now);
        if entries.is_empty() {
            return;
        }
        let mut seen = BTreeSet::new();
        for observation in observations.iter_mut() {
            let id = observation.container_id;
            seen.insert(id);
            let Some(hint) = entries.get(&id) else {
                continue;
            };
            if freshness_key(observation) >= freshness_key(&hint.observation) {
                entries.remove(&id);
            } else {
                *observation = hint.observation.clone();
            }
        }
        let mut evict_absent_out = Vec::new();
        for (id, hint) in entries.iter() {
            if seen.contains(id) {
                continue;
            }
            if *hint.observation.rotation() == CopyRotation::Out {
                evict_absent_out.push(*id);
            } else {
                observations.push(hint.observation.clone());
            }
        }
        for id in evict_absent_out {
            entries.remove(&id);
        }
    }

    /// Wait until a strictly fresher hint arrives.
    pub async fn notified(&self) {
        self.wake.notified().await;
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.lock().expect("route hints lock").len()
    }
}

fn rotation_rank(rotation: &CopyRotation) -> u8 {
    match rotation {
        CopyRotation::Pending | CopyRotation::Held(_) => 0,
        CopyRotation::In => 1,
        CopyRotation::Out => 2,
    }
}

fn freshness_key(observation: &ContainerObservation) -> (u8, Gen) {
    (
        rotation_rank(observation.rotation()),
        observation.copy_gen(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::{
        ContainerAddress, ContainerKind, ContainerObservationParts, ContainerRuntimeObservation,
        DeploymentLogId, HealthObservation, MachineId, Namespace, ResolvedServiceSpec,
    };

    fn container_id(hex: char) -> ContainerId {
        ContainerId::parse(std::iter::repeat_n(hex, 64).collect::<String>()).unwrap()
    }

    fn observation(hex: char, rotation: CopyRotation, r#gen: u64) -> ContainerObservation {
        let spec: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
            "service_id": "a".repeat(32),
            "name": "api",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "nginx:latest", "pull_policy": "missing" }
        }))
        .unwrap();
        ContainerObservationParts {
            container_id: container_id(hex),
            display_name: format!("api-{hex}"),
            created_at_unix_nanos: 1,
            machine_id: MachineId::parse("a".repeat(32)).unwrap(),
            namespace: Namespace::parse("default").unwrap(),
            kind: ContainerKind::ServiceContainer,
            runtime: ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            },
            effective_healthcheck: None,
            resolved_spec: spec,
            address: Some(ContainerAddress("10.210.1.2".parse().unwrap())),
            labels: Default::default(),
            rotation: Some(rotation),
            r#gen: Some(Gen::new(r#gen)),
            stopped: false,
            run: None,
            log_driver: None,
            admission: None,
            replaced_by: None,
            handed_off: None,
        }
        .try_into()
        .unwrap()
    }

    #[test]
    fn fresher_in_and_out_hints_overlay_older_corrosion_rows() {
        let hints = RouteHints::default();
        let now = Instant::now();

        assert!(hints.push_at(
            vec![
                observation('a', CopyRotation::In, 2),
                observation('b', CopyRotation::Out, 1),
                observation('c', CopyRotation::In, 3),
            ],
            now,
        ));
        assert_eq!(hints.len(), 3);

        let mut rows = vec![
            observation('a', CopyRotation::Pending, 2),
            observation('b', CopyRotation::In, 1),
        ];
        hints.merge_at(&mut rows, now);

        assert_eq!(rows.len(), 3);
        let by_id: BTreeMap<_, _> = rows
            .iter()
            .map(|row| (row.container_id, row.rotation().clone()))
            .collect();
        assert_eq!(by_id.get(&container_id('a')), Some(&CopyRotation::In));
        assert_eq!(by_id.get(&container_id('b')), Some(&CopyRotation::Out));
        assert_eq!(by_id.get(&container_id('c')), Some(&CopyRotation::In));
        assert_eq!(hints.len(), 3);
    }

    #[test]
    fn corrosion_catching_up_evicts_hint_and_stale_hint_never_overrides() {
        let hints = RouteHints::default();
        let now = Instant::now();

        assert!(hints.push_at(
            vec![
                observation('a', CopyRotation::In, 2),
                observation('b', CopyRotation::In, 1),
                observation('c', CopyRotation::Out, 1),
            ],
            now,
        ));

        // 'a' caught up to In; 'b' already moved past In to Out; 'c' is Gone (absent).
        let mut rows = vec![
            observation('a', CopyRotation::In, 2),
            observation('b', CopyRotation::Out, 1),
        ];
        hints.merge_at(&mut rows, now);

        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows.first().map(|row| row.rotation()),
            Some(&CopyRotation::In)
        );
        assert_eq!(
            rows.get(1).map(|row| row.rotation()),
            Some(&CopyRotation::Out)
        );
        assert_eq!(hints.len(), 0);
    }

    #[test]
    fn push_enforces_monotonic_freshness() {
        let hints = RouteHints::default();
        let now = Instant::now();
        let held = CopyRotation::Held(DeploymentLogId::parse("dep_1").unwrap());

        assert!(hints.push_at(vec![observation('a', held, 1)], now));
        // Pending has same rank as Held: not strictly fresher.
        assert!(!hints.push_at(vec![observation('a', CopyRotation::Pending, 1)], now));
        // In > Held: accepted.
        assert!(hints.push_at(vec![observation('a', CopyRotation::In, 1)], now));
        // Duplicate In: ignored.
        assert!(!hints.push_at(vec![observation('a', CopyRotation::In, 1)], now));
        // Higher gen at same rank: accepted.
        assert!(hints.push_at(vec![observation('a', CopyRotation::In, 2)], now));
        // Out > In: accepted.
        assert!(hints.push_at(vec![observation('a', CopyRotation::Out, 2)], now));
        // Stale In after Out: rejected.
        assert!(!hints.push_at(vec![observation('a', CopyRotation::In, 2)], now));
    }

    #[test]
    fn expired_hints_do_not_overlay_and_are_evicted() {
        let hints = RouteHints::default();
        let start = Instant::now();

        assert!(hints.push_at(vec![observation('a', CopyRotation::In, 1)], start));
        let mut rows = vec![observation('a', CopyRotation::Pending, 1)];
        hints.merge_at(&mut rows, start + HINT_TTL);

        assert_eq!(
            rows.first().map(|row| row.rotation()),
            Some(&CopyRotation::Pending)
        );
        assert_eq!(hints.len(), 0);
    }

    #[tokio::test]
    async fn push_wakes_waiting_ingress_loop_immediately() {
        let hints = RouteHints::default();
        let waiter = hints.clone();
        let woken = tokio::spawn(async move {
            waiter.notified().await;
        });
        tokio::task::yield_now().await;

        assert!(hints.push(vec![observation('a', CopyRotation::In, 1)]));
        tokio::time::timeout(Duration::from_secs(1), woken)
            .await
            .expect("hint push should wake listener immediately")
            .unwrap();
    }
}
