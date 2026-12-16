//! Active assignments enriched by the latest pinned, public owner reports.

mod live;
pub use live::LiveRuntime;

use crate::machine::{LocalMachineRecord, RecordOwner, profile::Profile};
use ployz_core::{
    Machine, MachineId, MachineObservation, MembershipObservation, authority::Member,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub(crate) const TOPIC: &str = "ployz.profile.v1";
pub(crate) const KEY: &str = "self";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    member: Member,
    profile: Profile,
}

type Pinned = BTreeMap<String, (iroh::EndpointId, Option<waypost::Change>)>;

fn read_profile(assigned: &Machine, pinned: &Pinned) -> Option<Profile> {
    let (pin, change) = pinned.get(assigned.id.as_str())?;
    if pin.as_bytes() != &assigned.waypost_key.0 {
        return None;
    }
    let change = change.as_ref().filter(|change| !change.deleted)?;
    let report: Report = serde_json::from_str(&change.value).ok()?;
    (report.member == Member::from(assigned)).then_some(report.profile)
}

pub type MachinesSnapshot = Option<Arc<ViewedMachines>>;

#[derive(Debug, Eq, PartialEq)]
pub struct ViewedMachines {
    pub observations: Vec<Machine>,
    pub incomplete_ids: Vec<MachineId>,
    pub conflicts: Vec<MachineObservation>,
}

impl ViewedMachines {
    #[must_use]
    pub fn new(mut observations: Vec<Machine>, incomplete_ids: Vec<MachineId>) -> Self {
        observations.sort_by_key(|row| row.id);
        Self {
            observations,
            incomplete_ids,
            conflicts: Vec::new(),
        }
    }

    #[must_use]
    pub fn get(&self, id: &MachineId) -> Option<&Machine> {
        self.observations.get(
            self.observations
                .binary_search_by_key(id, |row| row.id)
                .ok()?,
        )
    }

    #[must_use]
    pub fn from_assignments(record: &LocalMachineRecord) -> Self {
        Self::project(record, |_| None)
    }

    pub(crate) fn reproject(record: &LocalMachineRecord, viewed: Option<&Self>) -> Self {
        Self::project(record, |assigned| {
            let view = viewed?;
            let row = view.get(&assigned.id)?;
            (Member::from(row) == Member::from(assigned)
                && !view.incomplete_ids.contains(&assigned.id))
            .then(|| Profile::from(row))
        })
    }

    fn project(record: &LocalMachineRecord, profile: impl Fn(&Machine) -> Option<Profile>) -> Self {
        let mut incomplete_ids: Vec<_> = record.unroutable_members().collect();
        if record.assignments().is_empty() && incomplete_ids.is_empty() {
            incomplete_ids.push(record.id());
        }
        let observations = record
            .assignments()
            .iter()
            .map(|assigned| {
                if let Some(profile) = profile(assigned) {
                    profile.apply(assigned)
                } else {
                    incomplete_ids.push(assigned.id);
                    without_profile(assigned)
                }
            })
            .collect();
        let conflicts = record
            .conflicts()
            .map(|assigned| {
                let mut machine = without_profile(assigned);
                machine.join_approval = None;
                MachineObservation::new(machine, MembershipObservation::Conflict)
            })
            .collect();
        Self {
            observations,
            incomplete_ids,
            conflicts,
        }
    }

    fn same_topology(&self, other: &Self) -> bool {
        self.incomplete_ids == other.incomplete_ids
            && self.observations.len() == other.observations.len()
            && self
                .observations
                .iter()
                .zip(&other.observations)
                .all(|(a, b)| {
                    Member::from(a) == Member::from(b)
                        && a.name == b.name
                        && a.advertised_endpoints == b.advertised_endpoints
                        && a.runtime.leaving == b.runtime.leaving
                })
    }
}

fn without_profile(assignment: &Machine) -> Machine {
    Machine {
        accepts_builds: false,
        accepts_services: false,
        accepts_ingress: false,
        runtime: Default::default(),
        ..assignment.clone()
    }
}

#[derive(Clone)]
pub struct MachineView {
    link: Option<waypost::Node>,
    latest: watch::Receiver<MachinesSnapshot>,
    topology: watch::Receiver<()>,
}

