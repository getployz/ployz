use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use futures_util::{StreamExt, stream::FuturesUnordered};
use ployz_core::{
    ContainerObservation, DockerVolume, ListContainersRequest, MACHINE_API_PORT, Machine,
    MachineId, MachineName, authority::Member,
};
use ployz_decide::owner::{self, Read, Route};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{
    MachinesSnapshot, ViewedMachines,
    inspection::{self, Generation, Loaded, Stamp},
};
use crate::{
    docker::Scans,
    machine::RecordOwner,
    mesh_peer,
    runtime_probe::{self, Heard},
};

const READS: usize = 8;
const DEADLINE: Duration = Duration::from_secs(3);

impl ViewedMachines {
    pub(crate) fn collisions(
        &self,
        record: &crate::machine::LocalMachineRecord,
    ) -> BTreeSet<ployz_core::ContainerId> {
        let mut ids = std::collections::BTreeSet::new();
        let mut collisions = std::collections::BTreeSet::new();
        for machine in record.assignments() {
            for row in self.containers(machine).0 {
                if !ids.insert(row.container_id) {
                    collisions.insert(row.container_id);
                }
            }
        }
        collisions
    }

    fn reconcile(&mut self, mut next: Self) -> bool {
        let changed = !self.same_topology(&next)
            || self.announced.iter().any(|(id, previous)| {
                next.announced
                    .get(id)
                    .is_none_or(|now| now.subscription != previous.subscription)
            });
        let retained = |owner: &Member| {
            next.get(&owner.id)
                .is_some_and(|machine| Member::from(machine) == *owner)
        };
        self.containers
            .retain(|_, loaded| retained(&loaded.generation.owner));
        self.volumes
            .retain(|_, loaded| retained(&loaded.generation.owner));
        if changed {
            let mut heard = std::mem::take(&mut self.heard);
            let unchanged = |id: &MachineId| {
                self.get(id)
                    .zip(next.get(id))
                    .is_some_and(|(a, b)| Member::from(a) == Member::from(b))
            };
            heard.service_paths.retain(|id, _| unchanged(id));
            heard.answered.retain(|id| {
                unchanged(id)
                    && next.announced.get(id).map(|r| r.subscription)
                        == self.announced.get(id).map(|r| r.subscription)
            });
            heard.unanswered.retain(unchanged);
            next.heard = heard;
        } else {
            next.heard = std::mem::take(&mut self.heard);
        }
        next.containers = std::mem::take(&mut self.containers);
        next.volumes = std::mem::take(&mut self.volumes);
        *self = next;
        changed
    }

    fn generation(
        &self,
        machine: &Machine,
        stamp: impl FnOnce(inspection::Inspection) -> Option<Stamp>,
    ) -> Option<Generation> {
        let report = self.announcement(machine)?;
        Some(Generation {
            owner: Member::from(machine),
            subscription: report.subscription,
            stamp: stamp(report.inspection)?,
        })
    }

    pub(crate) fn containers(&self, machine: &Machine) -> (&[ContainerObservation], bool) {
        visible(
            self.containers.get(&machine.id),
            machine,
            self.generation(machine, |read| read.containers),
        )
    }

    /// Whether this daemon ever read `machine`'s copies, however old that is.
    pub(crate) fn read_containers(&self, machine: &Machine) -> bool {
        (self.containers.get(&machine.id))
            .is_some_and(|loaded| loaded.generation.owner == Member::from(machine))
    }

    /// What a pass makes of another Machine's copies.
    pub(crate) fn route(&self, machine: &Machine) -> Route {
        let path = self.heard.service_paths.get(&machine.id).copied();
        owner::route(self.containers(machine).1, path)
    }

    /// The other Machines that keep this one's proxy from confirming any route.
    pub(crate) fn holding_up(
        &self,
        record: &crate::machine::LocalMachineRecord,
    ) -> Vec<(MachineId, MachineName)> {
        Self::reproject(record, Some(self))
            .observations
            .into_iter()
            .filter(|machine| machine.id != record.id() && !self.route(machine).confirms())
            .map(|machine| (machine.id, machine.name))
            .collect()
    }

    pub(crate) fn volumes(&self, machine: &Machine) -> (&[DockerVolume], bool) {
        visible(
            self.volumes.get(&machine.id),
            machine,
            self.generation(machine, |read| read.volumes),
        )
    }

    fn request(&self, machine: &Machine) -> Option<Request> {
        let containers = self
            .generation(machine, |read| read.containers)
            .filter(|_| !self.containers(machine).1);
        let volumes = self
            .generation(machine, |read| read.volumes)
            .filter(|_| !self.volumes(machine).1);
        (containers.is_some() || volumes.is_some()).then(|| Request {
            machine: machine.clone(),
            containers,
            volumes,
        })
    }

