//! Active assignments enriched with profiles, reachability and selected endpoints.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use ployz_core::{
    EnrollmentSnapshot, ListMachinesRequest, ListedJoinRecords, ListedProjection, Machine,
    MachineId, MachineList, MachineObservation, MembershipEvidence, MembershipObservation,
    SelectedEndpoint, authority::Member,
};

use crate::owners::{MachinesSnapshot, ViewedMachines};

use super::{Error, LocalMachine};

impl LocalMachine {
    pub(crate) async fn runtime_telemetry(&self) -> Option<RuntimeTelemetry> {
        let local = self.record();
        if local.assignments().is_empty() {
            return None;
        }
        let probes = local
            .assignments()
            .iter()
            .filter(|row| row.id != local.id())
            .map(|row| async move {
                let answers = crate::mesh_peer::answers(
                    row.management_address(),
                    std::time::Duration::from_secs(2),
                )
                .await;
                (row, answers)
            });
        let replies = futures_util::future::join_all(probes).await;
        let current = self.record();
        if current.assignments().is_empty() {
            return None;
        }
        let states = replies
            .into_iter()
            .filter(|(_, answered)| *answered)
            .map(|(row, _)| (Member::from(row), MembershipEvidence::Up))
            .collect();
        Some(RuntimeTelemetry {
            states,
            selected_endpoints: current.selected_endpoints.clone(),
        })
    }

    /// # Errors
    /// Requires active local membership and an installed Cluster network.
    pub async fn list_machines(
        &self,
        viewed: MachinesSnapshot,
        request: ListMachinesRequest,
    ) -> Result<MachineList, Error> {
        self.record().require_participating()?;
        let telemetry = match request.projection {
            Some(ListedProjection::Versions | ListedProjection::Allocation) => None,
            _ => self.runtime_telemetry().await,
        };
        let local = self.record();
        local.require_participating()?;
        if local.assignments().is_empty() {
            return Err(Error::Unavailable("No active Server assignment"));
        }
        let latest = match &self.machines {
            Some(machines) => machines.current(),
            None => viewed,
        };
        let view = ViewedMachines::reproject(&local, latest.as_deref());
        let mut snapshot = EnrollmentSnapshot {
            network: local.roster_network().ok_or(Error::ClusterNetworkPending)?,
            machines: Vec::new(),
            target_versions: BTreeMap::new(),
            doors: None,
        };
        if let Some(projection @ (ListedProjection::Allocation | ListedProjection::Versions)) =
            request.projection
        {
            if projection == ListedProjection::Allocation {
                snapshot.machines = enrollment_machines(local.assignments(), &view)
                    .map(Machine::without_join_approval)
                    .collect();
            }
            return Ok(MachineList {
                enrollment: Some(snapshot),
                machines: Vec::new(),
            });
        }
        let include =
            request.projection.is_none() && request.enrollment == ListedJoinRecords::Included;
        let rows = if include {
            snapshot.machines = enrollment_machines(local.assignments(), &view)
                .cloned()
                .collect();
            view.observations
        } else {
            view.observations
                .iter()
                .map(Machine::without_join_approval)
                .collect()
        };
        let mut machines = telemetry.unwrap_or_default().overlay(rows, &local.id());
        machines.extend(view.conflicts);
        Ok(MachineList {
            enrollment: (include || request.projection == Some(ListedProjection::Doors))
                .then_some(snapshot),
            machines,
        })
    }
}

// Until a profile arrives the listing disables placement. Enrollment still needs
// the signed allocation's policy to recognize a retry of the original request.
fn enrollment_machines<'a>(
    assignments: &'a [Machine],
    view: &'a ViewedMachines,
) -> impl Iterator<Item = &'a Machine> {
    let missing = view.incomplete_ids.iter().collect::<BTreeSet<_>>();
    view.observations.iter().map(move |row| {
        if row.join_approval.is_some() && missing.contains(&row.id) {
            assignments
                .binary_search_by_key(&row.id, |a| a.id)
                .ok()
                .and_then(|index| assignments.get(index))
                .unwrap_or(row)
        } else {
            row
        }
    })
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RuntimeTelemetry {
    pub states: HashMap<Member, MembershipEvidence>,
    pub selected_endpoints: BTreeMap<MachineId, SelectedEndpoint>,
}