impl MachineView {
    #[must_use]
    pub fn start(
        node: waypost::Node,
        local: RecordOwner,
        mut live: LiveRuntime,
        shutdown: CancellationToken,
    ) -> Self {
        let (publish, latest) = watch::channel::<MachinesSnapshot>(None);
        let (moved, topology) = watch::channel(());
        let link = Some(node.clone());
        let mut records = local.watch();
        let mut sealing = local.sealing();
        tokio::spawn(async move {
            let mut published = None;
            let mut links = Vec::new();
            let mut next = None;
            loop {
                let snapshot = match next.take() {
                    Some(snapshot) => snapshot,
                    None => node.watch_key(TOPIC, KEY, None).await,
                };
                let (revision, pinned) = match snapshot {
                    Ok((revision, owners)) => (Some(revision), owners),
                    Err(error) => {
                        tracing::warn!(%error, "could not read owner profiles");
                        (None, Pinned::new())
                    }
                };
                let connected = node.peers(None).await;
                let record = Arc::clone(&records.borrow_and_update());
                let own = live.observe(&record, *sealing.borrow_and_update());
                if published.as_ref() != Some(&own) {
                    published = replace(&node, own.as_ref()).then_some(own.clone());
                }
                let view = ViewedMachines::project(&record, |assigned| {
                    if assigned.id == record.id() {
                        return own.as_ref().map(Profile::from);
                    }
                    if connected
                        .binary_search_by(|name| name.as_str().cmp(assigned.id.as_str()))
                        .is_err()
                    {
                        return None;
                    }
                    read_profile(assigned, &pinned)
                });
                let changed = publish
                    .borrow()
                    .as_ref()
                    .is_none_or(|old| !old.same_topology(&view));
                if links != connected || publish.borrow().as_deref() != Some(&view) {
                    publish.send_replace(Some(Arc::new(view)));
                    if changed {
                        moved.send_replace(());
                    }
                }
                links = connected;
                next = tokio::select! {
                    () = shutdown.cancelled() => break,
                    () = publish.closed() => break,
                    result = records.changed() => {
                        if result.is_err() { break; }
                        None
                    }
                    Ok(()) = sealing.changed() => None,
                    () = live.changed() => None,
                    () = tokio::time::sleep(Duration::from_secs(1)), if published.is_none() || revision.is_none() => None,
                    _ = node.peers(Some(links.clone())) => None,
                    result = node.watch_key(TOPIC, KEY, revision), if revision.is_some() => Some(result),
                };
            }
            publish.send_replace(None);
            moved.send_replace(());
        });
        Self {
            link,
            latest,
            topology,
        }
    }

    #[must_use]
    pub(crate) fn rtts(&self) -> BTreeMap<String, Duration> {
        self.link
            .as_ref()
            .map(waypost::Node::rtts)
            .unwrap_or_default()
    }

    #[must_use]
    pub fn topology(&self) -> watch::Receiver<()> {
        self.topology.clone()
    }

    #[must_use]
    pub fn current(&self) -> MachinesSnapshot {
        self.latest.borrow().clone()
    }

    #[must_use]
    pub fn watch(&self) -> watch::Receiver<MachinesSnapshot> {
        self.latest.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn fixed(viewed: ViewedMachines) -> Self {
        let (_, latest) = watch::channel(Some(Arc::new(viewed)));
        let (_, topology) = watch::channel(());
        Self {
            link: None,
            latest,
            topology,
        }
    }
}

fn replace(node: &waypost::Node, own: Option<&Machine>) -> bool {
    let mut entries = BTreeMap::new();
    if let Some(machine) = own {
        let report = Report {
            member: Member::from(machine),
            profile: Profile::from(machine),
        };
        let Ok(value) = serde_json::to_string(&report) else {
            return false;
        };
        entries.insert(KEY.to_owned(), value);
    }
    match node.replace(TOPIC, &entries) {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(%error, "could not publish owner profile");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::test_support::ApprovingCluster;

    #[test]
    fn a_rekeyed_assignment_stays_listed_without_the_old_placement_policy() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::machine::test_support::founder(dir.path(), "edge");
        let mut record = store.record().clone();
        let mut peer = ApprovingCluster::new(2).admitting;
        let old = ViewedMachines::new(vec![peer.clone()], Vec::new());
        peer.waypost_key = ployz_core::WaypostPublicKey([4; 32]);
        record.set_assignments_for_test(vec![record.machine().unwrap().clone(), peer.clone()]);
        let view = ViewedMachines::reproject(&record, Some(&old));
        let listed = view.get(&peer.id).unwrap();
        assert_eq!(listed.waypost_key, peer.waypost_key);
        assert!(view.incomplete_ids.contains(&peer.id));
        assert!(!listed.accepts_services && !listed.accepts_builds && !listed.accepts_ingress);
    }

    #[test]
    fn a_cached_report_is_bound_to_both_the_pin_and_the_assignment() {
        let mut machine = ApprovingCluster::new(1).admitting;
        let mut bytes = [0x66; 32];
        bytes[0] = 0x58;
        let pin = iroh::EndpointId::from_bytes(&bytes).unwrap();
        machine.waypost_key = ployz_core::WaypostPublicKey(bytes);
        let report = Report {
            member: Member::from(&machine),
            profile: Profile::from(&machine),
        };
        let change = waypost::Change {
            owner: machine.id.to_string(),
            topic: TOPIC.into(),
            key: KEY.into(),
            version: 1,
            value: serde_json::to_string(&report).unwrap(),
            deleted: false,
        };
        let mut pinned = BTreeMap::from([(change.owner.clone(), (pin, Some(change)))]);
        assert_eq!(read_profile(&machine, &pinned), Some(report.profile));
        let mut moved = machine.clone();
        moved.subnet = "10.211.5.0/24".parse().unwrap();
        assert_eq!(read_profile(&moved, &pinned), None);
        let entry = pinned.get_mut(machine.id.as_str()).unwrap();
        entry.0 = iroh::EndpointId::from_bytes(&[1; 32]).unwrap();
        assert_eq!(read_profile(&machine, &pinned), None);
        let entry = pinned.get_mut(machine.id.as_str()).unwrap();
        entry.0 = pin;
        entry.1.as_mut().unwrap().deleted = true;
        assert_eq!(read_profile(&machine, &pinned), None);
    }
}