    fn install(&mut self, request: Request, scans: Scans) -> bool {
        let machine = &request.machine;
        let mut complete = true;
        if let Some(generation) = request.containers {
            let current = self.generation(machine, |read| read.containers);
            let verified = inspection::matching(scans.containers, generation.stamp)
                .filter(|rows| inspection::containers(machine, rows));
            complete &= install(&mut self.containers, generation, current.as_ref(), verified);
        }
        if let Some(generation) = request.volumes {
            let current = self.generation(machine, |read| read.volumes);
            let verified = inspection::matching(scans.volumes, generation.stamp)
                .filter(|rows| inspection::volumes(machine, rows));
            complete &= install(&mut self.volumes, generation, current.as_ref(), verified);
        }
        complete
    }
}

fn visible<'a, T>(
    loaded: Option<&'a Loaded<T>>,
    machine: &Machine,
    current: Option<Generation>,
) -> (&'a [T], bool) {
    let Some(loaded) = loaded else {
        return (&[], false);
    };
    let same = loaded.generation.owner == Member::from(machine);
    match owner::read(same, current.as_ref(), Some(&loaded.generation)) {
        Read::Drop => (&[], false),
        Read::Stale | Read::Fetch => (&loaded.rows, false),
        Read::Current => (&loaded.rows, true),
    }
}

fn install<T>(
    target: &mut BTreeMap<MachineId, Loaded<T>>,
    generation: Generation,
    current: Option<&Generation>,
    rows: Option<Arc<Vec<T>>>,
) -> bool {
    if owner::install(&generation, current, rows.is_some())
        && let Some(rows) = rows
    {
        target.insert(generation.owner.id, Loaded { generation, rows });
        true
    } else {
        false
    }
}

struct Request {
    machine: Machine,
    containers: Option<Generation>,
    volumes: Option<Generation>,
}

impl Request {
    async fn read(self, local: RecordOwner, scans: watch::Receiver<Scans>) -> (Self, Scans) {
        let mut records = local.watch();
        let revoked = records.wait_for(|r| !r.accepts_machine(&self.machine));
        let result = tokio::select! {
            biased;
            _ = revoked => Scans::default(),
            result = tokio::time::timeout(DEADLINE, self.fetch(local.record().id(), &scans)) => result.unwrap_or_default(),
        };
        (self, result)
    }

    async fn fetch(&self, entry: MachineId, scans: &watch::Receiver<Scans>) -> Scans {
        if self.machine.id == entry {
            return scans.borrow().clone();
        }
        let Ok(client) = mesh_peer::owner_client(&self.machine) else {
            return Scans::default();
        };
        let (containers, volumes) = tokio::join!(
            async {
                let observed = self.containers.as_ref()?.stamp;
                let request = ListContainersRequest {
                    observed: Some(observed),
                    ..Default::default()
                };
                mesh_peer::containers_on(&self.machine, client.clone(), request)
                    .await
                    .ok()
                    .map(Arc::new)
            },
            async {
                let observed = self.volumes.as_ref()?.stamp;
                mesh_peer::volumes_on(&self.machine, client.clone(), Some(observed))
                    .await
                    .ok()
                    .map(Arc::new)
            }
        );
        Scans {
            containers,
            volumes,
            domains: None,
        }
    }
}

pub(super) async fn run(
    local: RecordOwner,
    mut reports: watch::Receiver<MachinesSnapshot>,
    scans: watch::Receiver<Scans>,
    publish: watch::Sender<MachinesSnapshot>,
    moved: watch::Sender<()>,
    shutdown: CancellationToken,
) {
    let mut view = ViewedMachines::new(Vec::new(), Vec::new());
    let mut pending = FuturesUnordered::new();
    let mut active = BTreeSet::new();
    let mut missed = BTreeSet::new();
    let (heard_tx, mut hearing) = watch::channel(Heard::default());
    let (targets, peers) = watch::channel(Vec::new());
    let dialer = runtime_probe::Dialer::new(MACHINE_API_PORT);
    let probe = runtime_probe::probe_peers(
        peers,
        heard_tx,
        runtime_probe::PROBE_INTERVAL,
        runtime_probe::PATH_INTERVAL,
        |address| dialer.answers(address),
        crate::network::service_paths,
    );
    tokio::pin!(probe);
    let mut retry = tokio::time::interval(Duration::from_secs(2));
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            () = publish.closed() => break,
            () = &mut probe => break,
            change = reports.changed() => {
                if change.is_err() { break; }
                let Some(next) = reports.borrow_and_update().clone() else { break; };
                if view.reconcile((*next).clone()) {
                    hearing.borrow_and_update();
                    let entry = local.record().id();
                    targets.send_replace(view.observations.iter().filter(|m| m.id != entry)
                        .map(runtime_probe::Peer::from).collect());
                }
            }
            Ok(()) = hearing.changed() => view.heard = hearing.borrow_and_update().clone(),
            Some((request, scans)) = pending.next(), if !pending.is_empty() => {
                let request: Request = request;
                let id = request.machine.id;
                active.remove(&id);
                if local.record().accepts_machine(&request.machine) && !view.install(request, scans) {
                    missed.insert(id);
                }
            }
            _ = retry.tick(), if !missed.is_empty() => missed.clear(),
        }
        let mut changed = false;
        publish.send_if_modified(|previous| {
            if previous.as_deref() == Some(&view) {
                return false;
            }
            changed = previous
                .as_deref()
                .is_none_or(|old| !old.same_topology(&view));
            *previous = Some(Arc::new(view.clone()));
            true
        });
        if changed {
            moved.send_replace(());
        }
        for machine in &view.observations {
            if pending.len() >= READS {
                break;
            }
            if active.contains(&machine.id) || missed.contains(&machine.id) {
                continue;
            }
            if let Some(request) = view.request(machine) {
                active.insert(machine.id);
                pending.push(request.read(local.clone(), scans.clone()));
            }
        }
    }
    publish.send_replace(None);
    moved.send_replace(());
}