impl RuntimeTelemetry {
    pub(crate) fn overlay(
        &self,
        machines: Vec<Machine>,
        entry_id: &MachineId,
    ) -> Vec<MachineObservation> {
        machines
            .into_iter()
            .map(|machine| {
                let (membership, evidence) = if machine.id == *entry_id {
                    (MembershipObservation::Up, None)
                } else if let Some(state) = self.states.get(&Member::from(&machine)) {
                    (state.membership(), Some(state.clone()))
                } else {
                    (MembershipObservation::Unknown, None)
                };
                MachineObservation {
                    selected_endpoint: self.selected_endpoints.get(&machine.id).copied(),
                    membership_evidence: evidence,
                    ..MachineObservation::new(machine, membership)
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use ployz_core::{
        AdvertisedEndpoint, Machine, MachineId, MachineName, MachineRuntime, MembershipEvidence,
        MembershipObservation, SelectedEndpoint, WireGuardPublicKey,
    };

    const ENTRY_ID: &str = "0123456789abcdef0123456789abcdef";
    const PEER_ID: &str = "fedcba9876543210fedcba9876543210";

    #[test]
    fn enrollment_keeps_the_approved_policy_before_the_joiners_profile_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::machine::test_support::founder(dir.path(), "edge");
        let mut record = store.record().clone();
        let peer = crate::machine::test_support::approved(machine("peer", PEER_ID, 2));
        record.set_assignments_for_test(vec![peer.clone(), record.machine().unwrap().clone()]);
        let view = ViewedMachines::from_assignments(&record);

        let observed = view
            .observations
            .iter()
            .find(|row| row.id == peer.id)
            .unwrap();
        assert!(!observed.accepts_services);
        let retry = enrollment_machines(record.assignments(), &view).find(|row| row.id == peer.id);
        assert_eq!(retry, Some(&peer));
    }

    #[test]
    fn overlay_marks_entry_up_and_preserves_peer_membership() {
        let entry = machine("edge", ENTRY_ID, 1);
        let peer = machine("peer", PEER_ID, 2);
        let endpoint = SelectedEndpoint("203.0.113.10:51820".parse().unwrap());
        let observations = RuntimeTelemetry {
            states: HashMap::from([(Member::from(&peer), MembershipEvidence::Suspect)]),
            selected_endpoints: BTreeMap::from([(entry.id, endpoint)]),
        }
        .overlay(vec![entry.clone(), peer], &entry.id);

        let [entry_row, peer_row] = observations.as_slice() else {
            panic!("expected entry and peer observations");
        };
        assert_eq!(entry_row.membership, MembershipObservation::Up);
        assert_eq!(entry_row.selected_endpoint, Some(endpoint));
        assert_eq!(peer_row.membership, MembershipObservation::Suspect);
    }

    #[test]
    fn overlay_reads_a_peer_without_a_reply_as_unknown() {
        let entry = machine("edge", ENTRY_ID, 1);
        let peer = machine("peer", PEER_ID, 2);
        let observations =
            RuntimeTelemetry::default().overlay(vec![entry.clone(), peer], &entry.id);

        let [entry_row, peer_row] = observations.as_slice() else {
            panic!("expected entry and peer observations");
        };
        assert_eq!(entry_row.membership, MembershipObservation::Up);
        assert_eq!(peer_row.membership, MembershipObservation::Unknown);
        assert_eq!(peer_row.rtt, None);
    }

    #[test]
    fn an_answer_does_not_follow_a_replaced_peer_at_the_same_address() {
        let entry = machine("edge", ENTRY_ID, 1);
        let mut peer = machine("peer", PEER_ID, 2);
        let telemetry = RuntimeTelemetry {
            states: HashMap::from([(Member::from(&peer), MembershipEvidence::Up)]),
            ..Default::default()
        };
        peer.waypost_key = ployz_core::WaypostPublicKey([9; 32]);
        let rows = telemetry.overlay(vec![peer], &entry.id);
        assert_eq!(
            rows.first().unwrap().membership,
            MembershipObservation::Unknown
        );
    }

    fn machine(name: &str, id: &str, seed: u8) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse(id).unwrap(),
            name: MachineName::parse(name).unwrap(),
            subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
            public_key: WireGuardPublicKey([seed; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: vec![AdvertisedEndpoint(
                format!("203.0.113.{seed}:51820").parse().unwrap(),
            )],
            runtime: MachineRuntime::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }
}
