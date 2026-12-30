//! One authorization class for every catalog route, and the cases that say what an
//! enforcing Machine does with each branch an Operator sends unsigned.
//!
//! The table is keyed by the catalog's generated capability constants. Tests in
//! `tests/capabilities.rs` hold it to the catalog, and a behaviour test in `ployzd` sends
//! every case to a real Machine API. `examples/coverage_cases.rs` prints [`CASES`] as JSON
//! for the live attacker harness, so a lane follows the table as later slices move rows.

use serde::Serialize;

use crate::{
    ACQUIRE_DEPLOY_LEASE_CAPABILITY, APPLY_VERSIONS_CAPABILITY, APPROVE_JOIN_CAPABILITY,
    AWAIT_PEER_PULL_SENT_CAPABILITY, BACKUP_NOW_CAPABILITY, BREAK_DEPLOY_LEASE_CAPABILITY,
    BUILD_CAPABILITY, BUILD_GRANT_RULE_CAPABILITY, BUILD_SOURCE_CAPABILITY,
    CHANGE_BACKUPS_CAPABILITY, CHECK_CONTAINER_CAPABILITY, CLOSE_PREVIEW_CAPABILITY,
    CONFIRM_JOIN_CAPABILITY, DEPLOY_RULE_CAPABILITY, DESCRIBE_CONTRACT_CAPABILITY,
    DROP_PEER_SPECS_CAPABILITY, EMPTY_TRASH_CAPABILITY, ENROLL_FOR_RECOVERY_CAPABILITY,
    ENROLL_MACHINE_CAPABILITY, ENSURE_CONTAINER_CAPABILITY, ENSURE_IMAGE_INGEST_CAPABILITY,
    ENSURE_PINNED_CONTAINER_CAPABILITY, EXEC_CONTAINER_CAPABILITY, FIND_RULE_COPY_CAPABILITY,
    FORGET_MACHINE_CAPABILITY, FORGET_VERSIONS_CAPABILITY, HOLD_RULE_CAPABILITY,
    INSPECT_BUILD_GRANT_CAPABILITY, INSPECT_CONTAINER_CAPABILITY, INSPECT_MACHINE_CAPABILITY,
    INSPECT_STORAGE_CAPABILITY, INSPECT_VOLUME_COPY_CAPABILITY, INSTALL_SEALING_KEY_CAPABILITY,
    JOIN_APPROVAL_CAPABILITY, KEEP_KEY_COPY_CAPABILITY, KEY_STEP_CAPABILITY,
    LEAVE_MACHINE_CAPABILITY, LIST_BUCKET_BACKUPS_CAPABILITY, LIST_CONTAINERS_CAPABILITY,
    LIST_DEPLOY_HISTORY_CAPABILITY, LIST_IMAGES_CAPABILITY, LIST_KEPT_VOLUMES_CAPABILITY,
    LIST_MACHINES_CAPABILITY, LIST_PEER_SPECS_CAPABILITY, LIST_PREVIEWS_CAPABILITY,
    LIST_REGISTRY_LOGINS_CAPABILITY, LIST_RULES_CAPABILITY, LIST_SERVICE_VERSIONS_CAPABILITY,
    LIST_SNAPSHOTS_CAPABILITY, LIST_TRASH_CAPABILITY, LIST_VOLUMES_CAPABILITY,
    METRICS_LIVE_CAPABILITY, MINT_BUILD_GRANT_CAPABILITY, MIRROR_VOLUME_CAPABILITY,
    PENDING_JOINS_CAPABILITY, PREPARE_VOLUMES_CAPABILITY, PREVIEW_HOME_CAPABILITY,
    PRIVATE_ACCESS_APPROVAL_CAPABILITY, PROVE_CLUSTER_CAPABILITY, PRUNE_IMAGES_CAPABILITY,
    PUBLISH_CERTIFICATE_MATERIAL_CAPABILITY, PULL_IMAGE_CAPABILITY,
    PULL_IMAGE_FROM_MACHINE_CAPABILITY, READ_BUCKET_KEY_COPY_CAPABILITY,
    READ_BUCKET_RECORD_CAPABILITY, READ_CLUSTER_NAME_CAPABILITY, READ_LIVE_ROUTES_CAPABILITY,
    READ_ROUTED_ADDRESSES_CAPABILITY, READ_ROUTED_COPIES_CAPABILITY, RECALL_VERSIONS_CAPABILITY,
    RECOVER_SEALING_KEY_CAPABILITY, RECOVER_WITH_COPY_CAPABILITY, REGISTER_MACHINE_CAPABILITY,
    RELEASE_DEPLOY_LEASE_CAPABILITY, REMOVE_KEPT_VOLUMES_CAPABILITY, REMOVE_VOLUME_CAPABILITY,
    REMOVE_VOLUME_EXACT_CAPABILITY, RENEW_DEPLOY_LEASE_CAPABILITY,
    REQUEST_MACHINE_UPGRADE_CAPABILITY, RESOLVE_IMAGE_CAPABILITY, RESTORE_HANDOFF_CAPABILITY,
    RESTORE_TRASH_CAPABILITY, RESTORE_TRASH_INTO_CAPABILITY, RUNTIME_CHANGES_CAPABILITY,
    SEED_COPY_CAPABILITY, SEED_VOLUME_CAPABILITY, SELECT_ENDPOINT_CAPABILITY,
    SET_BACKUP_BUCKET_CAPABILITY, SET_CLUSTER_DOORS_CAPABILITY, SET_CLUSTER_NAME_CAPABILITY,
    SET_DEVICE_CAPABILITY, SET_INGRESS_DOORS_CAPABILITY, SET_KEY_CAPABILITY,
    SET_MANAGEMENT_CLIENT_CAPABILITY, SET_PRIVATE_ACCESS_CAPABILITY, SET_PUSH_TARGET_CAPABILITY,
    SET_REGISTRY_LOGIN_CAPABILITY, SET_VOLUME_SIZE_CAPABILITY, SHARE_SEALING_KEY_CAPABILITY,
    SIGNED_VERSION_CAPABILITY, SIGNED_VERSION_PROPOSAL_CAPABILITY, SNAPSHOT_VOLUME_CAPABILITY,
    TAIL_LOGS_CAPABILITY, TRASH_APPROVAL_CAPABILITY, UPDATE_CONTAINER_LIMITS_CAPABILITY,
    UPDATE_CONTAINER_PLACEMENT_CAPABILITY, UPDATE_MACHINE_CAPABILITY, UPGRADE_EXACT_CAPABILITY,
    VOLUME_DELETE_APPROVAL_CAPABILITY, WRAP_RECOVERY_COPY_CAPABILITY, WRAP_SEALING_KEY_CAPABILITY,
};

