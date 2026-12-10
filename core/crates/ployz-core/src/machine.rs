//! A Machine's advertised record and what reads it whole: placement, selectors,
//! membership and updates.

use crate::AdvertisedEndpoint;
use crate::BuildConcurrency;
use crate::BuildConcurrencyUpdate;
use crate::FanoutSelector;
use crate::InitialMachinePolicy;
use crate::MachineId;
use crate::MachineLabelKey;
use crate::MachineLabelValue;
use crate::MachineName;
use crate::MachineRuntime;
use crate::MachineSelectorError;
use crate::MachineStorageObservation;
use crate::MachineSubnet;
use crate::MachineTarget;
use crate::MachineUpdate;
use crate::MachineUpdateError;
use crate::ManagementAddress;
use crate::MembershipEvidence;
use crate::MembershipObservation;
use crate::PathObservation;
use crate::Placement;
use crate::PublicIpUpdate;
use crate::RowStanding;
use crate::RttStatistics;
use crate::SealingPublicKey;
use crate::SelectedEndpoint;
use crate::WireGuardObservation;
use crate::WireGuardPublicKey;
use crate::authority::join::JoinAllocation;
use crate::management_address;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::NameMatches;

pub(crate) fn resolve_machine_text<'a>(
    text: &str,
    visible: impl IntoIterator<Item = &'a Machine>,
) -> NameMatches<&'a Machine> {
    let mut exact_id = None;
    let mut names = Vec::new();
    for machine in visible {
        if machine.id.as_str() == text {
            exact_id = Some(machine);
        }
        if machine.name.as_str() == text {
            names.push(machine);
        }
    }
    exact_id.map_or_else(|| NameMatches::from_matches(names), NameMatches::One)
}

/// One Machine's durable advertised record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Machine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub join_approval: Option<crate::authority::Signed<crate::authority::JoinApproval>>,
    /// Operator classifications used by placement constraints.
    pub labels: BTreeMap<MachineLabelKey, MachineLabelValue>,
    /// Whether to admit new Builds; revocation preserves existing work.
    pub accepts_builds: bool,
    /// Whether to admit new application Services; revocation preserves existing work.
    pub accepts_services: bool,
    /// Whether to admit the trusted Ingress Proxy; revocation preserves existing work.
    pub accepts_ingress: bool,
    pub id: MachineId,
    pub name: MachineName,
    pub subnet: MachineSubnet,
    pub public_key: WireGuardPublicKey,
    #[serde(default)]
    pub public_ip: Option<IpAddr>,
    #[serde(default)]
    pub advertised_endpoints: Vec<AdvertisedEndpoint>,
    #[serde(default)]
    pub runtime: MachineRuntime,
    /// Builds this Machine runs at once; absent means automatic.
    #[serde(default)]
    pub build_concurrency: Option<BuildConcurrency>,
}

impl Machine {
    #[must_use]
    pub fn without_join_approval(&self) -> Self {
        let Self {
            join_approval: _,
            labels,
            accepts_builds,
            accepts_services,
            accepts_ingress,
            id,
            name,
            subnet,
            public_key,
            public_ip,
            advertised_endpoints,
            runtime,
            build_concurrency,
        } = self;
        Self {
            join_approval: None,
            labels: labels.clone(),
            accepts_builds: *accepts_builds,
            accepts_services: *accepts_services,
            accepts_ingress: *accepts_ingress,
            id: *id,
            name: name.clone(),
            subnet: *subnet,
            public_key: *public_key,
            public_ip: *public_ip,
            advertised_endpoints: advertised_endpoints.clone(),
            runtime: runtime.clone(),
            build_concurrency: *build_concurrency,
        }
    }

    /// The set build concurrency, or the automatic value from this record.
    #[must_use]
    pub fn effective_build_concurrency(&self) -> BuildConcurrency {
        self.build_concurrency.unwrap_or_else(|| {
            BuildConcurrency::automatic(self.accepts_services, self.runtime.memory_total_bytes)
        })
    }

    /// When the join that admitted this Machine was approved, as its record keeps it. None for
    /// the founder and for a Machine that joined before approvals were kept. An observation: the
    /// signature is not checked here.
    #[must_use]
    pub fn joined_at(&self) -> Option<crate::canonical::Timestamp> {
        let approval = self.join_approval.as_ref()?.open().ok()?;
        Some(approval.issued_at)
    }