#[cfg(any(test, feature = "test-support"))]
impl ViewedMachines {
    /// Every Server read and answering pings, except each in `silent`: its containers are
    /// unread, and its pings answer or don't as given.
    #[must_use]
    pub fn heard_for_test(mut self, silent: &[(MachineId, bool)]) -> Self {
        for machine in self.observations.clone() {
            let ping = silent.iter().find(|(id, _)| *id == machine.id);
            if ping.is_none() {
                self.inspect_for_test(&machine, Some(Vec::new()));
            }
            let answers = ping.is_none_or(|(_, answers)| *answers);
            self.heard.service_paths.insert(machine.id, answers);
        }
        self
    }

    pub(crate) fn inspect_for_test(
        &mut self,
        machine: &Machine,
        rows: Option<Vec<ContainerObservation>>,
    ) {
        let scans = Scans {
            containers: rows.map(Arc::new),
            volumes: Some(Arc::new(Vec::new())),
            domains: None,
        };
        self.announced.insert(
            machine.id,
            super::Announcement {
                subscription: Some(1),
                inspection: inspection::Inspection::of(&scans),
                certificates: Default::default(),
            },
        );
        if let Some(read) = self.request(machine) {
            assert!(self.install(read, scans));
        }
    }

    #[cfg(test)]
    pub(crate) fn announce_for_test(
        &mut self,
        machine: &Machine,
        certificates: crate::certificates::peer::Public,
    ) {
        self.announced.insert(
            machine.id,
            super::Announcement {
                subscription: Some(1),
                inspection: inspection::Inspection::of(&Scans::default()),
                certificates,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{machine::test_support::ApprovingCluster, owners::Announcement};

    fn announce(machine: &Machine, link: u64) -> (ViewedMachines, Scans) {
        let scans = Scans {
            containers: Some(Arc::new(vec![])),
            volumes: None,
            domains: None,
        };
        let mut view = ViewedMachines::new(vec![machine.clone()], vec![]);
        view.announced.insert(
            machine.id,
            Announcement {
                subscription: Some(link),
                inspection: inspection::Inspection::of(&scans),
                certificates: super::super::tests::hints(link),
            },
        );
        (view, scans)
    }

    #[test]
    fn a_late_empty_read_cannot_clear_a_new_owners_incomplete_flag() {
        let original = ApprovingCluster::new(1).admitting;
        let (mut current, scans) = announce(&original, 1);
        let before = current.request(&original).unwrap();
        let mut replacement = original.clone();
        replacement.waypost_key = ployz_core::WaypostPublicKey([4; 32]);
        assert_eq!(
            current.certificates(&original),
            Some(&super::super::tests::hints(1))
        );
        let (after, _) = announce(&replacement, 1);
        assert!(current.reconcile(after));
        assert!(!current.install(before, scans));
        assert!(!current.containers(&replacement).1);
        assert_eq!(current.certificates(&original), None);
    }

    #[test]
    fn a_new_subscription_preserves_a_private_path_but_requires_fresh_reads() {
        let peer = ApprovingCluster::new(1).admitting;
        let (mut current, scans) = announce(&peer, 1);
        current.heard.answered.push(peer.id);
        current.heard.service_paths.insert(peer.id, true);
        let first = current.request(&peer).unwrap();
        assert!(current.install(first, scans.clone()));
        let (next, _) = announce(&peer, 2);
        assert!(current.reconcile(next));
        assert_eq!(
            current.certificates(&peer),
            Some(&super::super::tests::hints(2))
        );
        assert!(current.heard.answered.is_empty());
        assert_eq!(current.heard.service_paths.get(&peer.id), Some(&true));
        assert!(!current.containers(&peer).1);
        let read = current.request(&peer).unwrap();
        assert!(current.install(read, scans));
        assert!(current.containers(&peer).1);
        assert!(!current.volumes(&peer).1);
        assert!(current.reconcile(ViewedMachines::new(vec![], vec![])));
        assert_eq!(current.certificates(&peer), None);
        assert!(current.heard.service_paths.is_empty());
        assert!(!current.containers(&peer).1);
    }
}