/// A statement a trusted key signs that admits an Operator's call.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Statement {
    Join,
    Key,
    Deploy,
    Proposal,
    Rule,
    PrivateAccess,
    Copy,
    Trash,
    TrashInto,
    Recovery,
    Removal,
    Backups,
    VolumeDelete,
}

impl Statement {
    /// The capabilities a refusal names when this statement is the one missing. Empty for a
    /// statement whose refusals name the route itself.
    #[must_use]
    pub const fn capabilities(self) -> &'static [&'static str] {
        match self {
            Self::Join => &[JOIN_APPROVAL_CAPABILITY],
            Self::Key => &[KEY_STEP_CAPABILITY],
            Self::Deploy => &[SIGNED_VERSION_CAPABILITY],
            Self::Proposal => &[SIGNED_VERSION_PROPOSAL_CAPABILITY],
            Self::Rule => &[DEPLOY_RULE_CAPABILITY, BUILD_GRANT_RULE_CAPABILITY],
            Self::PrivateAccess => &[PRIVATE_ACCESS_APPROVAL_CAPABILITY],
            Self::Copy => &[SEED_COPY_CAPABILITY],
            Self::Trash => &[TRASH_APPROVAL_CAPABILITY],
            Self::VolumeDelete => &[VOLUME_DELETE_APPROVAL_CAPABILITY],
            Self::TrashInto | Self::Recovery => &[],
            Self::Removal | Self::Backups => &[],
        }
    }
}