    /// Management-plane address derived solely from this Machine's public key.
    #[must_use]
    pub fn management_address(&self) -> ManagementAddress {
        management_address(self.public_key)
    }

    /// Where this copy of the row stands, read from its daemon version and its leaving
    /// mark alone. The leaving mark wins over the version.
    #[must_use]
    pub fn standing(&self) -> RowStanding {
        let versioned = !self.runtime.daemon_version.is_empty();
        if self.runtime.leaving {
            RowStanding::Leaving { versioned }
        } else if versioned {
            RowStanding::Versioned
        } else {
            RowStanding::Registered
        }
    }

    /// Whether this Machine takes part in the ingress, door and access sets: its row is
    /// not marked leaving. Placement of a Service Container keeps its own rule for a
    /// departing Machine.
    #[must_use]
    pub fn takes_part(&self) -> bool {
        match self.standing() {
            RowStanding::Registered | RowStanding::Versioned => true,
            RowStanding::Leaving { .. } => false,
        }
    }

    /// The Cluster's Sealing public key when this Machine's row says it holds it.
    #[must_use]
    pub const fn held_sealing_key(&self) -> Option<SealingPublicKey> {
        match self.runtime.sealing {
            Some(sealing) => sealing.held_key(),
            None => None,
        }
    }
}

/// The Cluster's Sealing public key as the first of `machines` that holds one claims it.
/// A seal trusts it only through a check of the key's own source.
#[must_use]
pub fn cluster_sealing_key<'a>(
    machines: impl IntoIterator<Item = &'a Machine>,
) -> Option<SealingPublicKey> {
    machines.into_iter().find_map(Machine::held_sealing_key)
}

/// Apply one complete edit without modifying the source Machine.
///
/// # Errors
/// Rejects a Name used by another visible Machine or an empty endpoint replacement.
pub fn apply_machine_update(
    machine: &Machine,
    visible: &[Machine],
    update: MachineUpdate,
) -> Result<Machine, MachineUpdateError> {
    if update.name.as_ref().is_some_and(|name| {
        name != &machine.name
            && visible
                .iter()
                .any(|other| other.id != machine.id && &other.name == name)
    }) {
        return Err(MachineUpdateError::DuplicateName);
    }
    if update
        .advertised_endpoints
        .as_ref()
        .is_some_and(Vec::is_empty)
    {
        return Err(MachineUpdateError::MissingEndpoints);
    }

    let mut updated = machine.clone();
    for (key, value) in update.label_changes {
        if let Some(value) = value {
            updated.labels.insert(key, value);
        } else {
            updated.labels.remove(&key);
        }
    }
    if let Some(accepts) = update.accepts_builds {
        updated.accepts_builds = accepts;
    }
    if let Some(accepts) = update.accepts_services {
        updated.accepts_services = accepts;
    }
    if let Some(accepts) = update.accepts_ingress {
        updated.accepts_ingress = accepts;
    }
    if let Some(name) = update.name {
        updated.name = name;
    }
    match update.public_ip {
        PublicIpUpdate::Keep => {}
        PublicIpUpdate::Remove => updated.public_ip = None,
        PublicIpUpdate::Set(address) => updated.public_ip = Some(address),
    }
    if let Some(endpoints) = update.advertised_endpoints {
        updated.advertised_endpoints = endpoints;
    }
    match update.build_concurrency {
        BuildConcurrencyUpdate::Keep => {}
        BuildConcurrencyUpdate::Automatic => updated.build_concurrency = None,
        BuildConcurrencyUpdate::Set(concurrency) => {
            updated.build_concurrency = Some(concurrency);
        }
    }
    Ok(updated)
}

/// An observer-relative view layered over a Machine's advertised record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineObservation {
    pub machine: Machine,
    pub membership: MembershipObservation,
    /// Raw admin evidence, absent for synthetic membership and older responders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub membership_evidence: Option<MembershipEvidence>,
    /// Current storage evidence, absent when this observer could not obtain it.
    #[serde(default)]
    pub storage: Option<MachineStorageObservation>,
    #[serde(default)]
    pub selected_endpoint: Option<SelectedEndpoint>,
    /// Entry-local RTT. `ListMachines` omits it; Runtime Watch may include it.
    #[serde(default)]
    pub rtt: Option<RttStatistics>,
    /// The entry's mesh path to this Machine. Absent from the entry's own row, before the
    /// entry has probed the path, and from daemons before 0.3.7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub path: Option<PathObservation>,
    /// The entry's WireGuard view of this Machine. Absent from the entry's own row, while
    /// the entry can't yet tell, and from daemons before 0.4.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub wireguard: Option<WireGuardObservation>,
}

