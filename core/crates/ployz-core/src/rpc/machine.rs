//! Machine lifecycle and status DTOs: the contract, enrollment and join approval, leave and forget, Machine lists and updates, endpoint selection and Cluster naming.

use ipnet::Ipv4Net;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};
use ts_rs::TS;

use crate::rpc_error::RpcError;
use crate::{
    AdvertisedEndpoint, CapabilityName, Machine, MachineId, MachineName, MachineRuntime,
    MachineUpdate, PinnedAddresses, SelectedEndpoint, StorageChoice, WireGuardPublicKey,
    authority::{
        AutoDeployRule, CommitApproval, EndSession, ProposalApproval, ReceiptProof, ReceiptTrust,
        RemovalApproval, SessionAdmission, Signed, Timestamp,
    },
};

/// The empty payload of the capability-description command.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct DescribeContractRequest {}

/// This Machine's own enrollment facts, returned with every lifecycle refusal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineNow {
    pub id: MachineId,
    pub phase: crate::LocalMachinePhase,
    #[serde(default)]
    pub machine: Option<Machine>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct EnrollRequest {
    #[serde(rename = "as")]
    pub role: EnrollAs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wireguard_mtu: Option<u32>,
    #[serde(default, skip_serializing_if = "PinnedAddresses::is_empty")]
    pub pinned: PinnedAddresses,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EnrollAs {
    /// First Machine of a new Cluster.
    Founder {
        name: MachineName,
        #[ts(type = "string")]
        cluster_network: Ipv4Net,
        /// Complete policy committed in the first Machine assignment, before participation.
        initial_policy: crate::InitialMachinePolicy,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "string | null")]
        public_ip: Option<IpAddr>,
        #[serde(default)]
        advertised_endpoints: Vec<AdvertisedEndpoint>,
        /// What grants this founding. A client from before 0.3.15 doesn't say, and a daemon
        /// from before 0.3.15 ignores it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<crate::FoundingGrant>,
    },
    /// Joins with the registration a Cluster member issued.
    Member {
        registration: Registered,
        /// The keys whose join approval this Machine accepts, from the person's own CLI.
        /// Absent from a join Cloud drives, where the approval is checked against the
        /// Devices it lists itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pin: Option<JoinPin>,
    },
}

/// The Cluster authority a joining Machine checks its approval against: the Devices a
/// person's CLI vouches for, passed over the connection it enrolls the joiner through.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct JoinPin {
    pub devices: Vec<crate::DeviceKey>,
}

/// A resend replays `Enrolled` with the stored record; the daemon restarts only
/// after a fresh enrollment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Enrolled {
    Enrolled {
        machine: Machine,
        /// Present after an approved join: the driver relays it in Register so the admitting
        /// Machine publishes this Machine's row.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        join_confirmation: Option<crate::authority::join::JoinConfirmation>,
    },
    /// Enrolled as someone else. `error.code` is `conflict`.
    Refused { now: MachineNow, error: RpcError },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct LeaveRequest {}

/// A successful Leave cannot report a Machine that still participates.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LeftPhase {
    Resetting,
    Uninitialized,
}

/// A resend on a Machine already Resetting or Uninitialized replies `Left` with that phase.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Left {
    Left {
        phase: LeftPhase,
        /// Publication removal failed best effort; the local leave happened.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reset_warning: Option<String>,
    },
    /// An upgrade attempt is nonterminal. `error.code` is `conflict`.
    Refused { now: MachineNow, error: RpcError },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ForgetRequest {
    pub machine_id: MachineId,
    /// A person's approval of removing `machine_id`, which an Operator's Forget needs and a
    /// Full caller's doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approval: Option<Signed<RemovalApproval>>,
}

/// A missing row is success.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Forgotten {
    Forgotten,
    /// `machine_id` is this Machine; a Machine leaves itself with Leave. `error.code` is `invalid_argument`.
    Refused {
        now: MachineNow,
        error: RpcError,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct EndSessionRequest {
    pub end: Signed<EndSession>,
}

/// An End answers the same however often it is sent.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SessionEnded {
    /// This Machine refuses the session from now until its window closes.
    Ended,
    /// The session's window had already closed here.
    Over,
}

/// What a browser's session signed that Ployz Cloud keeps for later, handed to a Server
/// while the session is live so it stands after it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct WitnessSessionRequest {
    pub signed: SessionSigned,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", content = "statement", rename_all = "snake_case")]
