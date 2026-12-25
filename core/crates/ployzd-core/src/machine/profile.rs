use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use ployz_core::{
    AdvertisedEndpoint, BuildConcurrency, Machine, MachineLabelKey, MachineLabelValue, MachineName,
    MachineRuntime,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    name: MachineName,
    labels: BTreeMap<MachineLabelKey, MachineLabelValue>,
    accepts_builds: bool,
    accepts_services: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    public_ip: Option<IpAddr>,
    advertised_endpoints: Vec<AdvertisedEndpoint>,
    #[serde(deserialize_with = "observed_runtime")]
    runtime: MachineRuntime,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    build_concurrency: Option<BuildConcurrency>,
}

// MachineRuntime defaults this for old rows. A profile must state it, so an omission
// cannot read as a Machine whose daemon was never observed.
fn observed_runtime<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<MachineRuntime, D::Error> {
    #[derive(Deserialize)]
    struct Runtime {
        daemon_version: String,
        #[serde(flatten)]
        hints: MachineRuntime,
    }

    let runtime = Runtime::deserialize(input)?;
    Ok(MachineRuntime {
        daemon_version: runtime.daemon_version,
        ..runtime.hints
    })
}

impl From<&Machine> for Profile {
    fn from(machine: &Machine) -> Self {
        Self {
            name: machine.name.clone(),
            labels: machine.labels.clone(),
            accepts_builds: machine.accepts_builds,
            accepts_services: machine.accepts_services,
            public_ip: machine.public_ip,
            advertised_endpoints: machine.advertised_endpoints.clone(),
            runtime: machine.runtime.clone(),
            build_concurrency: machine.build_concurrency,
        }
    }
}

impl Profile {
    pub(crate) fn capabilities(&self) -> &BTreeSet<String> {
        &self.runtime.capabilities
    }

    /// The ingress role comes from the signed history, never from a profile.
    pub(crate) fn apply(&self, assignment: &Machine, accepts_ingress: bool) -> Machine {
        Machine {
            id: assignment.id,
            subnet: assignment.subnet,
            public_key: assignment.public_key,
            waypost_key: assignment.waypost_key,
            join_approval: assignment.join_approval.clone(),
            name: self.name.clone(),
            labels: self.labels.clone(),
            accepts_builds: self.accepts_builds,
            accepts_services: self.accepts_services,
            accepts_ingress,
            public_ip: self.public_ip,
            advertised_endpoints: self.advertised_endpoints.clone(),
            runtime: self.runtime.clone(),
            build_concurrency: self.build_concurrency,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::test_support::{ApprovingCluster, approved};
    use ployz_core::{ManagementIdentity, WaypostPublicKey};
    use serde_json::{from_value, json, to_value};

    #[test]
    fn observations_round_trip_without_transferring_the_publishers_assignment_or_trust() {
        let assignment = approved(ApprovingCluster::new(1).admitting);
        let mut observed = ApprovingCluster::new(2).admitting;
        observed.subnet = "10.210.2.0/24".parse().unwrap();
        observed.waypost_key = WaypostPublicKey([3; 32]);
        observed.name = MachineName::parse("builder").unwrap();
        observed
            .labels
            .insert("region".parse().unwrap(), "west".parse().unwrap());
        observed.accepts_builds = false;
        observed.accepts_services = false;
        observed.accepts_ingress = false;
        observed.public_ip = Some("192.0.2.2".parse().unwrap());
        observed.advertised_endpoints.clear();
        observed.runtime.daemon_version = "1.0.0".into();
        observed.runtime.management_identity = Some(ManagementIdentity::from_bytes([4; 32]));
        observed.build_concurrency = Some(BuildConcurrency::ONE);
        let observed = approved(observed);

        let wire = to_value(Profile::from(&observed)).unwrap();
        let mut public = to_value(&observed).unwrap();
        for field in [
            "id",
            "subnet",
            "public_key",
            "waypost_key",
            "join_approval",
            "accepts_ingress",
        ] {
            public.as_object_mut().unwrap().remove(field);
        }
        assert_eq!(wire, public);
        let profile: Profile = from_value(wire).unwrap();
        assert_eq!(
            profile.apply(&assignment, true),
            Machine {
                accepts_ingress: true,
                id: assignment.id,
                subnet: assignment.subnet,
                public_key: assignment.public_key,
                waypost_key: assignment.waypost_key,
                join_approval: assignment.join_approval,
                ..observed
            }
        );
    }

    #[test]
    fn missing_fields_cannot_restore_placement_or_automatic_build_capacity() {
        let wire = to_value(Profile::from(&ApprovingCluster::new(1).admitting)).unwrap();
        let decoded: Profile = from_value(wire.clone()).unwrap();
        assert_eq!(to_value(decoded).unwrap(), wire);
        for field in [
            "accepts_services",
            "accepts_builds",
            "build_concurrency",
            "public_ip",
            "labels",
            "name",
            "advertised_endpoints",
            "runtime",
        ] {
            let mut partial = wire.clone();
            partial.as_object_mut().unwrap().remove(field);
            assert!(from_value::<Profile>(partial).is_err(), "{field}");
        }
    }

    #[test]
    fn an_incomplete_runtime_cannot_change_enrollment_standing() {
        let wire = to_value(Profile::from(&ApprovingCluster::new(1).admitting)).unwrap();
        let mut partial = wire;
        partial
            .get_mut("runtime")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("daemon_version");
        assert!(from_value::<Profile>(partial).is_err());
    }

    #[test]
    fn rejects_legacy_rows_and_invalid_observations() {
        let machine = approved(ApprovingCluster::new(1).admitting);
        assert!(from_value::<Profile>(to_value(&machine).unwrap()).is_err());
        let wire = to_value(Profile::from(&machine)).unwrap();
        for (field, invalid) in [
            ("name", json!("bad name")),
            ("labels", json!({"": "west"})),
            ("accepts_builds", json!(1)),
            ("accepts_services", json!(null)),
            ("accepts_ingress", json!(true)),
            ("public_ip", json!("invalid")),
            ("advertised_endpoints", json!(["no-port"])),
            ("build_concurrency", json!(0)),
            ("private_key", json!("unexpected")),
        ] {
            let mut broken = wire.clone();
            broken
                .as_object_mut()
                .unwrap()
                .insert(field.to_owned(), invalid);
            assert!(from_value::<Profile>(broken).is_err(), "{field}");
        }
    }
}