impl MachineObservation {
    /// Whether this Machine answers but its published storage reading says it can't tell
    /// what storage it has, as when its storage pool didn't come back after a reboot.
    #[must_use]
    pub fn storage_pool_missing(&self) -> bool {
        self.invites_rpc()
            && self
                .machine
                .runtime
                .storage
                .is_some_and(|reading| reading.storage.is_none())
    }

    /// Recognized responding peers invite RPC; unrecognized admin values never do.
    #[must_use]
    pub fn invites_rpc(&self) -> bool {
        self.membership_evidence.as_ref().map_or_else(
            || self.membership.invites_rpc(),
            MembershipEvidence::invites_rpc,
        )
    }

    /// Whether a command that sets something on every Server may ask this one: it
    /// responds, and its row is not marked leaving. A role or a capability narrows the set
    /// further, where the command has one.
    #[must_use]
    pub fn can_be_asked(&self) -> bool {
        self.invites_rpc() && self.machine.takes_part()
    }

    /// An Unarrived Machine: omitted, never recorded by this observer's admin, and with
    /// no daemon version in its row. Cloud's Register writes an empty runtime, and a
    /// daemon publishes its own row, version included, only once it participates, so
    /// this observer has no sign the Machine ever participated or held a Service
    /// Container. A row its own daemon marked leaving while the row named no version is
    /// still Unarrived: the mark shows that daemon ran, not that it participated.
    #[must_use]
    pub fn unarrived(&self) -> bool {
        !self.invites_rpc()
            && self.membership_evidence.is_none()
            && matches!(
                self.machine.standing(),
                RowStanding::Registered | RowStanding::Leaving { versioned: false }
            )
    }

    /// Start an observer-relative Machine view with optional observations absent.
    #[must_use]
    pub fn new(machine: Machine, membership: MembershipObservation) -> Self {
        Self {
            machine,
            membership,
            membership_evidence: None,
            storage: None,
            selected_endpoint: None,
            rtt: None,
            path: None,
            wireguard: None,
        }
    }
}

/// Match a Machine by exact ID or observer-relative Name. `all` is identity text.
#[must_use]
pub fn machine_matches_target(machine: &Machine, target: &MachineTarget) -> bool {
    machine.id.as_str() == target.as_str() || machine.name.as_str() == target.as_str()
}

/// Empty Placement is every Machine; otherwise every constraint must match.
#[must_use]
pub fn machine_matches_placement(machine: &Machine, placement: &Placement) -> bool {
    placement
        .constraints
        .iter()
        .all(|constraint| constraint.matches(machine))
}

/// Resolve fan-out selection to visible Machines. `*` selects every visible Machine;
/// other text is a Machine Target.
///
/// # Errors
///
/// Returns [`MachineSelectorError::NoTargets`] when `selectors` is empty,
/// [`MachineSelectorError::NotFound`] when a Machine Target matches nothing,
/// [`MachineSelectorError::Ambiguous`] when a name matches more than one Machine,
/// or [`MachineSelectorError::NoVisibleMachines`] when `*` matches no Machines.
pub fn resolve_machine_selectors(
    visible: &[Machine],
    selectors: &[FanoutSelector],
) -> Result<Vec<Machine>, MachineSelectorError> {
    if selectors.is_empty() {
        return Err(MachineSelectorError::NoTargets);
    }
    let mut targets = Vec::new();
    let mut seen = BTreeSet::new();
    let mut missing = Vec::new();
    for selector in selectors {
        match selector {
            FanoutSelector::All => {
                for machine in visible {
                    if seen.insert(machine.id) {
                        targets.push(machine.clone());
                    }
                }
            }
            FanoutSelector::One(target) => match target.resolve(visible) {
                NameMatches::One(machine) if seen.insert(machine.id) => {
                    targets.push(machine.clone());
                }
                NameMatches::One(_) => {}
                NameMatches::None => missing.push(target.clone()),
                matches @ NameMatches::Ambiguous { .. } => {
                    return Err(MachineSelectorError::Ambiguous {
                        selector: target.clone(),
                        matches: matches.iter().map(|machine| machine.id).collect(),
                    });
                }
            },
        }
    }
    if !missing.is_empty() {
        Err(MachineSelectorError::NotFound(missing))
    } else if targets.is_empty() {
        Err(MachineSelectorError::NoVisibleMachines)
    } else {
        Ok(targets)
    }
}