pub enum SessionSigned {
    Rule(Signed<AutoDeployRule>),
    Commit(Signed<CommitApproval>),
    Bundle(Signed<ProposalApproval>),
}

/// A Server's witness of what a session signed: when it verified it live, and its receipt
/// to carry as that statement's `witness`, or for a step, its bundle's. A resend answers
/// the same kept receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SessionWitnessed {
    pub at: Timestamp,
    pub receipt: ReceiptProof,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AdmittedVersionsRequest {
    pub versions: Vec<SessionAdmission>,
}

/// A Server's admission of each version asked while its session was live, in order, or
/// none, and the Members whose receipts it takes now.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct VersionsAdmitted {
    pub admitted: Vec<Option<SessionAdmitted>>,
    /// This Server's installation and current Members, `None` while it has no roster.
    pub trust: Option<ReceiptTrust>,
}

/// When a Server admitted one version while its session was live, and its receipt to carry
/// as that version's `admission`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SessionAdmitted {
    pub at: Timestamp,
    pub receipt: ReceiptProof,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RegisterRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub join_approval: Option<crate::authority::Signed<crate::authority::JoinApproval>>,
    /// The joiner's proof that it opened its approved capsule. Under Device enforcement the
    /// admitting Machine publishes an approved row only once a Register carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub join_confirmation: Option<crate::authority::join::JoinConfirmation>,
    /// Durable identity of the joining Machine.
    pub machine_id: MachineId,
    /// Client-selected subnet, required for Register publication.
    /// Allocation policy callers omit it before selecting an assignment.
    #[serde(default)]
    pub assigned_subnet: Option<crate::MachineSubnet>,
    /// Complete policy committed in the first Machine assignment, before participation.
    pub initial_policy: crate::InitialMachinePolicy,
    pub name: MachineName,
    pub storage: StorageChoice,
    pub public_key: WireGuardPublicKey,
    pub waypost_key: crate::WaypostPublicKey,
    #[serde(default)]
    pub public_ip: Option<IpAddr>,
    pub advertised_endpoints: Vec<AdvertisedEndpoint>,
    #[serde(default)]
    pub runtime: MachineRuntime,
    /// The capabilities the client that runs this joiner's catch-up honors, such as
    /// [`SET_CLUSTER_DOORS_CAPABILITY`] when it follows the Cluster's declared Doors, and
    /// [`crate::FORGET_VERSIONS_CAPABILITY`] when the joiner opens the floors sealed beside
    /// the Sealing Key. Empty claims nothing. Not part of the retry identity.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub capabilities: Vec<String>,
    /// The key the joiner's First Key file waits for, so whoever approves the join signs
    /// with it. A hint, not part of the retry identity: the joiner checks its approval
    /// against its own file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub first_key: Option<crate::FirstKeyHint>,
    /// The `ployz server add` that started this join approves it itself, with its own
    /// Device, for [`ADDING_CLI_APPROVAL_MILLIS`] after the join is drafted. Not part of the
    /// retry identity.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub adding_cli_approves: bool,
}

/// How long `ployz server add` keeps approving the join it started. The admitting Machine
/// counts it from its draft and the CLI from the refusal that follows, so the Machine's
/// window ends no later than the CLI gives up.
pub const ADDING_CLI_APPROVAL_MILLIS: u64 = 2 * 60 * 1000;

/// Read the join requests waiting for a Device's approval on this Machine.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PendingJoinsRequest {
    /// Only this Machine's join, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<crate::MachineId>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PendingJoins {
    pub joins: Vec<crate::authority::JoinApproval>,
    /// The key each waiting joiner said its First Key file waits for, by Machine. Only
    /// that key's approval lets such a joiner in, unless the person's CLI pinned another.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<MachineId, crate::FirstKeyHint>>")]
    pub first_keys: BTreeMap<MachineId, crate::FirstKeyHint>,
    /// The waiting joiners whose own `ployz server add` is still approving them, so no
    /// person needs to act yet.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    #[ts(optional, as = "Option<Vec<MachineId>>")]
    pub cli_approving: BTreeSet<MachineId>,
}

/// Carry Device authority to the Machine that will admit the join.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApproveJoinRequest {
    pub approval: crate::authority::Signed<crate::authority::JoinApproval>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JoinApproved {}

/// A Member a Machine no longer admits, by its ID and, when known, its WireGuard key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemovedMember {
    pub id: MachineId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<WireGuardPublicKey>,
}