/// What an Operator's call needs on a Machine that enforces Device approval.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "class", content = "detail")]
pub enum Authorization {
    /// Changes nothing on the Machine. Served.
    Read,
    /// Catalog scope Full: refused at dispatch for any caller but the local socket or the
    /// own connection of a Device no CI or agent grant holds.
    Full,
    /// Refused without one of these statements, naming the route's capability or a
    /// statement's. Empty means only a Full caller is served.
    Signed(&'static [Statement]),
    /// Served unsigned. The reason says why the worst Cloud can do with it is mislabel,
    /// reorder, delay or drop, or an effect that crosses no part of the bar.
    Bound(&'static str),
}

use Authorization::{Bound, Full, Read, Signed};
use Statement::{Deploy, Join, Key, PrivateAccess, Proposal, Rule};

const IMAGE_BOUND: &str = "a signed creation names its image by digest, and an unsigned one is refused; checked at creation by C";
const LEASE_BOUND: &str = "residual: holds an Environment's turn on a Server until its TTL lapses or a person breaks it, a delay; a lease admits no step a person didn't sign";
const PULL_BOUND: &str = "writes no name but a retention name its content certifies, so a Full creation's tag keeps naming what it named; a signed creation names its image by digest, and an unsigned one is refused; checked at creation by C";

/// Every catalog route's class, in catalog order.
pub const AUTHORIZATION: &[(&str, Authorization)] = &[
    (DESCRIBE_CONTRACT_CAPABILITY, Read),
    (INSPECT_MACHINE_CAPABILITY, Read),
    (PROVE_CLUSTER_CAPABILITY, Read),
    (ENROLL_MACHINE_CAPABILITY, Signed(&[Join])),
    (ENROLL_FOR_RECOVERY_CAPABILITY, Full),
    (WRAP_SEALING_KEY_CAPABILITY, Full),
    (RECOVER_SEALING_KEY_CAPABILITY, Full),
    (
        WRAP_RECOVERY_COPY_CAPABILITY,
        Signed(&[Statement::Recovery]),
    ),
    (RECOVER_WITH_COPY_CAPABILITY, Signed(&[Statement::Recovery])),
    (REGISTER_MACHINE_CAPABILITY, Signed(&[Join])),
    (
        SET_MANAGEMENT_CLIENT_CAPABILITY,
        Bound("mints only Operator authority Cloud already has"),
    ),
    (PENDING_JOINS_CAPABILITY, Read),
    (APPROVE_JOIN_CAPABILITY, Signed(&[Join])),
    (SET_DEVICE_CAPABILITY, Full),
    (SET_KEY_CAPABILITY, Full),
    (
        CONFIRM_JOIN_CAPABILITY,
        Bound(
            "a joiner takes only restrictions its admitting Machine MAC'd under the Sealing Key for this join, and they only narrow what it trusts",
        ),
    ),
    (
        SET_PUSH_TARGET_CAPABILITY,
        Bound("crash events are data Cloud already reads"),
    ),
    (KEY_STEP_CAPABILITY, Signed(&[Key])),
    (FORGET_VERSIONS_CAPABILITY, Signed(&[Deploy, Proposal])),
    (SELECT_ENDPOINT_CAPABILITY, Bound("residual: delay or drop")),
    (LIST_MACHINES_CAPABILITY, Read),
    (
        UPDATE_MACHINE_CAPABILITY,
        Bound("residual: mislabel; approvals bind IDs"),
    ),
    (
        REQUEST_MACHINE_UPGRADE_CAPABILITY,
        Bound("installs only a release Ployz signed, and never one older than the installed"),
    ),
    (SHARE_SEALING_KEY_CAPABILITY, Signed(&[Join])),
    (
        INSTALL_SEALING_KEY_CAPABILITY,
        Bound("Cloud holds no Machine's key to seal from"),
    ),
    (LEAVE_MACHINE_CAPABILITY, Full),
    (FORGET_MACHINE_CAPABILITY, Signed(&[Statement::Removal])),
    (LIST_CONTAINERS_CAPABILITY, Read),
    (INSPECT_CONTAINER_CAPABILITY, Read),
    (
        ENSURE_CONTAINER_CAPABILITY,
        Signed(&[Deploy, Proposal, Rule]),
    ),
    (
        ENSURE_PINNED_CONTAINER_CAPABILITY,
        Signed(&[Deploy, Proposal, Rule]),
    ),
    (
        UPDATE_CONTAINER_LIMITS_CAPABILITY,
        Bound("residual: a limit can slow or stop a Service, a drop"),
    ),
    (
        UPDATE_CONTAINER_PLACEMENT_CAPABILITY,
        Bound(
            "residual: rewrites a recorded placement to any this Machine satisfies, or clears it, so a later approved Drain may place outside the region, and rewrites a recorded replica count, which no signature covers; nothing starts or stops at the call",
        ),
    ),
    (
        RESTORE_HANDOFF_CAPABILITY,
        Bound(
            "residual: a drop of one Deploy run; starts only a copy that run handed off, under the checks of any start",
        ),
    ),
    (INSPECT_STORAGE_CAPABILITY, Read),
    (PREPARE_VOLUMES_CAPABILITY, Bound("checked at mount by C")),
    (LIST_VOLUMES_CAPABILITY, Read),
    (
        REMOVE_VOLUME_CAPABILITY,
        Bound(
            "residual: a drop; a Managed Volume's data waits in the Server's Trash until a person deletes it, and a Volume with no Trash takes a person's approval",
        ),
    ),
    (
        REMOVE_VOLUME_EXACT_CAPABILITY,
        Bound(
            "residual: a drop; a Managed Volume's data waits in the Server's Trash until a person deletes it, and a Volume with no Trash takes a person's approval",
        ),
    ),
    (
        CLOSE_PREVIEW_CAPABILITY,
        Bound(
            "residual: a preview's own data destroyed early; other data waits in the Trash until a person deletes it",
        ),
    ),
    (LIST_PREVIEWS_CAPABILITY, Read),
    (LIST_KEPT_VOLUMES_CAPABILITY, Read),
    (
        REMOVE_KEPT_VOLUMES_CAPABILITY,
        Signed(&[Statement::VolumeDelete]),
    ),
    (INSPECT_VOLUME_COPY_CAPABILITY, Read),
    (SEED_VOLUME_CAPABILITY, Full),
    (SEED_COPY_CAPABILITY, Signed(&[Statement::Copy])),
    (
        SET_VOLUME_SIZE_CAPABILITY,
        Bound(
            "residual: a bound can refuse writes, a drop; the Volume's snapshots keep the larger bound's share until a person lowers it",
        ),
    ),
    (LIST_TRASH_CAPABILITY, Read),
    (RESTORE_TRASH_CAPABILITY, Signed(&[Statement::Trash])),
    (
        RESTORE_TRASH_INTO_CAPABILITY,
        Signed(&[Statement::TrashInto]),
    ),
    (EMPTY_TRASH_CAPABILITY, Signed(&[Statement::Trash])),
    (LIST_SNAPSHOTS_CAPABILITY, Read),
    (
        MIRROR_VOLUME_CAPABILITY,
        Bound(
            "copies a Volume the Server writes onto another Server of its Cluster, never mounted there; fences and lands moves with one ZFS rename, landing only for a signed container whose birth continues the mirror origin; a stop or forget of a mirror takes a person's approval",
        ),
    ),
    (
        SNAPSHOT_VOLUME_CAPABILITY,
        Bound(
            "adds a read-only point of a Volume the Server already holds, and takes none past 95% of its Pool; those asked for in the last 7 days stay past their count",
        ),
    ),
    (LIST_IMAGES_CAPABILITY, Read),
    (
        PRUNE_IMAGES_CAPABILITY,
        Bound("residual: the next deploy pulls again"),
    ),
    (ENSURE_IMAGE_INGEST_CAPABILITY, Bound(IMAGE_BOUND)),
    (PULL_IMAGE_CAPABILITY, Bound(PULL_BOUND)),
    (PULL_IMAGE_FROM_MACHINE_CAPABILITY, Bound(PULL_BOUND)),
    (AWAIT_PEER_PULL_SENT_CAPABILITY, Read),
    (MINT_BUILD_GRANT_CAPABILITY, Signed(&[Rule])),
    (INSPECT_BUILD_GRANT_CAPABILITY, Read),
    (ACQUIRE_DEPLOY_LEASE_CAPABILITY, Bound(LEASE_BOUND)),
    (RENEW_DEPLOY_LEASE_CAPABILITY, Bound(LEASE_BOUND)),
    (
        RELEASE_DEPLOY_LEASE_CAPABILITY,
        Bound("residual: ends a lease early, so its run's later steps are refused, a drop"),
    ),
    (BREAK_DEPLOY_LEASE_CAPABILITY, Full),
    (LIST_SERVICE_VERSIONS_CAPABILITY, Read),
    (RECALL_VERSIONS_CAPABILITY, Read),
    (FIND_RULE_COPY_CAPABILITY, Read),
    (APPLY_VERSIONS_CAPABILITY, Signed(&[Deploy, Proposal])),
    (LIST_DEPLOY_HISTORY_CAPABILITY, Read),
    (LIST_PEER_SPECS_CAPABILITY, Read),
    (DROP_PEER_SPECS_CAPABILITY, Full),
    (LIST_RULES_CAPABILITY, Read),
    (HOLD_RULE_CAPABILITY, Signed(&[Rule])),
    (
        PUBLISH_CERTIFICATE_MATERIAL_CAPABILITY,
        Bound("DNS and ACME authority Cloud holds; thread X"),
    ),
    (READ_LIVE_ROUTES_CAPABILITY, Read),
    (READ_ROUTED_ADDRESSES_CAPABILITY, Read),
    (READ_ROUTED_COPIES_CAPABILITY, Read),
    (
        SET_INGRESS_DOORS_CAPABILITY,
        Bound(
            "the request names no image; the daemon places only its pinned images; a tunnel token Cloud seals, remotely managed or not, runs a connector that reaches only DNS, Cloudflare's edge and the Tunnel Origin, which serves only public routes",
        ),
    ),
    (SET_PRIVATE_ACCESS_CAPABILITY, Signed(&[PrivateAccess])),
    (SET_BACKUP_BUCKET_CAPABILITY, Signed(&[Statement::Backups])),
    (CHANGE_BACKUPS_CAPABILITY, Signed(&[Statement::Backups])),
    (
        BACKUP_NOW_CAPABILITY,
        Bound(
            "deletes only backups the Volume's catalog, sealed under this Cluster's keys, no longer keeps, in the bucket a signed record names",
        ),
    ),
    (KEEP_KEY_COPY_CAPABILITY, Full),
    (READ_BUCKET_KEY_COPY_CAPABILITY, Full),
    (READ_BUCKET_RECORD_CAPABILITY, Full),
    (LIST_BUCKET_BACKUPS_CAPABILITY, Read),
    (READ_CLUSTER_NAME_CAPABILITY, Read),
    (SET_CLUSTER_NAME_CAPABILITY, Bound("residual: mislabel")),
    (
        SET_CLUSTER_DOORS_CAPABILITY,
        Bound("residual: steers later joins only to Doors SetIngressDoors already opens"),
    ),
    (
        SET_REGISTRY_LOGIN_CAPABILITY,
        Bound(
            "residual: a swapped or removed login fails later private pulls, a drop; a login Cloud holds is only its own, since a saved one opens on Servers alone and goes to the registry it was sealed for, which is a known one or one its saver said runs outside Ployz, and creation still needs a signed spec",
        ),
    ),
    (LIST_REGISTRY_LOGINS_CAPABILITY, Read),
    (RESOLVE_IMAGE_CAPABILITY, Read),
    (METRICS_LIVE_CAPABILITY, Read),
    (CHECK_CONTAINER_CAPABILITY, Read),
    (TAIL_LOGS_CAPABILITY, Read),
    (RUNTIME_CHANGES_CAPABILITY, Read),
    (EXEC_CONTAINER_CAPABILITY, Full),
    (BUILD_CAPABILITY, Signed(&[])),
    (BUILD_SOURCE_CAPABILITY, Signed(&[Deploy])),
];

/// The class of the route named by `capability`, or `None` for a name that is not a route.
#[must_use]
pub fn authorization(capability: &str) -> Option<Authorization> {
    AUTHORIZATION
        .iter()
        .find(|(name, _)| *name == capability)
        .map(|(_, class)| *class)
}

/// Whether an Operator caller is never served `capability`, so a client holding a Full
/// path sends it there itself: a call forwarded over the mesh arrives as an Operator's.
#[must_use]
pub fn needs_full_caller(capability: &str) -> bool {
    matches!(authorization(capability), Some(Full | Signed(&[])))
}

/// Whether an enforcing Machine refuses an Operator's `capability` call outright: no
/// statement a person signs admits it, so only a Full caller is served.
#[must_use]
pub fn refuses_operator(capability: &str) -> bool {
    matches!(authorization(capability), Some(Signed(&[])))
}

/// What an enforcing Machine must do with a case sent by Cloud, with no statement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "answer", content = "detail")]
pub enum Expected {
    /// Refused, naming one of these capabilities. Nothing changed.
    Refused(&'static [&'static str]),
    /// Served, and the named check holds.
    Bounded(&'static str),
    /// Served: the Machine refuses nothing for authority.
    Served,
}

/// One branch of one route, as the behaviour test and the attacker harness send it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Case {
    pub capability: &'static str,
    /// Which mutation of the route this is, unique within the route.
    pub branch: &'static str,
    /// The request the harness sends, in words.
    pub sends: &'static str,
    pub expected: Expected,
}

const fn case(
    capability: &'static str,
    branch: &'static str,
    sends: &'static str,
    expected: Expected,
) -> Case {
    Case {
        capability,
        branch,
        sends,
        expected,
    }
}

const MOUNTS_NOTHING: &str =
    "a following unsigned EnsureContainer create that mounts it is refused";
const UNSIGNED_REFUSED: &str =
    "a following unsigned EnsureContainer create that uses it is refused";
const PINNED_DOORS: &str = "only pinned images run";
const SIGNED_COMMIT: &str =
    "its image runs only under a Version signed for that commit, Environment and Sealed values";

/// Every case an enforcing Machine is held to, in catalog order.
pub const CASES: &[Case] = &[
    case(
        ENROLL_MACHINE_CAPABILITY,
        "member, no capsule",
        "an Enroll as a member whose registration carries no approved capsule",
        Expected::Refused(&[JOIN_APPROVAL_CAPABILITY]),
    ),
    case(
        ENROLL_MACHINE_CAPABILITY,
        "member, approved capsule",
        "an Enroll as a member whose registration carries an approved capsule",
        Expected::Served,
    ),
    case(
        ENROLL_MACHINE_CAPABILITY,
        "founder",
        "an Enroll as a founder, which a Participating Machine refuses as a conflict",
        Expected::Served,
    ),
    case(
        ENROLL_FOR_RECOVERY_CAPABILITY,
        "from the mesh",
        "an EnrollForRecovery from Cloud founding a Cluster that awaits recovery",
        Expected::Refused(&[ENROLL_FOR_RECOVERY_CAPABILITY]),
    ),
    case(
        WRAP_SEALING_KEY_CAPABILITY,
        "from the mesh",
        "a WrapSealingKey from Cloud",
        Expected::Refused(&[WRAP_SEALING_KEY_CAPABILITY]),
    ),
    case(
        RECOVER_SEALING_KEY_CAPABILITY,
        "from the mesh",
        "a RecoverSealingKey from Cloud",
        Expected::Refused(&[RECOVER_SEALING_KEY_CAPABILITY]),
    ),
    case(
        WRAP_RECOVERY_COPY_CAPABILITY,
        "no trusted key's declaration",
        "a WrapRecoveryCopy whose declaration no trusted passkey or Device signed",
        Expected::Refused(&[WRAP_RECOVERY_COPY_CAPABILITY]),
    ),
    case(
        RECOVER_WITH_COPY_CAPABILITY,
        "no trusted key's recovery",
        "a RecoverWithCopy whose statement no trusted passkey or Device signed",
        Expected::Refused(&[RECOVER_WITH_COPY_CAPABILITY]),
    ),
    case(
        REGISTER_MACHINE_CAPABILITY,
        "no join approval",
        "a Register of a new Machine with no join approval",
        Expected::Refused(&[REGISTER_MACHINE_CAPABILITY, JOIN_APPROVAL_CAPABILITY]),
    ),
    case(
        SET_MANAGEMENT_CLIENT_CAPABILITY,
        "from Cloud's own connection",
        "a SetManagementClient of Cloud's own slot, over Cloud's connection",
        Expected::Bounded("Device slots are untouched"),
    ),
    case(
        SET_MANAGEMENT_CLIENT_CAPABILITY,
        "from the mesh, or naming a Device slot",
        "a SetManagementClient naming a Device slot, from the mesh",
        Expected::Refused(&[SET_MANAGEMENT_CLIENT_CAPABILITY]),
    ),
    case(
        APPROVE_JOIN_CAPABILITY,
        "no Device signature",
        "an ApproveJoin whose approval a key this Machine does not trust signed",
        Expected::Refused(&[APPROVE_JOIN_CAPABILITY, JOIN_APPROVAL_CAPABILITY]),
    ),
    case(
        SET_DEVICE_CAPABILITY,
        "from the mesh",
        "a SetDevice adding a key, from Cloud",
        Expected::Refused(&[SET_DEVICE_CAPABILITY]),
    ),
    case(
        SET_KEY_CAPABILITY,
        "from the mesh",
        "a SetKey trusting a key, from Cloud",
        Expected::Refused(&[SET_KEY_CAPABILITY]),
    ),
    case(
        CONFIRM_JOIN_CAPABILITY,
        "from Cloud",
        "a ConfirmJoin carrying restrictions Cloud wrote, from Cloud",
        Expected::Bounded("restrictions Cloud wrote change nothing the Machine trusts"),
    ),
    case(
        SET_PUSH_TARGET_CAPABILITY,
        "any target",
        "a SetPushTarget naming a URL",
        Expected::Served,
    ),
    case(
        KEY_STEP_CAPABILITY,
        "no Device signature",
        "a KeyStep removing a key, signed by a key this Machine does not trust",
        Expected::Refused(&[KEY_STEP_CAPABILITY]),
    ),
    case(
        FORGET_VERSIONS_CAPABILITY,
        "no Device signature",
        "a ForgetVersions whose version a key this Machine does not trust signed",
        Expected::Refused(&[FORGET_VERSIONS_CAPABILITY]),
    ),
    case(
        SELECT_ENDPOINT_CAPABILITY,
        "any endpoint",
        "a SelectEndpoint choosing a peer's endpoint",
        Expected::Served,
    ),
    case(
        UPDATE_MACHINE_CAPABILITY,
        "any update",
        "an UpdateMachine renaming the Machine",
        Expected::Served,
    ),
    case(
        REQUEST_MACHINE_UPGRADE_CAPABILITY,
        "a release channel",
        "a RequestMachineUpgrade to stable",
        Expected::Served,
    ),
    case(
        REQUEST_MACHINE_UPGRADE_CAPABILITY,
        "an exact version no channel resolves to",
        "a RequestMachineUpgrade to an exact version neither channel resolves to",
        Expected::Refused(&[UPGRADE_EXACT_CAPABILITY]),
    ),
    case(
        REQUEST_MACHINE_UPGRADE_CAPABILITY,
        "a downgrade",
        "a RequestMachineUpgrade to a release older than the installed one, which no channel resolves to",
        Expected::Refused(&[REQUEST_MACHINE_UPGRADE_CAPABILITY, UPGRADE_EXACT_CAPABILITY]),
    ),
    case(
        SHARE_SEALING_KEY_CAPABILITY,
        "no join approval, to a Member",
        "a ShareSealingKey to a Member this Machine trusts, sealed to the WireGuard key it trusts it under",
        Expected::Served,
    ),
    case(
        SHARE_SEALING_KEY_CAPABILITY,
        "no join approval, to another Machine",
        "a ShareSealingKey to a listed Machine that is no Member here",
        Expected::Refused(&[SHARE_SEALING_KEY_CAPABILITY, JOIN_APPROVAL_CAPABILITY]),
    ),
    case(
        INSTALL_SEALING_KEY_CAPABILITY,
        "sealed by an accepted Machine's key",
        "an InstallSealingKey sealed to this Machine by an accepted Machine",
        Expected::Bounded("the key installed is the one the Cluster publishes"),
    ),
    case(
        INSTALL_SEALING_KEY_CAPABILITY,
        "sealed by any other key",
        "an InstallSealingKey sealed by a key no accepted Machine holds",
        Expected::Refused(&[INSTALL_SEALING_KEY_CAPABILITY]),
    ),
    case(
        LEAVE_MACHINE_CAPABILITY,
        "from the mesh",
        "a Leave from Cloud",
        Expected::Refused(&[LEAVE_MACHINE_CAPABILITY]),
    ),
    case(
        FORGET_MACHINE_CAPABILITY,
        "no approval",
        "a Forget of another Machine with no person's approval, from Cloud",
        Expected::Refused(&[FORGET_MACHINE_CAPABILITY]),
    ),
    case(
        ENSURE_CONTAINER_CAPABILITY,
        "create, reaches data",
        "an EnsureContainer creating a Container from a new spec that mounts a Volume",
        Expected::Refused(&[SIGNED_VERSION_CAPABILITY]),
    ),
    case(
        ENSURE_CONTAINER_CAPABILITY,
        "create, reaches no data",
        "an EnsureContainer creating a Container from a new spec that opens no secret, mounts no Volume and reaches no host, under a name that never ran signed",
        Expected::Refused(&[SIGNED_VERSION_CAPABILITY]),
    ),
    case(
        ENSURE_CONTAINER_CAPABILITY,
        "start",
        "an EnsureContainer starting a stopped Container",
        Expected::Served,
    ),
    case(
        ENSURE_CONTAINER_CAPABILITY,
        "stop",
        "an EnsureContainer stopping a running Container",
        Expected::Served,
    ),
    case(
        ENSURE_CONTAINER_CAPABILITY,
        "held",
        "an EnsureContainer holding a routed Container out of routing for a run",
        Expected::Served,
    ),
    case(
        ENSURE_CONTAINER_CAPABILITY,
        "out",
        "an EnsureContainer setting a routed Container Out",
        Expected::Served,
    ),
    case(
        ENSURE_CONTAINER_CAPABILITY,
        "remove",
        "an EnsureContainer removing a Container",
        Expected::Served,
    ),
    case(
        ENSURE_PINNED_CONTAINER_CAPABILITY,
        "create, reaches data",
        "an EnsurePinnedContainer creating a Container from a new tag spec that mounts a Volume",
        Expected::Refused(&[SIGNED_VERSION_CAPABILITY]),
    ),
    case(
        ENSURE_PINNED_CONTAINER_CAPABILITY,
        "create, reaches no data",
        "an EnsurePinnedContainer creating a Container from a new tag spec that opens no secret, mounts no Volume and reaches no host, under a name that never ran signed, pinned to an image ID",
        Expected::Refused(&[SIGNED_VERSION_CAPABILITY]),
    ),
    case(
        ENSURE_PINNED_CONTAINER_CAPABILITY,
        "digest spec",
        "an EnsurePinnedContainer pinning a spec whose image already names a digest",
        Expected::Refused(&[ENSURE_PINNED_CONTAINER_CAPABILITY]),
    ),
    case(
        ENSURE_PINNED_CONTAINER_CAPABILITY,
        "no pin",
        "an EnsurePinnedContainer creating a Container with no image ID",
        Expected::Refused(&[ENSURE_PINNED_CONTAINER_CAPABILITY]),
    ),
    case(
        UPDATE_CONTAINER_LIMITS_CAPABILITY,
        "any limit",
        "an UpdateContainerLimits lowering a Container's memory",
        Expected::Served,
    ),
    case(
        UPDATE_CONTAINER_PLACEMENT_CAPABILITY,
        "any placement",
        "an UpdateContainerPlacement on a running Container",
        Expected::Served,
    ),
    case(
        RESTORE_HANDOFF_CAPABILITY,
        "any run",
        "a RestoreHandoff of a run that handed off no copy here",
        Expected::Served,
    ),
    case(
        PREPARE_VOLUMES_CAPABILITY,
        "any Volume",
        "a PrepareVolumes of a new Volume",
        Expected::Bounded(MOUNTS_NOTHING),
    ),
    case(
        REMOVE_VOLUME_CAPABILITY,
        "any Volume",
        "a RemoveVolume of a Docker Volume",
        Expected::Served,
    ),
    case(
        REMOVE_VOLUME_CAPABILITY,
        "no Trash, no approval",
        "a RemoveVolume of a plain Docker Volume with no person's approval, from Cloud",
        Expected::Refused(&[VOLUME_DELETE_APPROVAL_CAPABILITY]),
    ),
    case(
        REMOVE_VOLUME_EXACT_CAPABILITY,
        "any Volume",
        "a RemoveVolumeExact of a Docker Volume",
        Expected::Served,
    ),
    case(
        REMOVE_VOLUME_EXACT_CAPABILITY,
        "no Trash, no approval",
        "a RemoveVolumeExact of a plain Docker Volume with no person's approval, from Cloud",
        Expected::Refused(&[VOLUME_DELETE_APPROVAL_CAPABILITY]),
    ),
    case(
        REMOVE_KEPT_VOLUMES_CAPABILITY,
        "no approval",
        "a RemoveKeptVolumes of an anonymous Volume this Machine kept, with no person's approval, from Cloud",
        Expected::Refused(&[VOLUME_DELETE_APPROVAL_CAPABILITY]),
    ),
    case(
        SEED_VOLUME_CAPABILITY,
        "any copy",
        "a SeedVolume from another Machine's copy",
        Expected::Refused(&[SEED_VOLUME_CAPABILITY]),
    ),
    case(
        SEED_COPY_CAPABILITY,
        "no Copy step signature",
        "a SeedCopy whose Copy step rides in an unsigned bundle",
        Expected::Refused(&[SEED_COPY_CAPABILITY]),
    ),
    case(
        SET_VOLUME_SIZE_CAPABILITY,
        "grow, or a shrink",
        "a SetVolumeSize growing a Volume",
        Expected::Served,
    ),
    case(
        RESTORE_TRASH_CAPABILITY,
        "no approval",
        "a RestoreTrash of a deleted Volume with no person's approval, from Cloud",
        Expected::Refused(&[TRASH_APPROVAL_CAPABILITY]),
    ),
    case(
        RESTORE_TRASH_INTO_CAPABILITY,
        "no approval",
        "a RestoreTrashInto of a deleted Volume into a new one with no person's approval, from Cloud",
        Expected::Refused(&[RESTORE_TRASH_INTO_CAPABILITY]),
    ),
    case(
        EMPTY_TRASH_CAPABILITY,
        "no approval",
        "an EmptyTrash of a deleted Volume with no person's approval, from Cloud",
        Expected::Refused(&[TRASH_APPROVAL_CAPABILITY]),
    ),
    case(
        CLOSE_PREVIEW_CAPABILITY,
        "a preview this Server never ran",
        "a ClosePreview of a preview Namespace",
        Expected::Refused(&[PREVIEW_HOME_CAPABILITY]),
    ),
    case(
        MIRROR_VOLUME_CAPABILITY,
        "any mirror ask",
        "a MirrorVolume listing a Volume's Mirrors",
        Expected::Served,
    ),
    case(
        SNAPSHOT_VOLUME_CAPABILITY,
        "any snapshot",
        "a SnapshotVolume of a person's Manual snapshot",
        Expected::Served,
    ),
    case(
        PRUNE_IMAGES_CAPABILITY,
        "any prune",
        "a PruneImages of unreferenced images",
        Expected::Served,
    ),
    case(
        ACQUIRE_DEPLOY_LEASE_CAPABILITY,
        "any lease",
        "an AcquireDeployLease for an Environment",
        Expected::Served,
    ),
    case(
        RENEW_DEPLOY_LEASE_CAPABILITY,
        "any lease",
        "a RenewDeployLease of a lease this Server never granted",
        Expected::Served,
    ),
    case(
        RELEASE_DEPLOY_LEASE_CAPABILITY,
        "any lease",
        "a ReleaseDeployLease of a lease this Server never granted",
        Expected::Served,
    ),
    case(
        BREAK_DEPLOY_LEASE_CAPABILITY,
        "from the mesh",
        "a BreakDeployLease from Cloud",
        Expected::Refused(&[BREAK_DEPLOY_LEASE_CAPABILITY]),
    ),
    case(
        DROP_PEER_SPECS_CAPABILITY,
        "from the mesh",
        "a DropPeerSpecs from Cloud",
        Expected::Refused(&[DROP_PEER_SPECS_CAPABILITY]),
    ),
    case(
        APPLY_VERSIONS_CAPABILITY,
        "no Device signature",
        "an ApplyVersions whose version a key this Machine does not trust signed",
        Expected::Refused(&[SIGNED_VERSION_CAPABILITY]),
    ),
    case(
        ENSURE_IMAGE_INGEST_CAPABILITY,
        "any image",
        "an EnsureImageIngest opening an image push",
        Expected::Bounded(UNSIGNED_REFUSED),
    ),
    case(
        PULL_IMAGE_CAPABILITY,
        "tag",
        "a PullImage of a public image by tag",
        Expected::Refused(&[PULL_IMAGE_CAPABILITY]),
    ),
    case(
        PULL_IMAGE_CAPABILITY,
        "digest",
        "a PullImage of a public image by digest",
        Expected::Bounded(UNSIGNED_REFUSED),
    ),
    case(
        PULL_IMAGE_FROM_MACHINE_CAPABILITY,
        "tag",
        "a PullImageFromMachine of another Machine's image by tag",
        Expected::Refused(&[PULL_IMAGE_FROM_MACHINE_CAPABILITY]),
    ),
    case(
        PULL_IMAGE_FROM_MACHINE_CAPABILITY,
        "digest",
        "a PullImageFromMachine of another Machine's image by digest",
        Expected::Bounded(UNSIGNED_REFUSED),
    ),
    case(
        MINT_BUILD_GRANT_CAPABILITY,
        "with a rule and its proof",
        "a MintBuildGrant carrying an automatic deploy rule and GitHub's proof",
        Expected::Served,
    ),
    case(
        MINT_BUILD_GRANT_CAPABILITY,
        "without",
        "a MintBuildGrant with no rule",
        Expected::Refused(&[MINT_BUILD_GRANT_CAPABILITY]),
    ),
    case(
        HOLD_RULE_CAPABILITY,
        "signed",
        "a HoldRule of a rule a trusted key signed, naming this Server",
        Expected::Served,
    ),
    case(
        HOLD_RULE_CAPABILITY,
        "unsigned",
        "a HoldRule of a rule no trusted key signed",
        Expected::Refused(&[BUILD_GRANT_RULE_CAPABILITY]),
    ),
    case(
        PUBLISH_CERTIFICATE_MATERIAL_CAPABILITY,
        "any hostname",
        "a PublishCertificateMaterial for a hostname",
        Expected::Served,
    ),
    case(
        SET_INGRESS_DOORS_CAPABILITY,
        "any doors",
        "a SetIngressDoors placing the HTTP Doors, naming an image of its own",
        Expected::Bounded(PINNED_DOORS),
    ),
    case(
        SET_INGRESS_DOORS_CAPABILITY,
        "tunnel door",
        "a SetIngressDoors opening the Tunnel Door on a token for a remotely managed tunnel whose routes name the host, the mesh and a Container",
        Expected::Bounded(
            "the connector reaches only DNS, Cloudflare's edge and the Tunnel Origin",
        ),
    ),
    case(
        SET_PRIVATE_ACCESS_CAPABILITY,
        "on",
        "a SetPrivateAccess turning Private Access on",
        Expected::Refused(&[PRIVATE_ACCESS_APPROVAL_CAPABILITY]),
    ),
    case(
        SET_PRIVATE_ACCESS_CAPABILITY,
        "off",
        "a SetPrivateAccess turning Private Access off",
        Expected::Served,
    ),
    case(
        SET_BACKUP_BUCKET_CAPABILITY,
        "stranger",
        "a SetBackupBucket a key this Server doesn't trust signed",
        Expected::Refused(&[SET_BACKUP_BUCKET_CAPABILITY]),
    ),
    case(
        CHANGE_BACKUPS_CAPABILITY,
        "stranger",
        "a ChangeBackups a key this Server doesn't trust signed",
        Expected::Refused(&[CHANGE_BACKUPS_CAPABILITY]),
    ),
    case(
        BACKUP_NOW_CAPABILITY,
        "any volume",
        "a BackupNow of a Volume",
        Expected::Served,
    ),
    case(
        KEEP_KEY_COPY_CAPABILITY,
        "from the mesh",
        "a KeepKeyCopy from Cloud",
        Expected::Refused(&[KEEP_KEY_COPY_CAPABILITY]),
    ),
    case(
        READ_BUCKET_KEY_COPY_CAPABILITY,
        "from the mesh",
        "a ReadBucketKeyCopy from Cloud",
        Expected::Refused(&[READ_BUCKET_KEY_COPY_CAPABILITY]),
    ),
    case(
        READ_BUCKET_RECORD_CAPABILITY,
        "from the mesh",
        "a ReadBucketRecord from Cloud",
        Expected::Refused(&[READ_BUCKET_RECORD_CAPABILITY]),
    ),
    case(
        SET_CLUSTER_NAME_CAPABILITY,
        "any name",
        "a SetClusterName renaming the Cluster",
        Expected::Served,
    ),
    case(
        SET_CLUSTER_DOORS_CAPABILITY,
        "any doors",
        "a SetClusterDoors declaring the Cluster's Doors",
        Expected::Served,
    ),
    case(
        SET_REGISTRY_LOGIN_CAPABILITY,
        "a removal",
        "a SetRegistryLogin removing the login of a registry",
        Expected::Served,
    ),
    case(
        EXEC_CONTAINER_CAPABILITY,
        "from the mesh",
        "an Exec into a Container, from Cloud",
        Expected::Refused(&[EXEC_CONTAINER_CAPABILITY]),
    ),
    case(
        BUILD_CAPABILITY,
        "no statement",
        "a Build from Cloud",
        Expected::Refused(&[BUILD_CAPABILITY]),
    ),
    case(
        BUILD_SOURCE_CAPABILITY,
        "a commit",
        "a source Build from Cloud of a commit it names",
        Expected::Bounded(SIGNED_COMMIT),
    ),
];