/// Membership Observation of advertised Machines from the responder's admin view.
///
/// The responder is Up. A peer absent from `states` is Unknown. Selected endpoint
/// and RTT start empty so the caller can overlay live values.
#[must_use]
pub fn synthesize_membership(
    machines: Vec<Machine>,
    responder_id: &MachineId,
    states: &BTreeMap<ManagementAddress, MembershipEvidence>,
) -> Vec<MachineObservation> {
    machines
        .into_iter()
        .map(|machine| {
            let evidence = (&machine.id != responder_id)
                .then(|| states.get(&machine.management_address()).cloned())
                .flatten();
            let membership = if &machine.id == responder_id {
                MembershipObservation::Up
            } else {
                evidence.as_ref().map_or(
                    MembershipObservation::Unknown,
                    MembershipEvidence::membership,
                )
            };
            MachineObservation {
                membership_evidence: evidence,
                ..MachineObservation::new(machine, membership)
            }
        })
        .collect()
}

impl From<&Machine> for JoinAllocation {
    fn from(machine: &Machine) -> Self {
        Self {
            id: machine.id,
            name: machine.name.clone(),
            subnet: machine.subnet,
            public_key: machine.public_key,
            public_ip: machine.public_ip,
            advertised_endpoints: machine.advertised_endpoints.clone(),
            policy: InitialMachinePolicy {
                labels: machine.labels.clone(),
                accepts_builds: machine.accepts_builds,
                accepts_services: machine.accepts_services,
                accepts_ingress: machine.accepts_ingress,
            },
        }
    }
}

impl crate::MachineFacts for Machine {
    fn id(&self) -> &crate::MachineId {
        &self.id
    }

    fn name(&self) -> &crate::MachineName {
        &self.name
    }

    fn labels(&self) -> &BTreeMap<crate::MachineLabelKey, crate::MachineLabelValue> {
        &self.labels
    }
}

impl From<&Machine> for crate::authority::Member {
    fn from(machine: &Machine) -> Self {
        Self {
            id: machine.id,
            public_key: machine.public_key,
            subnet: machine.subnet,
        }
    }
}

impl Machine {
    /// Whether this row carries a join approval, signed by one of `trusted` for this
    /// Cluster, naming exactly this Machine's identity, key and subnet.
    #[must_use]
    pub fn admitted_by(
        &self,
        trusted: &crate::authority::TrustedKeys,
        cluster: Option<crate::SealingPublicKey>,
    ) -> bool {
        crate::authority::join::admits_row(
            &crate::authority::Member::from(self),
            self.join_approval.as_ref(),
            trusted,
            cluster,
        )
    }
}

impl From<&Machine> for crate::InitialMachinePolicy {
    fn from(machine: &Machine) -> Self {
        Self {
            labels: machine.labels.clone(),
            accepts_builds: machine.accepts_builds,
            accepts_services: machine.accepts_services,
            accepts_ingress: machine.accepts_ingress,
        }
    }
}

#[cfg(test)]
mod placement_tests {
    use crate::{
        MachineId, MachineName, MachineSubnet, Placement, Sealing, SealingPublicKey,
        WireGuardPublicKey,
    };

    use super::{
        BuildConcurrency, BuildConcurrencyUpdate, Machine, MachineObservation, MachineUpdate,
        MembershipEvidence, MembershipObservation, RowStanding, cluster_sealing_key,
        machine_matches_placement,
    };

