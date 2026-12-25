//! Active assignments enriched by the latest pinned, public owner reports.

pub(crate) mod inspection;
mod live;
mod refresh;
pub use inspection::matching;
use inspection::{Inspection, Loaded};
pub use live::LiveRuntime;

use crate::certificates::peer::Public;
use crate::machine::{LocalMachineRecord, RecordOwner, profile::Profile};
use ployz_core::{
    ContainerObservation, DockerVolume, Machine, MachineId, MachineObservation,
    MembershipObservation, authority::Member, is_ployz_host,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub(crate) const TOPIC: &str = "ployz.owner.v1";
pub(crate) const KEY: &str = "self";
/// Largest certificate hints one report carries, as JSON. The peer bounds what it
/// publishes the same way; a report over it carries no hints.
pub(crate) const CERTIFICATE_HINTS_LIMIT: usize = 128 << 10;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    member: Member,
    profile: Profile,
    inspection: Inspection,
    #[serde(default, skip_serializing_if = "no_hints")]
    certificates: Public,
    /// Every domain a spec this Machine holds publishes, its removed Containers' included.
    /// `None` until it read them, and while the Cluster never saved a registry login: before
    /// that a Server that can't read this field may be in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    domains: Option<BTreeSet<String>>,
}

fn no_hints(public: &Public) -> bool {
    *public == Public::default()
}

