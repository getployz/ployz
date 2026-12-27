//! Keeps the newest full spec of every Service the other Servers run, so one that ran only
//! on a Server that is gone can be read here. It only observes.
//!
//! What a Server runs comes from the view's current scan of it: complete, checked against
//! the digest its owner announced, and absent while the owner is off, starting or can't read
//! its Docker. Only that scan drops a spec. The values it leaves out come from asking the
//! owner for one Container, and an answer that fails leaves the spec kept before it.
//!
//! It is bounded: a changed scan waits out [`SETTLE`] so a Deploy's steps cost one pass and
//! Servers spread their reads, only a spec that changed is read or written, and at most
//! [`OWNERS_AT_ONCE`] Servers are asked together, each for one Container at a time.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
    time::Duration,
};

use futures_util::StreamExt as _;
use ployz_core::{
    ContainerKind, ContainerObservation, CopyRotation, Machine, MachineId, PeerSpec, ServiceKey,
    authority::Timestamp,
};
use sha2::{Digest as _, Sha256};
use tokio_util::sync::CancellationToken;

use super::{MachineView, ViewedMachines};
use crate::{
    backoff::jitter,
    docker::{Copied, MachineSpecStore, SpecStoreError},
    machine::LocalMachine,
};

/// The longest a changed scan waits to be copied, cut by up to half at random.
const SETTLE: Duration = Duration::from_secs(20);
const OWNERS_AT_ONCE: usize = 4;

type Rows = Arc<Vec<ContainerObservation>>;

/// Runs until `shutdown`, or until the view ends.
pub async fn run(machine: LocalMachine, machines: MachineView, shutdown: CancellationToken) {
    let Some(specs) = machine.containers().map(|runtime| runtime.specs().clone()) else {
        return shutdown.cancelled().await;
    };
    let _ = shutdown
        .run_until_cancelled(keep(&machine, &machines, &specs))
        .await;
}

async fn keep(machine: &LocalMachine, machines: &MachineView, specs: &MachineSpecStore) {
    let own = machine.record().id();
    let mut views = machines.watch();
    let mut copied = BTreeMap::new();
    loop {
        let changed = (views.borrow_and_update().as_deref())
            .is_some_and(|view| !view.uncopied(own, &copied).is_empty());
        if !changed {
            if views.changed().await.is_err() {
                return;
            }
            continue;
        }
        tokio::time::sleep(jitter(SETTLE)).await;
        let Some(view) = machines.current() else {
            continue;
        };
        pass(machine, specs, &view, &mut copied).await;
    }
}

/// Copy from every Server whose current scan isn't in `copied`, and add those that finish.
async fn pass(
    machine: &LocalMachine,
    specs: &MachineSpecStore,
    view: &ViewedMachines,
    copied: &mut BTreeMap<MachineId, Rows>,
) {
    let done: Vec<_> = futures_util::stream::iter(view.uncopied(machine.record().id(), copied))
        .map(|(owner, rows)| async move {
            match copy(machine, specs, &owner, &rows).await {
                Ok(true) => Some((owner.id, rows)),
                Ok(false) => None,
                Err(error) => {
                    tracing::warn!(
                        peer = %owner.id,
                        error = %ployz_core::error_chain::inline(&error),
                        "could not keep a Server's Service specs"
                    );
                    None
                }
            }
        })
        .buffer_unordered(OWNERS_AT_ONCE)
        .filter_map(std::future::ready)
        .collect()
        .await;
    copied.extend(done);
    copied.retain(|id, _| view.get(id).is_some());
}

