use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

use ployz_core::{
    EnrollmentSnapshot, IngressDoors, ListMachinesRequest, ListedJoinRecords, ListedProjection,
    Machine, MachineIdentity, MachineList, RttObservation, synthesize_membership,
};

use crate::corrosion::{
    AdminClient, IO_TIMEOUT, MachinesSnapshot, MembershipStates, ReplicatedStore,
};

use super::{Error, LocalMachine, published_network};

impl LocalMachine {
    /// Membership Observation of Machines visible from this participating Machine, from
    /// `viewed`, the daemon's shared Machines view, or from the store before the view's
    /// first read.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NotParticipating`] when this Machine is not
    /// participating, [`Error::ClusterStoreUnavailable`] when the Cluster
    /// store is missing, [`Error::ClusterNetworkUnpublished`] before the
    /// founder publishes the Cluster network, [`Error::ClusterStoreEmpty`] when
    /// this joined Machine's store never held another Machine, and [`Error::Cluster`] when
    /// replicated I/O fails.
    pub async fn list_machines(
        &self,
        viewed: MachinesSnapshot,
        request: ListMachinesRequest,
    ) -> Result<MachineList, Error> {
        let local = self.record();
        local.require_participating()?;
        let replicated = self.replicated()?;
        let network = published_network(&local, replicated).await?;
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
        let observed: Cow<'_, [Machine]> = match &viewed {
            Some(viewed) => Cow::Borrowed(&viewed.observations),
            None => Cow::Owned(replicated.machines().await?.observations),
        };
        if request.projection == Some(ListedProjection::Allocation) {
            return Ok(MachineList {
                enrollment: Some(EnrollmentSnapshot {
                    network,
                    machines: observed
                        .iter()
                        .map(Machine::without_join_approval)
                        .collect(),
                    target_versions: BTreeMap::new(),
                    doors: None,
                }),
                machines: Vec::new(),
            });
        }
        let states = self.membership_states().await?;
        let overlay = |machines| {
            let mut rows = synthesize_membership(machines, &local.id(), &states);
            for row in &mut rows {
                row.selected_endpoint = local.selected_endpoints.get(&row.machine.id).copied();
            }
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
                machines: overlay(slim()),
            });
        }
        match request.enrollment {
            ListedJoinRecords::Omitted => Ok(MachineList {
                enrollment: None,
                machines: overlay(slim()),
            }),
            ListedJoinRecords::Included => {
                let machines = observed.into_owned();
                Ok(MachineList {
                    enrollment: Some(EnrollmentSnapshot {
                        network,
                        machines: machines.clone(),
                        target_versions: replicated.version().await?,
                        doors: doors_if_readable(replicated).await,
                    }),
                    machines: overlay(machines),
                })
            }
        }
    }

    pub(crate) async fn membership_states(&self) -> Result<MembershipStates, Error> {
        let cluster = self
            .cluster
            .as_ref()
            .ok_or(Error::ClusterStoreUnavailable)?;
        Ok(cluster.admin.membership(IO_TIMEOUT).await?)
    }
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

pub(super) async fn machine_rtts(
    admin: &AdminClient,
    replicated: &ReplicatedStore,
) -> Result<Vec<RttObservation>, crate::corrosion::Error> {
    let machines = replicated.machines().await?.observations;
    let identities = unique_identities(machines.into_iter().map(|machine| {
        (
            IpAddr::V6(machine.management_address().0),
            MachineIdentity {
                id: machine.id,
                name: machine.name,
            },
        )
    }));
    Ok(admin
        .member_rtts()
        .await?
        .into_iter()
        .map(|mut observation| {
            observation.machine = identities.get(&observation.address.ip()).cloned();
            observation
        })
        .collect())
}

fn unique_identities<T>(entries: impl IntoIterator<Item = (IpAddr, T)>) -> BTreeMap<IpAddr, T> {
    let mut identities = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    for (address, identity) in entries {
        if identities.insert(address, identity).is_some() {
            ambiguous.insert(address);
        }
    }
    identities.retain(|address, _| !ambiguous.contains(address));
    identities
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::{MachineId, MachineName};

    #[test]
    fn duplicate_management_addresses_have_no_identity_winner() {
        let duplicate = "192.0.2.1".parse().unwrap();
        let unique = "192.0.2.2".parse().unwrap();
        let identity = |seed: char| MachineIdentity {
            id: MachineId::parse(seed.to_string().repeat(32)).unwrap(),
            name: MachineName::parse(seed.to_string()).unwrap(),
        };
        let identities = unique_identities([
            (duplicate, identity('1')),
            (duplicate, identity('2')),
            (unique, identity('3')),
        ]);

        assert!(!identities.contains_key(&duplicate));
        assert_eq!(identities.get(&unique), Some(&identity('3')));
    }
}
