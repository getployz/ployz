//! Active assignments enriched with profiles, reachability and selected endpoints.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{
    EnrollmentSnapshot, IngressDoors, ListMachinesRequest, ListedJoinRecords, ListedProjection,
    Machine, MachineId, MachineList, MachineObservation, SelectedEndpoint, synthesize_membership,
};

use crate::corrosion::{IO_TIMEOUT, MachinesSnapshot, MembershipStates, ReplicatedStore};

use super::{Error, LocalMachine};

impl LocalMachine {
    /// Entry-local membership from the admin socket.
    ///
    /// Returns `None` when the admin socket cannot be read, so runtime changes keep
    /// the replicated rows.
    pub(crate) async fn runtime_telemetry(&self) -> Option<RuntimeTelemetry> {
        let cluster = self.cluster.as_ref()?;
        let states = cluster.admin.membership(IO_TIMEOUT).await.ok()?;
        Some(RuntimeTelemetry {
            states,
            ..RuntimeTelemetry::default()
        })
    }

    /// Membership Observation of Machines visible from this participating Machine, from
    /// `viewed`, the daemon's shared Machines view, or from the store before the view's
    /// first read.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotParticipating`] when this Machine is not
    /// participating, [`Error::ClusterStoreUnavailable`] when the Cluster
    /// store is missing, and [`Error::ClusterNetworkPending`] until the
    /// Cluster network is installed.
    pub async fn list_machines(
        &self,
        viewed: MachinesSnapshot,
        request: ListMachinesRequest,
    ) -> Result<MachineList, Error> {
        let local = self.record();
        local.require_participating()?;
        let replicated = self.replicated()?;
        let network = local.roster_network().ok_or(Error::ClusterNetworkPending)?;
        if request.projection == Some(ListedProjection::Versions) {
            return Ok(MachineList {
                enrollment: Some(EnrollmentSnapshot {
                    network,
                    machines: Vec::new(),
                    target_versions: replicated.version().await?,
                    doors: None,
                }),
                machines: Vec::new(),
            });
        }
        let latest;
        let profiles = if let Some(view) = &viewed {
            view.as_ref()
        } else {
            latest = crate::corrosion::ViewedMachines::new(replicated.machines().await?);
            &latest
        };
        let local = self.record();
        if local.assignments().is_empty() {
            return Err(Error::DirectoryUnavailable);
        }
        let view = crate::corrosion::project_machines(&local, Some(profiles));
        let observed = &view.observations;
        if request.projection == Some(ListedProjection::Allocation) {
            return Ok(MachineList {
                enrollment: Some(EnrollmentSnapshot {
                    network,
                    machines: enrollment_machines(local.assignments(), &view)
                        .map(Machine::without_join_approval)
                        .collect(),
                    target_versions: BTreeMap::new(),
                    doors: None,
                }),
                machines: Vec::new(),
            });
        }
        let states = self.runtime_telemetry().await.unwrap_or_default().states;
        let entry_id = local.id();
        let telemetry = RuntimeTelemetry {
            states,
            selected_endpoints: local.selected_endpoints.clone(),
        };
        let observe = |machines| {
            let mut rows = telemetry.overlay(machines, &entry_id);
            rows.extend(crate::corrosion::disputed_holders(&local));
            rows
        };
        let slim = || {
            observed
                .iter()
                .map(Machine::without_join_approval)
                .collect()
        };
        if request.projection == Some(ListedProjection::Doors) {
            return Ok(MachineList {
                enrollment: Some(EnrollmentSnapshot {
                    network,
                    machines: Vec::new(),
                    target_versions: BTreeMap::new(),
                    doors: doors_if_readable(replicated).await,
                }),
                machines: observe(slim()),
            });
        }
        match request.enrollment {
            ListedJoinRecords::Omitted => Ok(MachineList {
                enrollment: None,
                machines: observe(slim()),
            }),
            ListedJoinRecords::Included => Ok(MachineList {
                enrollment: Some(EnrollmentSnapshot {
                    network,
                    machines: enrollment_machines(local.assignments(), &view)
                        .cloned()
                        .collect(),
                    target_versions: replicated.version().await?,
                    doors: doors_if_readable(replicated).await,
                }),
                machines: observe(view.observations),
            }),
        }
    }
}

// Until a profile arrives the listing disables placement. Enrollment still needs
// the signed allocation's policy to recognize a retry of the original request.
fn enrollment_machines<'a>(
    assignments: &'a [Machine],
    view: &'a crate::corrosion::ReplicatedObservations<Machine, MachineId>,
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

async fn doors_if_readable(replicated: &ReplicatedStore) -> Option<IngressDoors> {
    match replicated.cluster_doors().await {
        Ok(declared) => declared.followed(),
        Err(error) => {
            tracing::warn!(
                error = %ployz_core::error_chain::inline(&error),
                "could not read the Cluster's declared Doors; listing without them"
            );
            None
        }
    }
}

/// Entry-local admin membership and selected endpoints.
///
/// Projected onto the current replicated Machine snapshot at assemble time.
/// Missing telemetry is not a delete of the replicated Machine.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RuntimeTelemetry {
    pub states: MembershipStates,
    pub selected_endpoints: BTreeMap<MachineId, SelectedEndpoint>,
}

impl RuntimeTelemetry {
    /// Membership and selected endpoints for the current replicated Machines.
    pub(crate) fn overlay(
        &self,
        machines: Vec<Machine>,
        entry_id: &MachineId,
    ) -> Vec<MachineObservation> {
        let mut observations = synthesize_membership(machines, entry_id, &self.states);
        for observation in &mut observations {
            observation.selected_endpoint = self
                .selected_endpoints
                .get(&observation.machine.id)
                .copied();
        }
        observations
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
        let view = crate::corrosion::project_machines(&record, None);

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
            states: BTreeMap::from([(peer.management_address(), MembershipEvidence::Suspect)]),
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
    fn overlay_reads_a_peer_missing_from_admin_as_unknown() {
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