/// What the admitting Machine had stopped trusting when a joiner's confirmation reached it,
/// and its floors then. Each list is written even when empty, and a reader refuses one that
/// is missing, so a relay can't drop a removal by dropping its list.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JoinRestrictionSet {
    pub removed_keys: Vec<crate::authority::KeyRef>,
    pub removed_members: Vec<RemovedMember>,
    pub floors: BTreeMap<crate::QualifiedService, crate::authority::Timestamp>,
}

/// A [`JoinRestrictionSet`] with the admitting Machine's MAC over it under the Cluster's
/// Sealing Key, bound to the join and the confirmation it answers. A joiner that claims
/// [`JOIN_TRUST_CAPABILITY`] takes these before it participates, and refuses to without them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JoinRestrictions {
    #[serde(flatten)]
    pub set: JoinRestrictionSet,
    pub tag: crate::authority::join::RestrictionTag,
}

/// Hand a joining Machine the restrictions its admitting Machine answered its confirmation with.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConfirmJoinRequest {
    pub restrictions: JoinRestrictions,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct JoinConfirmed {}

/// Whether a Machine listing carries the enrollment snapshot and each row's join approval.
/// A daemon that predates the choice ignores it and always sends both.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListedJoinRecords {
    #[default]
    Included,
    Omitted,
}

impl ListedJoinRecords {
    fn is_included(&self) -> bool {
        *self == Self::Included
    }
}

/// The part of a Machine listing one reader needs. Every projection leaves out the join
/// approvals, and parts of the enrollment snapshot it doesn't name are empty. A daemon
/// that predates a projection, or doesn't know the one asked for, answers by `enrollment`
/// alone, which [`ListMachinesRequest::projected`] leaves at the full listing.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListedProjection {
    /// The Machines and the declared Doors.
    Doors,
    /// The enrollment snapshot's network and Machines; the listing's own Machines are empty.
    Allocation,
    /// The enrollment snapshot's network only.
    Versions,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListMachinesRequest {
    /// Whether the answer carries the join records; see [`ListedJoinRecords`]. A
    /// `projection` overrides it.
    #[serde(default, skip_serializing_if = "ListedJoinRecords::is_included")]
    pub enrollment: ListedJoinRecords,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known_projection"
    )]
    pub projection: Option<ListedProjection>,
}

impl ListMachinesRequest {
    pub const OMITTED: Self = Self {
        enrollment: ListedJoinRecords::Omitted,
        projection: None,
    };

    #[must_use]
    pub const fn projected(projection: ListedProjection) -> Self {
        Self {
            enrollment: ListedJoinRecords::Included,
            projection: Some(projection),
        }
    }
}

fn known_projection<'de, D>(decoder: D) -> Result<Option<ListedProjection>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = <Option<serde_json::Value> as Deserialize>::deserialize(decoder)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// An operator's endpoint for reaching `peer` from the Machine that takes the request.
///
/// It sets only that Machine's own Selected Endpoint; `peer`'s record is unchanged.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectEndpointRequest {
    pub peer: MachineId,
    pub endpoint: SelectedEndpoint,
}

/// The Machine that took a [`SelectEndpointRequest`] now dials `endpoint` for `peer`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EndpointSelected {
    pub peer: MachineId,
    pub endpoint: SelectedEndpoint,
}

/// Commands are closed and own their typed payloads.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UpdateMachineRequest {
    pub update: MachineUpdate,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Registered {
    pub assigned_machine: Machine,
    /// Cloud omits the capsule when returning an existing directory member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub sealing_key: Option<crate::SealedSealingKey>,
    /// The issuer's approved Devices, which a fresh joiner admits at Full scope.
    /// Absent from an issuer that predates Devices: the joiner starts with none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<crate::DeviceKey>>")]
    pub devices: Vec<crate::DeviceKey>,
    /// The issuer's CI and agent keys, for a person to read. A joiner trusts only the
    /// grants its signed join approval carries, never these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<crate::authority::Grant>>")]
    pub grants: Vec<crate::authority::Grant>,
    /// Present on the answer to a confirmed join from an admitting Machine that seals
    /// [`JOIN_TRUST_CAPABILITY`]: the driver hands it to the joiner with `ConfirmJoin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(skip)]
    pub restrictions: Option<JoinRestrictions>,
}

/// Read the Cluster Name on the target Machine's replica.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReadClusterNameRequest {}