/// Bring the specs kept for `owner` up to its scan `rows`. Returns whether they all are.
async fn copy(
    machine: &LocalMachine,
    specs: &MachineSpecStore,
    owner: &Machine,
    rows: &[ContainerObservation],
) -> Result<bool, SpecStoreError> {
    let newest = newest(rows);
    let kept = specs.peer_specs_seen(owner.id).await?;
    let gone: Vec<_> = (kept.keys())
        .filter(|service| !newest.contains_key(service))
        .cloned()
        .collect();
    let mut copied = Vec::new();
    let mut complete = true;
    for (service, row) in newest {
        let seen = seen(owner, row)?;
        if kept.get(&service) == Some(&seen) {
            continue;
        }
        let answer = machine.inspect_peer(owner.id, row.container_id).await;
        let Some(answer) = answer.map(|answer| answer.container).filter(|answer| {
            answer.machine_id == owner.id
                && answer.container_id == row.container_id
                && answer.kind == ContainerKind::ServiceContainer
                && key(answer) == service
        }) else {
            complete = false;
            break;
        };
        copied.push(Copied {
            seen,
            spec: PeerSpec {
                machine_id: owner.id,
                machine_name: owner.name.clone(),
                namespace: service.namespace,
                r#gen: row.copy_gen(),
                stopped: row.stopped,
                spec: answer.into_parts().resolved_spec,
                copied_at: Timestamp::now(),
            },
        });
    }
    if gone.is_empty() && copied.is_empty() && specs.peer_specs_whole(owner.id).await? == complete {
        return Ok(complete);
    }
    if !machine.record().accepts_machine(owner) {
        return Ok(false);
    }
    (specs.update_peer_specs(owner.id, gone, copied, complete)).await?;
    Ok(complete)
}

fn key(row: &ContainerObservation) -> ServiceKey {
    ServiceKey::new(row.namespace.clone(), row.service_id())
}

/// The copy of each Service in `rows` that last worked: its newest routed one, else the one a
/// Deploy holds stopped until its replacement serves, else the newest. Every Server runs
/// Ployz's own Services for itself, so those are left out.
fn newest(rows: &[ContainerObservation]) -> BTreeMap<ServiceKey, &ContainerObservation> {
    let order = |row: &ContainerObservation| {
        let unproven = !matches!(row.rotation(), CopyRotation::In | CopyRotation::Held(_));
        (unproven, row.newest_first())
    };
    let mut newest = BTreeMap::new();
    for row in rows {
        if row.kind != ContainerKind::ServiceContainer || row.namespace.is_system() {
            continue;
        }
        match newest.entry(key(row)) {
            Entry::Vacant(entry) => {
                entry.insert(row);
            }
            Entry::Occupied(mut entry) => {
                if order(row) < order(entry.get()) {
                    entry.insert(row);
                }
            }
        }
    }
    newest
}