fn bounded(public: Public) -> Option<Public> {
    serde_json::to_vec(&public)
        .is_ok_and(|bytes| bytes.len() <= CERTIFICATE_HINTS_LIMIT)
        .then_some(public)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Announcement {
    subscription: Option<u64>,
    inspection: Inspection,
    certificates: Public,
}

type Pinned = BTreeMap<String, (iroh::EndpointId, Option<u64>, Option<waypost::Change>)>;

/// The last report of `assigned`, with its subscription while it is connected.
fn last_report(assigned: &Machine, pinned: &Pinned) -> Option<(Report, Option<u64>)> {
    let (pin, link, change) = pinned.get(assigned.id.as_str())?;
    if pin.as_bytes() != &assigned.waypost_key.0 {
        return None;
    }
    let change = change.as_ref().filter(|change| !change.deleted)?;
    let report: Report = serde_json::from_str(&change.value).ok()?;
    (report.member == Member::from(assigned)).then_some((report, *link))
}

fn read_profile(assigned: &Machine, pinned: &Pinned) -> Option<(Profile, Announcement)> {
    let (report, Some(link)) = last_report(assigned, pinned)? else {
        return None;
    };
    Some((
        report.profile,
        Announcement {
            subscription: Some(link),
            inspection: report.inspection,
            certificates: bounded(report.certificates).unwrap_or_default(),
        },
    ))
}

/// Fold what each of `assigned` last said it publishes into `known`. One that says nothing,
/// as after its daemon restarts, keeps what it said before.
fn learn_domains(
    known: &mut BTreeMap<MachineId, BTreeSet<String>>,
    assigned: &[Machine],
    pinned: &Pinned,
) {
    known.retain(|id, _| assigned.iter().any(|row| row.id == *id));
    for row in assigned {
        if let Some(domains) = last_report(row, pinned).and_then(|(report, _)| report.domains) {
            known.insert(row.id, domains);
        }
    }
}

pub type MachinesSnapshot = Option<Arc<ViewedMachines>>;

#[derive(Clone, Debug, PartialEq)]
pub struct ViewedMachines {
    pub observations: Vec<Machine>,
    pub incomplete_ids: Vec<MachineId>,
    pub conflicts: Vec<MachineObservation>,
    announced: BTreeMap<MachineId, Announcement>,
    containers: BTreeMap<MachineId, Loaded<ContainerObservation>>,
    volumes: BTreeMap<MachineId, Loaded<DockerVolume>>,
    pub(crate) heard: crate::runtime_probe::Heard,
    /// What each Machine last said it supports since this daemon started, connected or not.
    capabilities: BTreeMap<MachineId, BTreeSet<String>>,
    /// What each other Machine last said it publishes, connected or not.
    domains: BTreeMap<MachineId, BTreeSet<String>>,
}

impl ViewedMachines {
    #[must_use]
    pub fn new(mut observations: Vec<Machine>, incomplete_ids: Vec<MachineId>) -> Self {
        observations.sort_by_key(|row| row.id);
        Self {
            observations,
            incomplete_ids,
            conflicts: Vec::new(),
            announced: BTreeMap::new(),
            containers: BTreeMap::new(),
            volumes: BTreeMap::new(),
            heard: Default::default(),
            capabilities: BTreeMap::new(),
            domains: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn heard_from(mut self, id: MachineId, capabilities: &[&str]) -> Self {
        let said = capabilities.iter().map(ToString::to_string).collect();
        self.capabilities.insert(id, said);
        self
    }

    /// Whether `id` last said it supports `capability`, or `None` when this daemon never
    /// heard from it.
    pub(crate) fn supports(&self, id: &MachineId, capability: &str) -> Option<bool> {
        Some(self.capabilities.get(id)?.contains(capability))
    }

    /// Every domain another Machine's specs publish, as each last said.
    pub(crate) fn domains(&self) -> impl Iterator<Item = &str> {
        self.domains.values().flatten().map(String::as_str)
    }

    #[must_use]
    pub fn get(&self, id: &MachineId) -> Option<&Machine> {
        self.observations.get(
            self.observations
                .binary_search_by_key(id, |row| row.id)
                .ok()?,
        )
    }

    pub(crate) fn up(&self, id: &MachineId, heard: &crate::runtime_probe::Heard) -> bool {
        !self.incomplete_ids.contains(id) && heard.answered.contains(id)
    }

    /// The certificate hints in `machine`'s live report, while that report is current
    /// and still bound to this exact assignment.
    #[must_use]
    pub fn certificates(&self, machine: &Machine) -> Option<&Public> {
        Some(&self.announcement(machine)?.certificates)
    }

    fn announcement(&self, machine: &Machine) -> Option<&Announcement> {
        let bound = self.get(&machine.id)?;
        (Member::from(bound) == Member::from(machine))
            .then(|| self.announced.get(&machine.id))
            .flatten()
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

    fn project(
        record: &LocalMachineRecord,
        mut profile: impl FnMut(&Machine) -> Option<Profile>,
    ) -> Self {
        let mut incomplete_ids: Vec<_> = record.unroutable_members().collect();
        if record.assignments().is_empty() && incomplete_ids.is_empty() {
            incomplete_ids.push(record.id());
        }
        let holders = record.certificate_holders();
        let observations = record
            .assignments()
            .iter()
            .map(|assigned| {
                if let Some(profile) = profile(assigned) {
                    profile.apply(assigned, holders.contains(&assigned.id))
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
            conflicts,
            ..Self::new(observations, incomplete_ids)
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
        let (reports, reports_rx) = watch::channel(None);
        tokio::spawn(refresh::run(
            local,
            reports_rx,
            live.scans.clone(),
            publish,
            moved,
            shutdown.clone(),
        ));
        tokio::spawn(async move {
            let mut published = None;
            let mut next = None;
            let mut domains = BTreeMap::new();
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
                let record = Arc::clone(&records.borrow_and_update());
                let scans = live.scans.borrow_and_update().clone();
                let certificates = live.certificates();
                let own = live
                    .observe(&record, *sealing.borrow_and_update())
                    .map(|machine| Report {
                        member: Member::from(&machine),
                        profile: Profile::from(&machine),
                        inspection: Inspection::of(&scans),
                        certificates,
                        domains: (scans.domains.as_ref())
                            .filter(|_| record.ever_kept_a_login())
                            .map(|names| names.iter().filter(|name| !is_ployz_host(name)))
                            .map(|names| names.cloned().collect()),
                    });
                if published.as_ref() != Some(&own) {
                    published = replace(&node, own.as_ref()).then_some(own.clone());
                }
                let mut announced = BTreeMap::new();
                let mut view = ViewedMachines::project(&record, |assigned| {
                    let (profile, report) = if assigned.id == record.id() {
                        let me = own.as_ref()?;
                        (
                            me.profile.clone(),
                            Announcement {
                                subscription: None,
                                inspection: me.inspection,
                                certificates: me.certificates.clone(),
                            },
                        )
                    } else {
                        read_profile(assigned, &pinned)?
                    };
                    announced.insert(assigned.id, report);
                    Some(profile)
                });
                view.announced = announced;
                view.capabilities = (record.assignments().iter())
                    .filter_map(|assigned| {
                        let (report, _) = last_report(assigned, &pinned)?;
                        Some((assigned.id, report.profile.capabilities().clone()))
                    })
                    .collect();
                learn_domains(&mut domains, record.assignments(), &pinned);
                view.domains.clone_from(&domains);
                if reports.borrow().as_deref() != Some(&view) {
                    reports.send_replace(Some(Arc::new(view)));
                }
                next = tokio::select! {
                    () = shutdown.cancelled() => break,
                    () = reports.closed() => break,
                    result = records.changed() => {
                        if result.is_err() { break; }
                        None
                    }
                    Ok(()) = sealing.changed() => None,
                    () = live.changed() => None,
                    () = tokio::time::sleep(Duration::from_secs(1)), if published.is_none() || revision.is_none() => None,
                    result = node.watch_key(TOPIC, KEY, revision), if revision.is_some() => Some(result),
                };
            }
            reports.send_replace(None);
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

fn replace(node: &waypost::Node, own: Option<&Report>) -> bool {
    let mut entries = BTreeMap::new();
    if let Some(report) = own {
        let Ok(value) = serde_json::to_string(report) else {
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
pub(super) mod tests {
    use super::*;
    use crate::certificates::peer::{Challenge, Offer};
    use crate::machine::test_support::ApprovingCluster;

    pub(in crate::owners) fn hints(generation: u64) -> Public {
        let host = ployz_core::CertificateHost::parse("app.example.com").unwrap();
        let offer = Offer {
            generation,
            fingerprint: [7; 32],
            manual: false,
            expires: 1_900_000_000,
        };
        Public {
            offers: BTreeMap::from([(host, offer)]),
            challenges: BTreeMap::new(),
        }
    }

    fn oversized() -> Public {
        let challenges = (0..512)
            .map(|n| {
                let host = ployz_core::IngressHost::parse(format!("h{n}.example.com")).unwrap();
                let challenge = Challenge {
                    token: "t".repeat(200),
                    key_authorization: "k".repeat(200),
                };
                (host, challenge)
            })
            .collect();
        Public {
            offers: BTreeMap::new(),
            challenges,
        }
    }

    #[test]
    fn a_report_without_hints_keeps_the_bytes_older_releases_read() {
        let machine = ApprovingCluster::new(1).admitting;
        let report = Report {
            member: Member::from(&machine),
            profile: Profile::from(&machine),
            inspection: Inspection::default(),
            certificates: Public::default(),
            domains: None,
        };
        let value = serde_json::to_value(&report).unwrap();
        assert!(value.get("certificates").is_none() && value.get("domains").is_none());
        let with = Report {
            certificates: hints(3),
            domains: Some(BTreeSet::from(["reg.acme.test".to_owned()])),
            ..report
        };
        let read: Report = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(read, with);
    }

    #[test]
    fn own_hints_follow_the_exchange_and_oversized_hints_are_withheld() {
        let (exchange, public) = watch::channel(Public::default());
        let mut live = LiveRuntime::unobserved();
        assert_eq!(live.certificates(), Public::default());
        live.certificates = Some(public);
        exchange.send_replace(hints(4));
        assert_eq!(live.certificates(), hints(4));
        exchange.send_replace(oversized());
        assert_eq!(live.certificates(), Public::default());
    }

    #[tokio::test]
    async fn a_hint_change_wakes_the_owner_report() {
        let (exchange, public) = watch::channel(Public::default());
        let mut live = LiveRuntime::unobserved();
        live.certificates = Some(public);
        live.certificates();
        exchange.send_replace(hints(5));
        tokio::time::timeout(Duration::from_secs(5), live.changed())
            .await
            .expect("a hint change wakes the owner report");
    }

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
            inspection: Inspection::default(),
            certificates: hints(1),
            domains: Some(BTreeSet::from(["reg.acme.test".to_owned()])),
        };
        let change = waypost::Change {
            owner: machine.id.to_string(),
            topic: TOPIC.into(),
            key: KEY.into(),
            version: 1,
            value: serde_json::to_string(&report).unwrap(),
            deleted: false,
        };
        let mut pinned = BTreeMap::from([(change.owner.clone(), (pin, Some(1), Some(change)))]);
        assert_eq!(
            read_profile(&machine, &pinned).map(|p| (p.0, p.1.certificates)),
            Some((report.profile.clone(), hints(1)))
        );
        let row = std::slice::from_ref(&machine);
        let mut known = BTreeMap::new();
        learn_domains(&mut known, row, &pinned);
        let said = BTreeMap::from([(machine.id, report.domains.clone().unwrap())]);
        assert_eq!(known, said);
        let faulty = Report {
            certificates: oversized(),
            domains: None,
            ..report.clone()
        };
        let entry = pinned.get_mut(machine.id.as_str()).unwrap();
        entry.2.as_mut().unwrap().value = serde_json::to_string(&faulty).unwrap();
        assert_eq!(
            read_profile(&machine, &pinned).map(|p| (p.0, p.1.certificates)),
            Some((report.profile, Public::default()))
        );
        // Restarted, it hasn't read its specs yet, and still ran them.
        learn_domains(&mut known, row, &pinned);
        assert_eq!(known, said);
        learn_domains(&mut known, &[], &pinned);
        assert!(known.is_empty());
        pinned.get_mut(machine.id.as_str()).unwrap().1 = None;
        assert_eq!(read_profile(&machine, &pinned), None);
        // Off for now, it still said what its release supports.
        assert!(last_report(&machine, &pinned).is_some());
        pinned.get_mut(machine.id.as_str()).unwrap().1 = Some(2);
        let mut moved = machine.clone();
        moved.subnet = "10.211.5.0/24".parse().unwrap();
        assert_eq!(read_profile(&moved, &pinned), None);
        let entry = pinned.get_mut(machine.id.as_str()).unwrap();
        entry.0 = iroh::EndpointId::from_bytes(&[1; 32]).unwrap();
        assert_eq!(read_profile(&machine, &pinned), None);
        let entry = pinned.get_mut(machine.id.as_str()).unwrap();
        entry.0 = pin;
        entry.2.as_mut().unwrap().deleted = true;
        assert_eq!(read_profile(&machine, &pinned), None);
    }
}