/// Name the Cluster. The target Machine writes it to its replica, and the last
/// write wins across the Cluster.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SetClusterNameRequest {
    pub name: crate::ClusterName,
}

/// The Cluster Name on the target Machine's replica.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClusterNamed {
    /// `None` when the Cluster has no name, or its row has not replicated to this
    /// Machine yet.
    #[serde(default)]
    pub name: Option<crate::ClusterName>,
}

/// Declare the Doors every ingress Server of the Cluster holds. The target Machine
/// writes them to its replica, and the last write wins across the Cluster. A daemon
/// that serves this route also carries the declaration in
/// [`EnrollmentSnapshot::doors`](crate::EnrollmentSnapshot::doors), and refuses a
/// Register whose client can't follow it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SetClusterDoorsRequest {
    pub doors: super::IngressDoors,
}

/// The Doors the target Machine's replica declares after the write.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClusterDoorsDeclared {
    pub doors: super::IngressDoors,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineUpdated {
    pub machine: Machine,
}

/// How a removed Machine left the Cluster.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Departed {
    /// It answered Leave with [`Left::Left`]: its reset committed. `row_warning` is that
    /// reply's `reset_warning`, why its own row removal failed after the reset.
    Reset { row_warning: Option<String> },
    /// Its Leave failed as unavailable or unreachable, so no successful Leave reply confirmed
    /// the reset: it may have reset and lost its reply. Its row was forgotten anyway.
    Unreachable { cause: String },
    /// It was already gone from the Cluster: a Forget ran, and whether its reset did is unknown.
    AlreadyForgotten,
}

impl Departed {
    /// The reset warning a reader older than [`Departed`] reads: why the reset isn't proven,
    /// or a reset's row warning.
    fn warning(&self) -> Option<String> {
        match self {
            Self::Reset { row_warning } => row_warning.clone(),
            Self::Unreachable { cause } => Some(format!(
                "target is unreachable; removing shared rows: {cause}"
            )),
            Self::AlreadyForgotten => {
                Some("its reset couldn't be confirmed: it was already gone from the Cluster".into())
            }
        }
    }
}

/// A Machine removal that went through. `reset_warning` is `departed` as prose, for readers
/// older than it; both come from one [`Departed`], so they can't disagree.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct LocalMachineRemoved {
    reset_warning: Option<String>,
    departed: Departed,
}

impl LocalMachineRemoved {
    #[must_use]
    pub fn departed(&self) -> &Departed {
        &self.departed
    }

    #[must_use]
    pub fn reset_warning(&self) -> Option<&str> {
        self.reset_warning.as_deref()
    }
}

impl From<Departed> for LocalMachineRemoved {
    fn from(departed: Departed) -> Self {
        Self {
            reset_warning: departed.warning(),
            departed,
        }
    }
}

impl<'de> Deserialize<'de> for LocalMachineRemoved {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            departed: Departed,
        }
        Wire::deserialize(deserializer).map(|wire| wire.departed.into())
    }
}

/// The capabilities currently advertised by one Machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ContractDescription {
    pub machine_id: MachineId,
    pub protocol_major: u32,
    /// Diagnostic only. Callers select behavior using capability names.
    pub daemon_version: String,
    #[serde(default)]
    pub capabilities: BTreeSet<CapabilityName>,
    /// The Sealing Key the Machine holds, as Inspect's `sealing` says, so a caller can tell
    /// its Cluster without another call. Absent says nothing: the Machine holds none, isn't
    /// in a Cluster, or predates the field; Inspect still answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub sealing: Option<crate::Sealing>,
    /// The build attest key the Machine derives from that Sealing Key, which seals build
    /// secrets to a rule build's recipient. Absent like `sealing`, and from a daemon that
    /// predates rule builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub attest: Option<crate::authority::AttestKey>,
}

impl ContractDescription {
    #[must_use]
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities
            .iter()
            .any(|advertised| advertised.as_str() == capability)
    }
}

impl RegisterRequest {
    #[must_use]
    pub fn matches_allocation(&self, allocation: &crate::authority::join::JoinAllocation) -> bool {
        allocation.id == self.machine_id
            && allocation.name == self.name
            && self
                .assigned_subnet
                .is_none_or(|subnet| allocation.subnet == subnet)
            && allocation.public_key == self.public_key
            && allocation.waypost_key == self.waypost_key
            && allocation.public_ip == self.public_ip
            && allocation.advertised_endpoints == self.advertised_endpoints
            && allocation.policy == self.initial_policy
    }
}