/// A digest that changes when the spec kept for `row` would. A Container's environment and
/// Config content never change in place, so its ID stands for the values `row` leaves out.
fn seen(owner: &Machine, row: &ContainerObservation) -> Result<String, serde_json::Error> {
    let bytes = serde_json::to_vec(&(
        &owner.name,
        row.container_id,
        row.copy_gen(),
        row.stopped,
        &row.resolved_spec,
    ))?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

impl ViewedMachines {
    /// Every other Server whose scan is current and isn't the one in `copied`.
    fn uncopied(&self, own: MachineId, copied: &BTreeMap<MachineId, Rows>) -> Vec<(Machine, Rows)> {
        (self.observations.iter())
            .filter(|machine| machine.id != own && self.containers(machine).1)
            .filter_map(|machine| {
                let rows = &self.containers.get(&machine.id)?.rows;
                let done = (copied.get(&machine.id)).is_some_and(|done| Arc::ptr_eq(done, rows));
                (!done).then(|| (machine.clone(), Arc::clone(rows)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use ployz_core::{ContainerDetails, ContainerId, EnvValue, ResolvedServiceSpec};
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        docker::redacted_container,
        machine::{
            LocalMachineStore, RecordOwner,
            test_support::{ApprovingCluster, founder},
        },
    };

    /// This Server, with one other whose Docker answers as `docker` holds.
    struct Lab {
        dir: tempfile::TempDir,
        machine: LocalMachine,
        owner: Machine,
        docker: Arc<Mutex<Docker>>,
        view: ViewedMachines,
        copied: BTreeMap<MachineId, Rows>,
    }

    #[derive(Default)]
    struct Docker {
        rows: Vec<ContainerObservation>,
        /// Containers whose inspection fails.
        unread: Vec<ContainerId>,
        asked: usize,
    }

    impl Lab {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut store = founder(dir.path(), "edge");
            let joiner = LocalMachineStore::open(dir.path().join("peer")).unwrap();
            let owner = ApprovingCluster::new(2).assigned(joiner.record());
            let own = store.record().machine().unwrap().clone();
            store.set_assignments_for_test(vec![own, owner.clone()]);
            let docker = Arc::<Mutex<Docker>>::default();
            let answering = Arc::clone(&docker);
            let machine = LocalMachine::new(RecordOwner::spawn(store).unwrap()).with_peers(
                Arc::new(move |_, id| {
                    let mut docker = answering.lock().unwrap();
                    docker.asked += 1;
                    let row = (docker.rows.iter())
                        .find(|row| row.container_id == id && !docker.unread.contains(&id))
                        .cloned();
                    Box::pin(async move { row.map(details) })
                }),
            );
            let view = ViewedMachines::new(vec![owner.clone()], vec![]);
            Self {
                dir,
                machine,
                owner,
                docker,
                view,
                copied: BTreeMap::new(),
            }
        }

        async fn specs(&self) -> MachineSpecStore {
            MachineSpecStore::open(self.dir.path().join("machine.db"))
                .await
                .unwrap()
        }

        /// The owner now runs `rows`, and its scan says so.
        fn runs(&mut self, rows: Vec<ContainerObservation>) {
            let scan = rows.iter().map(redacted_container).collect();
            self.docker.lock().unwrap().rows = rows;
            self.view.inspect_for_test(&self.owner, Some(scan));
        }

        async fn pass(&mut self) {
            let specs = self.specs().await;
            pass(&self.machine, &specs, &self.view, &mut self.copied).await;
        }

        /// A new process over the same disk.
        fn restart(&mut self) {
            self.copied.clear();
        }

        async fn kept(&self) -> Vec<ResolvedServiceSpec> {
            let kept = self.specs().await.peer_specs().await.unwrap().specs;
            assert!(kept.iter().all(|kept| kept.machine_id == self.owner.id));
            kept.into_iter().map(|kept| kept.spec).collect()
        }

        async fn whole(&self) -> bool {
            let whole = self.specs().await.peer_specs().await.unwrap().whole;
            whole == [self.owner.id]
        }

        async fn tokens(&self) -> Vec<EnvValue> {
            self.kept().await.iter().map(token).collect()
        }

        fn asked(&self) -> usize {
            self.docker.lock().unwrap().asked
        }

        /// Container `id` of Service `service`, given `token`.
        fn row(&self, id: char, service: char, token: Value, more: Value) -> ContainerObservation {
            let mut row = json!({
                "container_id": id.to_string().repeat(64),
                "display_name": "copy",
                "machine_id": self.owner.id,
                "namespace": "app",
                "kind": "service_container",
                "runtime": { "state": "created" },
                "rotation": "in",
                "resolved_spec": {
                    "service_id": service.to_string().repeat(32),
                    "name": format!("service-{service}"),
                    "mode": { "mode": "replicated", "replicas": 1 },
                    "container": {
                        "image": "example.test/image",
                        "pull_policy": "missing",
                        "environment": { "TOKEN": token },
                    },
                },
            });
            let more = more.as_object().unwrap().clone();
            row.as_object_mut().unwrap().extend(more);
            serde_json::from_value(row).unwrap()
        }
    }

    fn details(container: ContainerObservation) -> ContainerDetails {
        let opened = json!({ "TOKEN": "opened" });
        serde_json::from_value(json!({ "container": container, "environment": opened })).unwrap()
    }

    fn token(spec: &ResolvedServiceSpec) -> EnvValue {
        spec.container.environment.get("TOKEN").unwrap().clone()
    }

    fn sealed() -> Value {
        json!({ "sealed": "A".repeat(64), "scope": "shared", "key": "TOKEN" })
    }

    #[tokio::test]
    async fn a_spec_outlives_a_restart_and_its_owner_being_off_and_forgotten() {
        let mut lab = Lab::new();
        let row = lab.row('a', 'b', sealed(), json!({}));
        let kept = [row.resolved_spec.clone()];
        lab.runs(vec![row]);
        lab.pass().await;
        assert_eq!(lab.kept().await, kept);

        lab.restart();
        lab.pass().await;
        assert_eq!(lab.kept().await, kept);
        assert_eq!(lab.asked(), 1, "a spec already on disk is not read again");

        lab.view = ViewedMachines::new(vec![lab.owner.clone()], vec![lab.owner.id]);
        lab.restart();
        lab.pass().await;
        assert_eq!(lab.kept().await, kept, "off");

        lab.view = ViewedMachines::new(vec![], vec![]);
        lab.pass().await;
        assert_eq!(lab.kept().await, kept, "forgotten");
    }

    /// Once a person lets go of a Service, no copy brings it back.
    #[tokio::test]
    async fn a_dropped_service_leaves_no_copy_and_the_others_stay() {
        let mut lab = Lab::new();
        let [gone, stays] =
            [('a', 'b'), ('c', 'd')].map(|(id, of)| lab.row(id, of, sealed(), json!({})));
        lab.runs(vec![gone.clone(), stays.clone()]);
        lab.pass().await;
        let specs = lab.specs().await;
        let elsewhere = ServiceKey::new("shop".parse().unwrap(), gone.resolved_spec.service_id);
        assert_eq!(specs.drop_peer_specs(elsewhere).await.unwrap(), 0);
        assert_eq!(specs.drop_peer_specs(key(&gone)).await.unwrap(), 1);
        assert_eq!(specs.drop_peer_specs(key(&gone)).await.unwrap(), 0);
        assert_eq!(lab.kept().await, std::slice::from_ref(&stays.resolved_spec));
    }

    /// A Server that ran nothing is known to have run nothing.
    #[tokio::test]
    async fn an_empty_server_is_whole_after_a_restart() {
        let mut lab = Lab::new();
        assert!(!lab.whole().await);
        lab.runs(vec![]);
        lab.pass().await;
        lab.restart();
        assert!(lab.whole().await);
    }

    #[tokio::test]
    async fn only_a_complete_scan_drops_a_removed_service() {
        let mut lab = Lab::new();
        let row = lab.row('a', 'b', json!("one"), json!({}));
        lab.runs(vec![row]);
        lab.pass().await;

        lab.docker.lock().unwrap().rows.clear();
        lab.view.inspect_for_test(&lab.owner, None);
        lab.restart();
        lab.pass().await;
        assert_eq!(lab.kept().await.len(), 1, "its Docker went unread");

        lab.runs(vec![]);
        lab.pass().await;
        assert_eq!(lab.kept().await, []);
    }

    #[tokio::test]
    async fn a_changed_secret_replaces_the_spec_and_a_failed_answer_keeps_it() {
        let mut lab = Lab::new();
        let first = lab.row('a', 'b', json!("one"), json!({}));
        let second = lab.row('c', 'd', json!("one"), json!({}));
        lab.runs(vec![first, second.clone()]);
        lab.pass().await;

        let first = lab.row('e', 'b', json!("two"), json!({}));
        let changed = lab.row('f', 'd', sealed(), json!({}));
        lab.docker.lock().unwrap().unread = vec![changed.container_id];
        lab.runs(vec![first.clone(), changed.clone()]);
        lab.pass().await;
        let [first, second, changed] =
            [first, second, changed].map(|row| token(&row.resolved_spec));
        assert_eq!(lab.tokens().await, [first.clone(), second]);
        assert!(!lab.whole().await);

        lab.docker.lock().unwrap().unread.clear();
        lab.pass().await;
        assert_eq!(lab.tokens().await, [first, changed]);
        assert!(lab.whole().await);
        let asked = lab.asked();
        lab.pass().await;
        assert_eq!(lab.asked(), asked, "nothing changed");
    }

    #[tokio::test]
    async fn a_service_keeps_its_last_working_copys_spec_and_ployzs_own_keep_none() {
        let mut lab = Lab::new();
        let routed = lab.row('a', 'b', json!("routed"), json!({ "gen": 5 }));
        let started = json!({ "gen": 6, "rotation": "pending" });
        lab.runs(vec![
            lab.row('c', 'b', json!("replaced"), json!({ "gen": 4 })),
            routed.clone(),
            lab.row('d', 'b', json!("not routed yet"), started),
            lab.row(
                'e',
                'f',
                json!("own"),
                json!({ "namespace": "ployz-system" }),
            ),
        ]);
        lab.pass().await;
        assert_eq!(
            lab.kept().await,
            std::slice::from_ref(&routed.resolved_spec)
        );

        let held = json!({ "gen": 5, "rotation": { "held": "c".repeat(32) } });
        let held = lab.row('a', 'b', json!("routed"), held);
        let started = json!({ "gen": 6, "rotation": "pending" });
        let started = lab.row('d', 'b', json!("hasn't served"), started);
        lab.runs(vec![held.clone(), started]);
        lab.pass().await;
        assert_eq!(lab.kept().await, std::slice::from_ref(&held.resolved_spec));

        let served = lab.row('d', 'b', json!("serves"), json!({ "gen": 6 }));
        lab.runs(vec![held, served.clone()]);
        lab.pass().await;
        assert_eq!(
            lab.kept().await,
            std::slice::from_ref(&served.resolved_spec)
        );
    }
}