    fn machine(hex: char, name: &str) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse(hex.to_string().repeat(32)).unwrap(),
            name: MachineName::parse(name).unwrap(),
            subnet: MachineSubnet::parse("10.210.0.0/24").unwrap(),
            public_key: WireGuardPublicKey([hex as u8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    #[test]
    fn automatic_build_concurrency_follows_services_role_and_ram() {
        const GB: u64 = 1_000_000_000;
        let automatic =
            |services, memory| usize::from(BuildConcurrency::automatic(services, memory));
        assert_eq!(automatic(true, Some(64 * GB)), 1);
        assert_eq!(automatic(false, None), 1);
        assert_eq!(automatic(false, Some(2 * GB)), 1);
        assert_eq!(automatic(false, Some(8 * GB + 1)), 2);
        assert_eq!(automatic(false, Some(12 * GB)), 3);
        assert_eq!(automatic(false, Some(64 * GB)), 4);
        assert!(BuildConcurrency::parse("0").is_err());
        assert!(BuildConcurrency::parse("256").is_err());
        assert_eq!(usize::from(BuildConcurrency::parse("8").unwrap()), 8);
    }

    #[test]
    fn older_records_decode_as_automatic_and_updates_keep_clear_or_set() {
        let mut machine = machine('a', "builder");
        machine.accepts_services = false;
        machine.runtime.memory_total_bytes = Some(16_500_000_000);
        let mut wire = serde_json::to_value(&machine).unwrap();
        let object = wire.as_object_mut().unwrap();
        object.remove("build_concurrency");
        object
            .get_mut("runtime")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .remove("memory_total_bytes");
        let older: Machine = serde_json::from_value(wire).unwrap();
        assert_eq!(older.build_concurrency, None);
        assert_eq!(older.runtime.memory_total_bytes, None);
        assert_eq!(usize::from(machine.effective_build_concurrency()), 4);

        let two = BuildConcurrency::parse("2").unwrap();
        let update = |machine: &Machine, build_concurrency| {
            super::apply_machine_update(
                machine,
                &[],
                MachineUpdate {
                    build_concurrency,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        assert!(
            !MachineUpdate {
                build_concurrency: BuildConcurrencyUpdate::Automatic,
                ..Default::default()
            }
            .is_empty()
        );
        let set = update(&machine, BuildConcurrencyUpdate::Set(two));
        assert_eq!(set.effective_build_concurrency(), two);
        assert_eq!(update(&set, BuildConcurrencyUpdate::Keep), set);
        let cleared = update(&set, BuildConcurrencyUpdate::Automatic);
        assert_eq!(cleared.build_concurrency, None);
        assert_eq!(usize::from(cleared.effective_build_concurrency()), 4);
    }

    #[test]
    fn only_an_omitted_row_with_no_sign_of_running_is_unarrived() {
        let registered =
            MachineObservation::new(machine('a', "claimed"), MembershipObservation::Down);
        assert!(registered.unarrived());

        let mut recorded = registered.clone();
        recorded.membership_evidence = Some(MembershipEvidence::Down);
        assert!(!recorded.unarrived(), "the admin recorded it, even as Down");

        let mut versioned = registered.clone();
        versioned.machine.runtime.daemon_version = "0.3.0".into();
        assert!(!versioned.unarrived(), "its row names a daemon version");

        let mut leaving = registered.clone();
        leaving.machine.runtime.leaving = true;
        assert!(
            leaving.unarrived(),
            "its row is marked leaving but names no daemon version"
        );

        let mut leaving_versioned = versioned;
        leaving_versioned.machine.runtime.leaving = true;
        assert!(
            !leaving_versioned.unarrived(),
            "its row is marked leaving and names a daemon version"
        );

        let mut answering = registered;
        answering.membership = MembershipObservation::Up;
        assert!(!answering.unarrived(), "it invites RPC");
    }

    #[test]
    fn a_rows_standing_reads_its_version_and_leaving_mark_and_leaving_wins() {
        for (version, leaving, expected) in [
            ("", false, RowStanding::Registered),
            ("0.3.0", false, RowStanding::Versioned),
            ("", true, RowStanding::Leaving { versioned: false }),
            ("0.3.0", true, RowStanding::Leaving { versioned: true }),
            ("  ", false, RowStanding::Versioned),
            ("  ", true, RowStanding::Leaving { versioned: true }),
        ] {
            let mut row = machine('a', "row");
            row.runtime.daemon_version = version.into();
            row.runtime.leaving = leaving;
            assert_eq!(
                row.standing(),
                expected,
                "daemon version {version:?}, leaving {leaving}"
            );
        }

        for (runtime, expected) in [
            (serde_json::json!({}), RowStanding::Registered),
            (
                serde_json::json!({ "daemon_version": "0.3.0" }),
                RowStanding::Versioned,
            ),
            (
                serde_json::json!({ "daemon_version": "0.3.0", "leaving": false }),
                RowStanding::Versioned,
            ),
            (
                serde_json::json!({ "daemon_version": "", "leaving": true }),
                RowStanding::Leaving { versioned: false },
            ),
        ] {
            let mut wire = serde_json::to_value(machine('a', "row")).unwrap();
            *wire.get_mut("runtime").unwrap() = runtime.clone();
            let row: Machine = serde_json::from_value(wire).unwrap();
            assert_eq!(row.standing(), expected, "runtime {runtime}");
        }
    }

    #[test]
    fn a_machine_takes_part_unless_its_row_is_marked_leaving() {
        for (version, leaving, takes_part) in [
            ("", false, true),
            ("0.3.0", false, true),
            ("", true, false),
            ("0.3.0", true, false),
        ] {
            let mut row = machine('a', "row");
            row.runtime.daemon_version = version.into();
            row.runtime.leaving = leaving;
            assert_eq!(
                row.takes_part(),
                takes_part,
                "daemon version {version:?}, leaving {leaving}"
            );
        }
    }

    #[test]
    fn a_command_asks_only_a_responding_machine_that_is_not_leaving() {
        for (membership, leaving, asked) in [
            (MembershipObservation::Up, false, true),
            (MembershipObservation::Suspect, false, true),
            (MembershipObservation::Down, false, false),
            (MembershipObservation::Up, true, false),
        ] {
            let mut row = machine('a', "row");
            row.runtime.leaving = leaving;
            let observed = MachineObservation::new(row, membership.clone());
            assert_eq!(
                observed.can_be_asked(),
                asked,
                "{membership:?}, leaving {leaving}"
            );
        }
    }

    #[test]
    fn the_cluster_key_is_the_first_machines_held_one() {
        let key = |byte| SealingPublicKey::from_bytes([byte; 32]);
        let with = |letter, sealing| {
            let mut row = machine(letter, "row");
            row.runtime.sealing = sealing;
            row
        };
        let held = |byte| {
            Some(Sealing::Held {
                public_key: key(byte),
            })
        };
        let awaits = Some(Sealing::AwaitsRecovery { public_key: key(9) });
        let rows = [
            with('a', None),
            with('b', Some(Sealing::NeedsAccess)),
            with('c', awaits),
            with('d', held(1)),
            with('e', held(2)),
        ];
        assert_eq!(rows[3].held_sealing_key(), Some(key(1)));
        for row in &rows[..3] {
            assert_eq!(row.held_sealing_key(), None);
        }
        assert_eq!(cluster_sealing_key(&rows), Some(key(1)));
        assert_eq!(
            cluster_sealing_key(rows[4..].iter().chain(&rows[..4])),
            Some(key(2))
        );
        assert_eq!(cluster_sealing_key(&rows[..3]), None);
        assert_eq!(cluster_sealing_key(&[]), None);
    }

    #[test]
    fn empty_placement_matches_every_machine() {
        let first = machine('a', "first");
        assert!(machine_matches_placement(&first, &Placement::default()));
    }

    #[test]
    fn placement_constraints_follow_swarm_matching() {
        let mut first = machine('a', "first");
        first
            .labels
            .insert("Region".parse().unwrap(), "EU-West".parse().unwrap());
        for (expressions, expected) in [
            (vec!["node.labels.Region==eu-WEST"], true),
            (vec!["node.labels.region==eu-west"], false),
            (vec!["node.labels.missing!=anything"], true),
            (vec!["node.labels.missing==anything"], false),
            (vec!["node.labels.Region==eu-*"], false),
            (
                vec![
                    "node.labels.Region==eu-west",
                    "node.id!=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                ],
                false,
            ),
            (vec!["node.id==AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"], true),
        ] {
            let placement = Placement {
                constraints: expressions
                    .into_iter()
                    .map(|text| crate::PlacementConstraint::parse(text).unwrap())
                    .collect(),
            };
            assert_eq!(machine_matches_placement(&first, &placement), expected);
        }
    }
}
