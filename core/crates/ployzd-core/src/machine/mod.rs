//! Local Machine record persistence and Live Observation operations.

use std::collections::BTreeMap;
#[cfg(test)]
use std::fs;

use ipnet::Ipv4Net;
use ployz_core::{
    ClientKey, DeviceCode, DeviceKey, LocalMachinePhase, Machine, MachineId, ManagementClientLabel,
    PinnedAddresses, RecoverySeed, SelectedEndpoint, WireGuardPublicKey,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::management::ManagementSecret;
use crate::network::WireGuardPrivateKey;

pub(crate) mod profile;
mod record_wire;
use record_wire::LocalMachineRecordWire;

mod ingress;
pub mod local_machine;
mod record_owner;
mod record_watch;
pub(crate) mod store;
pub mod waypost;

pub use record_owner::{RecordOwner, RecordOwnerStopped};
pub use store::EnrollPlan;
#[cfg(test)]
use store::PENDING_RESET_FILE_NAME;
pub use store::{InterruptedReset, Opened};
pub use store::{LocalMachineStore, StoreError};

#[cfg(any(test, feature = "test-support"))]
pub use local_machine::PeerInspect;
pub use local_machine::{
    Admit, AdmittedBy, AdmittedSpec, BackupError, Call, Caller, KeyChangeHeld, RecoveryError,
    RuntimeTelemetry, Scope, SealingError,
};
pub use local_machine::{
    Bound, Cause, Error as LocalMachineError, LocalMachine, LogUnavailable, Recheck, Seen, Tie,
    Work,
};
#[cfg(any(test, feature = "test-support"))]
pub use local_machine::{EnsurePause, EnsurePausePoint, STOP_WITHIN};

/// [`LocalMachineRecord::has_cluster_identity`] for a phase read on its own.
pub(crate) fn has_cluster_identity(phase: &LocalMachinePhase) -> bool {
    matches!(
        phase,
        LocalMachinePhase::Joining | LocalMachinePhase::Participating
    )
}

#[cfg(test)]
mod enrollment_tests;
#[cfg(test)]
mod record_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

/// Founder-only seed for immutable replicated Cluster values.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FoundingCluster {
    /// Cluster IPv4 pool selected by the founder.
    pub network: Ipv4Net,
    /// The Organization's Sealing Key this founder recovers rather than generates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoverySeed>,
    /// What its founding client said granted this founding, kept so Cloud enrollment resumes
    /// only the Cluster its claim founded. Absent when that client, or the daemon, predates 0.3.15.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<ployz_core::FoundingGrant>,
}

/// The founder identifies this installation even if another recovers the same Sealing Key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RosterIdentity {
    pub root: MachineId,
    pub network: Ipv4Net,
}

/// Whether a participating Machine founded the Cluster or joined known peers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "origin", rename_all = "snake_case")]
pub enum ParticipationOrigin {
    /// This Machine founded the Cluster with these immutable values.
    Founder {
        /// Cluster values selected by this founder.
        cluster: FoundingCluster,
    },
    /// This Machine joined the installation named by its sealed answer.
    Join { roster: RosterIdentity },
}

impl ParticipationOrigin {
    fn founding(&self) -> ployz_core::Founding {
        match self {
            Self::Founder { cluster } => match cluster.grant {
                None | Some(ployz_core::FoundingGrant::Unrecognized) => {
                    ployz_core::Founding::Unrecorded
                }
                Some(ployz_core::FoundingGrant::Standalone) => ployz_core::Founding::Standalone,
                Some(ployz_core::FoundingGrant::Claim { claim }) => {
                    ployz_core::Founding::Claim { claim }
                }
            },
            Self::Join { .. } => ployz_core::Founding::Joined,
        }
    }

    fn cluster_network(&self) -> Option<Ipv4Net> {
        match self {
            Self::Founder { cluster } => Some(cluster.network),
            Self::Join { .. } => None,
        }
    }

    fn recovery_seed(&self) -> Option<&RecoverySeed> {
        match self {
            Self::Founder { cluster } => cluster.recovery.as_ref(),
            Self::Join { .. } => None,
        }
    }
}

/// On-disk Local Machine Phase. Each variant owns only that phase's fields.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum LocalMachineBody {
    Uninitialized {
        id: MachineId,
    },
    Joining {
        roster: RosterIdentity,
        machine: Machine,

        /// Joined under the trust its admitting Machine sealed, and still waiting for the
        /// restrictions that Machine answers the confirmation with. It participates only
        /// once `ConfirmJoin` hands them over.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        awaits_restrictions: bool,
    },
    Participating {
        machine: Machine,
        /// Founder or join authority, as one non-contradictory value.
        #[serde(flatten)]
        origin: ParticipationOrigin,
    },
    Resetting {
        prior: Box<LocalMachinePrior>,
    },
}

/// Live body wrapped by Resetting. Cannot itself be Resetting.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum LocalMachinePrior {
    Uninitialized {
        id: MachineId,
    },
    Joining {
        machine: Machine,
    },
    Participating {
        machine: Machine,
        /// Founder or join authority, as one non-contradictory value.
        #[serde(flatten)]
        origin: ParticipationOrigin,
    },
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WaypostSecret([u8; 32]);

impl WaypostSecret {
    #[must_use]
    pub fn public_key(&self) -> ployz_core::WaypostPublicKey {
        ployz_core::WaypostPublicKey(*iroh::SecretKey::from_bytes(&self.0).public().as_bytes())
    }
}

impl std::fmt::Debug for WaypostSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("WaypostSecret([redacted])")
    }
}

/// Persisted local Machine record: a phase-tagged body plus the key material
/// every phase requires.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LocalMachineRecordWire")]
pub struct LocalMachineRecord {
    #[serde(rename = "body_v1")]
    body: LocalMachineBody,
    /// WireGuard private key; required in every phase.
    pub wireguard_private_key: WireGuardPrivateKey,
    /// Management Identity secret; minted when the record is born.
    management_secret: ManagementSecret,
    waypost_secret: WaypostSecret,
    /// Management Client slots by label. An absent label has no slot. Always
    /// written, even when empty, because readers require it.
    management_clients: BTreeMap<ManagementClientLabel, ManagementClientSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wireguard_mtu: Option<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub selected_endpoints: BTreeMap<MachineId, SelectedEndpoint>,
    pinned_addresses: PinnedAddresses,
    /// Where the observe process pushes crash events. Absent means buffer only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    push_target: Option<Url>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory_checkpoint: Option<waypost::directory::Checkpoint>,
    #[serde(skip)]
    history: std::sync::Arc<waypost::directory::Directory>,
    #[serde(skip)]
    journal_active: Vec<Machine>,
    #[serde(skip)]
    conflicts: Vec<Machine>,
    #[serde(skip)]
    had_peers: bool,
    /// Passkeys a Full caller approved here. They approve workflows and rules only and hold no slot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    passkeys: Vec<ployz_core::authority::TrustedPasskey>,
    /// CI and agent keys a person granted here. They sign Service versions inside their scope
    /// and hold no slot. A daemon from before scoped keys ignores them, so it trusts none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    grants: Vec<ployz_core::authority::TrustedGrant>,
    #[serde(default)]
    membership_cluster: Option<ployz_core::SealingPublicKey>,
    #[serde(default)]
    enrollment: Option<ployz_core::EnrollRequest>,
    /// Keys this Machine stopped trusting. Never shrinks, so a removed key is never
    /// trusted here again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed_keys: Vec<ployz_core::authority::KeyRef>,
    /// The keys of `removed_keys` removed as a CI or agent key, so another Member's removal
    /// can tell them from a Device. A key removed before this was kept is in neither.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed_grants: Vec<ployz_core::authority::SigningPublicKey>,
    /// Permanent refusals from a local Forget, verified restrictions or a signed
    /// withdrawal from a trusted Member.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed_members: Vec<RemovedMember>,
    /// Browser and visitor keys a person approved here. Each connects at the scope its
    /// access names until it expires, and signs nothing. A daemon from before them ignores
    /// them, so it admits none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    clients: Vec<ployz_core::authority::TrustedClient>,
    /// Browser and visitor keys this Machine stopped trusting, kept apart from
    /// `removed_keys` so a daemon from before them still reads that list. Never shrinks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed_clients: Vec<ClientKey>,
}

pub(crate) use ployz_core::RemovedMember;
pub use waypost::setting::SettingConflict;
pub(crate) use waypost::setting::{CertificateFingerprint, Declared};

/// Public keys held by one Management Client slot. No secret is persisted.
///
/// Unlike the rest of the record this stays strict: an unrecognized field here
/// is key or secret material this daemon cannot judge, so the record fails closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum ManagementClientSlot {
    /// Tombstone left by Clear, keeping the cleared slot's public keys. They are
    /// never admitted again, so a redial with one learns its removal was confirmed.
    Cleared { was: LiveSlot },
    #[serde(untagged)]
    Live(LiveSlot),
}

/// A slot whose keys the management transport admits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum LiveSlot {
    Pending {
        pending: ClientKey,
    },
    Active {
        accepted: ClientKey,
    },
    Rotating {
        accepted: ClientKey,
        pending: ClientKey,
    },
}

impl LiveSlot {
    fn accepted(self) -> Option<ClientKey> {
        match self {
            Self::Active { accepted } | Self::Rotating { accepted, .. } => Some(accepted),
            Self::Pending { .. } => None,
        }
    }

    fn pending(self) -> Option<ClientKey> {
        match self {
            Self::Pending { pending } | Self::Rotating { pending, .. } => Some(pending),
            Self::Active { .. } => None,
        }
    }

    fn holds(self, remote: &ClientKey) -> bool {
        self.accepted().as_ref() == Some(remote) || self.pending().as_ref() == Some(remote)
    }
}

impl ManagementClientSlot {
    fn live(self) -> Option<LiveSlot> {
        match self {
            Self::Live(slot) => Some(slot),
            Self::Cleared { .. } => None,
        }
    }

    fn accepted(self) -> Option<ClientKey> {
        self.live().and_then(LiveSlot::accepted)
    }

    fn pending(self) -> Option<ClientKey> {
        self.live().and_then(LiveSlot::pending)
    }

    /// Whether this tombstone holds `remote`.
    fn clears(self, remote: &ClientKey) -> bool {
        matches!(self, Self::Cleared { was } if was.holds(remote))
    }
}

impl LocalMachineRecord {
    /// Whether any Management Client slot holds an accepted or pending key.
    #[must_use]
    pub fn has_management_clients(&self) -> bool {
        self.management_clients().next().is_some()
    }

    /// Labels of the Management Client slots holding an accepted or pending key;
    /// Cleared tombstones are not listed.
    pub fn management_clients(&self) -> impl Iterator<Item = &ManagementClientLabel> {
        self.management_clients
            .iter()
            .filter(|(_, slot)| slot.live().is_some())
            .map(|(label, _)| label)
    }

    #[must_use]
    pub fn passkeys(&self) -> &[ployz_core::authority::TrustedPasskey] {
        &self.passkeys
    }

    #[must_use]
    pub fn grants(&self) -> &[ployz_core::authority::TrustedGrant] {
        &self.grants
    }

    /// Every key this Machine trusts, from its own record: its Devices, its passkeys and
    /// its grants, read fresh at each call.
    #[must_use]
    pub fn trusted_keys(&self) -> ployz_core::authority::TrustedKeys {
        ployz_core::authority::TrustedKeys::new(
            self.devices(),
            self.passkeys.clone(),
            self.grants.clone(),
        )
    }

    /// Keys of the approved Devices: accepted slots whose `device-` label names their key,
    /// and that no grant holds, so a CI or agent key never reads as a Device.
    pub fn devices(&self) -> impl Iterator<Item = DeviceKey> + '_ {
        self.management_clients.iter().filter_map(|(label, slot)| {
            let key = DeviceKey::from_bytes(*slot.accepted()?.as_bytes());
            let granted = self.grants.iter().any(|held| held.grant.key == key.into());
            (DeviceCode::named_by(label) == Some(key.code()) && !granted).then_some(key)
        })
    }

    /// The active assignments at the last local commit, ordered by ID.
    #[must_use]
    pub fn assignments(&self) -> &[Machine] {
        if self
            .cluster_machine()
            .is_some_and(|own| self.has_assignment(own))
        {
            &self.journal_active
        } else {
            &[]
        }
    }

    /// Disputed and isolated Servers can still hold Volumes, but cannot take traffic.
    pub(crate) fn unroutable_members(&self) -> impl Iterator<Item = MachineId> {
        let isolated = if self.assignments().is_empty() {
            self.journal_active.as_slice()
        } else {
            &[]
        };
        self.conflicts()
            .chain(isolated)
            .map(|row| row.id)
            .chain(self.warned_rivals())
    }

    /// Disputed holders remain visible for name disambiguation and Volume accounting.
    pub fn conflicts(&self) -> impl Iterator<Item = &Machine> {
        self.conflicts
            .chunk_by(|a, b| a.id == b.id)
            .filter_map(|rows| rows.first())
    }

    /// Whether this journal has held another Server, including a withdrawn one.
    #[must_use]
    pub fn ever_had_peers(&self) -> bool {
        self.had_peers
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_assignments_for_test(&mut self, mut machines: Vec<Machine>) {
        machines.sort_by_key(|row| row.id);
        self.had_peers |= machines.iter().any(|row| row.id != self.id());
        self.journal_active = machines;
        self.merge_removals(&[]);
    }

    /// A profile can describe only an existing assignment with the same binding.
    #[must_use]
    pub fn accepts_machine(&self, machine: &Machine) -> bool {
        !self.assignments().is_empty() && self.has_assignment(machine)
    }

    fn has_assignment(&self, machine: &Machine) -> bool {
        self.journal_active
            .binary_search_by_key(&machine.id, |row| row.id)
            .ok()
            .and_then(|index| self.journal_active.get(index))
            .is_some_and(|assigned| ployz_core::authority::Member::from(assigned) == machine.into())
    }

    /// The Cluster's Sealing public key this Machine enrolled under. Recovery and Share
    /// accept only the key behind it, and nothing replaces it.
    #[must_use]
    pub fn membership_cluster(&self) -> Option<ployz_core::SealingPublicKey> {
        self.membership_cluster
    }

    #[must_use]
    pub fn removed_keys(&self) -> &[ployz_core::authority::KeyRef] {
        &self.removed_keys
    }

    /// The keys this Machine removed for good as CI or agent keys.
    #[must_use]
    pub fn removed_grants(&self) -> &[ployz_core::authority::SigningPublicKey] {
        &self.removed_grants
    }

    #[must_use]
    pub fn removed_members(&self) -> &[RemovedMember] {
        &self.removed_members
    }

    /// Whether this disk enrolled: it joins or participates, or names the enrollment it
    /// took, also while resetting.
    #[must_use]
    pub fn enrolled(&self) -> bool {
        self.enrollment.is_some()
            || matches!(
                self.body.live(),
                LiveParts::Joining { .. } | LiveParts::Participating { .. }
            )
    }

    /// Whether this Machine removed `key` for good.
    #[must_use]
    pub fn removes_key(&self, key: &ployz_core::authority::KeyRef) -> bool {
        self.removed_keys.contains(key)
    }

    /// Whether this Machine saw the Member with `id`, or with WireGuard key `public_key`,
    /// removed.
    #[must_use]
    pub fn removes_member(&self, id: MachineId, public_key: Option<WireGuardPublicKey>) -> bool {
        ployz_decide::member_removal::removes_member(&self.removed_members, id, public_key)
    }

    fn merge_removals(&mut self, incoming: &[RemovedMember]) {
        let mut bindings = self
            .journal_active
            .iter()
            .chain(&self.conflicts)
            .map(Into::into)
            .collect();
        ployz_decide::member_removal::merge(&mut self.removed_members, &mut bindings, incoming);
        if bindings.len() != self.journal_active.len() + self.conflicts.len() {
            let retained = |row: &Machine| {
                !ployz_decide::member_removal::removes_member(
                    &self.removed_members,
                    row.id,
                    Some(row.public_key),
                )
            };
            self.journal_active.retain(retained);
            self.conflicts.retain(retained);
        }
    }

    /// The unique active assignment for this management address.
    pub(crate) fn member_at(&self, address: &ployz_core::ManagementAddress) -> Option<&Machine> {
        let mut matching = self
            .assignments()
            .iter()
            .filter(|machine| machine.management_address() == *address);
        let member = matching.next()?;
        matching.next().is_none().then_some(member)
    }

    /// Whether `remote` is a key some Clear left in a tombstone.
    #[must_use]
    pub fn clears_management_client(&self, remote: &ClientKey) -> bool {
        self.management_clients
            .values()
            .any(|slot| slot.clears(remote))
    }

    /// Public key `label` currently has accepted by the management transport.
    #[must_use]
    pub fn accepted_client(&self, label: &ManagementClientLabel) -> Option<ClientKey> {
        self.management_clients
            .get(label)
            .and_then(|slot| slot.accepted())
    }

    /// Public key `label` has awaiting an authenticated handover.
    #[must_use]
    pub fn pending_client(&self, label: &ManagementClientLabel) -> Option<ClientKey> {
        self.management_clients
            .get(label)
            .and_then(|slot| slot.pending())
    }

    /// Whether `remote` is any slot's accepted key, or a browser or visitor key live on
    /// this Machine's clock, so it may run operational RPCs.
    #[must_use]
    pub fn accepts_management_client(&self, remote: &ClientKey) -> bool {
        self.management_clients
            .values()
            .any(|slot| slot.accepted().as_ref() == Some(remote))
            || self.live_client(remote).is_some()
    }

    #[must_use]
    pub fn clients(&self) -> &[ployz_core::authority::TrustedClient] {
        &self.clients
    }

    /// The browser or visitor key `remote`, while it is live on this Machine's clock.
    #[must_use]
    pub fn live_client(&self, remote: &ClientKey) -> Option<&ployz_core::authority::TrustedClient> {
        self.clients
            .iter()
            .find(|client| client.key == *remote)
            .filter(|client| client.live_at(ployz_core::authority::Timestamp::now()))
    }

    /// When the browser or visitor key `remote` stops connecting, or `None` for any other.
    #[must_use]
    pub fn client_expires_at(
        &self,
        remote: &ClientKey,
    ) -> Option<ployz_core::authority::Timestamp> {
        self.clients
            .iter()
            .find(|client| client.key == *remote)
            .map(|client| client.expires_at)
    }

    /// Stop trusting the browser or visitor key `key` for good.
    fn forget_client(&mut self, key: ClientKey) {
        self.clients.retain(|client| client.key != key);
        if !self.removed_clients.contains(&key) {
            self.removed_clients.push(key);
        }
    }

    /// Whether any Management Client slot holds `remote`, accepted, pending or cleared.
    pub(crate) fn slot_holds(&self, remote: &ClientKey) -> bool {
        self.management_clients.values().any(|slot| {
            slot.accepted().as_ref() == Some(remote)
                || slot.pending().as_ref() == Some(remote)
                || slot.clears(remote)
        })
    }

    #[must_use]
    pub fn pending_label(&self, remote: &ClientKey) -> Option<&ManagementClientLabel> {
        self.management_clients
            .iter()
            .find(|(_, slot)| slot.pending().as_ref() == Some(remote))
            .map(|(label, _)| label)
    }

    #[must_use]
    pub fn accepted_label(&self, remote: &ClientKey) -> Option<&ManagementClientLabel> {
        self.management_clients
            .iter()
            .find(|(_, slot)| slot.accepted().as_ref() == Some(remote))
            .map(|(label, _)| label)
    }

    /// What `remote` may call: a browser or visitor key's scope while it is live, else the
    /// widest scope of any slot holding it as its accepted or pending key, or `None` when
    /// neither holds it.
    #[must_use]
    pub fn management_scope(&self, remote: &ClientKey) -> Option<ployz_core::ManagementScope> {
        if self.clients.iter().any(|client| client.key == *remote) {
            return self
                .live_client(remote)
                .map(|client| client.access.scope().into());
        }
        let held = self.management_clients.values().any(|slot| {
            slot.accepted().as_ref() == Some(remote) || slot.pending().as_ref() == Some(remote)
        });
        held.then(|| {
            if self.trusted_keys().full(remote) {
                ployz_core::ManagementScope::Full
            } else {
                ployz_core::ManagementScope::Operator
            }
        })
    }

    /// Whether `remote` is any slot's accepted or pending key, so it may connect.
    #[must_use]
    pub fn admits_management_client(&self, remote: &ClientKey) -> bool {
        self.accepts_management_client(remote) || self.pending_label(remote).is_some()
    }
}

/// The fields the three live phases share, borrowed from a Body or its Prior.
/// A Resetting Machine reads them through the phase it left.
#[derive(Clone, Copy)]
enum LiveParts<'a> {
    Uninitialized {
        id: MachineId,
    },
    Joining {
        machine: &'a Machine,
    },
    Participating {
        machine: &'a Machine,
        origin: &'a ParticipationOrigin,
    },
}

impl<'a> LiveParts<'a> {
    fn id(self) -> MachineId {
        match self {
            Self::Uninitialized { id } => id,
            Self::Joining { machine, .. } | Self::Participating { machine, .. } => machine.id,
        }
    }

    fn machine(self) -> Option<&'a Machine> {
        match self {
            Self::Uninitialized { .. } => None,
            Self::Joining { machine, .. } | Self::Participating { machine, .. } => Some(machine),
        }
    }

    fn cluster_network(self) -> Option<Ipv4Net> {
        match self {
            Self::Participating { origin, .. } => origin.cluster_network(),
            Self::Uninitialized { .. } | Self::Joining { .. } => None,
        }
    }
}

impl LocalMachinePrior {
    fn live(&self) -> LiveParts<'_> {
        match self {
            Self::Uninitialized { id } => LiveParts::Uninitialized { id: *id },
            Self::Joining { machine } => LiveParts::Joining { machine },
            Self::Participating { machine, origin } => LiveParts::Participating { machine, origin },
        }
    }
}

impl LocalMachineBody {
    /// The live phase's shared fields, or those of the phase a Resetting Machine left.
    fn live(&self) -> LiveParts<'_> {
        match self {
            Self::Uninitialized { id } => LiveParts::Uninitialized { id: *id },
            Self::Joining { machine, .. } => LiveParts::Joining { machine },
            Self::Participating { machine, origin } => LiveParts::Participating { machine, origin },
            Self::Resetting { prior } => prior.live(),
        }
    }

    fn id(&self) -> MachineId {
        self.live().id()
    }

    fn phase(&self) -> LocalMachinePhase {
        match self {
            Self::Uninitialized { .. } => LocalMachinePhase::Uninitialized,
            Self::Joining { .. } => LocalMachinePhase::Joining,
            Self::Participating { .. } => LocalMachinePhase::Participating,
            Self::Resetting { .. } => LocalMachinePhase::Resetting,
        }
    }

    fn machine(&self) -> Option<&Machine> {
        self.live().machine()
    }

    fn cluster_network(&self) -> Option<Ipv4Net> {
        self.live().cluster_network()
    }

    fn recovery_seed(&self) -> Option<&RecoverySeed> {
        match self {
            Self::Participating { origin, .. } => origin.recovery_seed(),
            Self::Uninitialized { .. } | Self::Joining { .. } | Self::Resetting { .. } => None,
        }
    }

    fn into_prior(self) -> LocalMachinePrior {
        match self {
            Self::Uninitialized { id } => LocalMachinePrior::Uninitialized { id },
            Self::Joining { machine, .. } => LocalMachinePrior::Joining { machine },
            Self::Participating { machine, origin } => {
                LocalMachinePrior::Participating { machine, origin }
            }
            Self::Resetting { .. } => {
                unreachable!("prepare_reset rejects an already resetting Machine")
            }
        }
    }
}

fn check_contacts(
    machine: &Machine,
    approval: &ployz_core::authority::JoinApproval,
) -> Result<(), StoreError> {
    let [entry] = approval.admitting_machines.as_slice() else {
        return Err(StoreError::MissingPeers);
    };
    if ployz_core::authority::Member::from(&approval.machine) != machine.into()
        || !approval.bootstrap.iter().any(|peer| peer.id == *entry)
        || approval.bootstrap.iter().any(|peer| peer.id == machine.id)
    {
        return Err(StoreError::MissingPeers);
    }
    Ok(())
}

impl LocalMachineRecord {
    /// Admit a local lifecycle body whose advertised identity matches its key.
    ///
    /// # Errors
    ///
    /// Rejects mismatched keys, empty local endpoints, and empty join bootstrap peers,
    /// including a Resetting record's retained prior state.
    pub fn parse(
        body: LocalMachineBody,
        wireguard_private_key: WireGuardPrivateKey,
        waypost_secret: WaypostSecret,
    ) -> Result<Self, StoreError> {
        Self::with_keys(
            body,
            wireguard_private_key,
            ManagementSecret::generate(),
            waypost_secret,
        )
    }

    fn with_keys(
        body: LocalMachineBody,
        wireguard_private_key: WireGuardPrivateKey,
        management_secret: ManagementSecret,
        waypost_secret: WaypostSecret,
    ) -> Result<Self, StoreError> {
        if let Some(machine) = body.machine() {
            if machine.public_key != wireguard_private_key.public_key()
                || machine.waypost_key != waypost_secret.public_key()
            {
                return Err(StoreError::KeyMismatch);
            }
            if machine.advertised_endpoints.is_empty() {
                return Err(StoreError::MissingEndpoints);
            }
            if body.cluster_network().is_none() {
                let approved = machine
                    .join_approval
                    .as_ref()
                    .and_then(|signed| signed.open().ok())
                    .ok_or(StoreError::MissingPeers)?;
                check_contacts(machine, &approved)?;
            }
        }
        Ok(Self {
            body,
            wireguard_private_key,
            management_secret,
            waypost_secret,
            management_clients: BTreeMap::new(),
            wireguard_mtu: None,
            selected_endpoints: BTreeMap::new(),
            pinned_addresses: PinnedAddresses::default(),
            push_target: None,
            directory_checkpoint: None,
            history: Default::default(),
            journal_active: Vec::new(),
            conflicts: Vec::new(),
            had_peers: false,
            passkeys: Vec::new(),
            grants: Vec::new(),
            membership_cluster: None,
            enrollment: None,
            removed_keys: Vec::new(),
            removed_grants: Vec::new(),
            removed_members: Vec::new(),
            clients: Vec::new(),
            removed_clients: Vec::new(),
        })
    }

    /// Whether this record is one a Machine's first write makes: Uninitialized, with only
    /// its own ID and keys, and every other field as a new record leaves it.
    pub(crate) fn is_new(&self) -> bool {
        matches!(self.body, LocalMachineBody::Uninitialized { .. })
            && Self::with_keys(
                self.body.clone(),
                self.wireguard_private_key.clone(),
                self.management_secret.clone(),
                self.waypost_secret.clone(),
            )
            .is_ok_and(|new| *self == new)
    }

    #[must_use]
    pub fn pinned_addresses(&self) -> PinnedAddresses {
        self.pinned_addresses
    }

    /// Where the observe process pushes crash events, if Cloud set one.
    #[must_use]
    pub fn push_target(&self) -> Option<&Url> {
        self.push_target.as_ref()
    }

    /// Whether this Machine has joined or founded a Cluster, which `Joining` and
    /// `Participating` both hold and `Resetting` no longer does, though its record still
    /// names a Machine.
    #[must_use]
    pub fn has_cluster_identity(&self) -> bool {
        has_cluster_identity(&self.phase())
    }

    fn roster(&self) -> Option<RosterIdentity> {
        match &self.body {
            LocalMachineBody::Participating {
                machine,
                origin: ParticipationOrigin::Founder { cluster },
            } => Some(RosterIdentity {
                root: machine.id,
                network: cluster.network,
            }),
            LocalMachineBody::Joining { roster, .. }
            | LocalMachineBody::Participating {
                origin: ParticipationOrigin::Join { roster, .. },
                ..
            } => Some(*roster),
            LocalMachineBody::Uninitialized { .. } | LocalMachineBody::Resetting { .. } => None,
        }
    }

    pub(crate) fn roster_root(&self) -> Option<MachineId> {
        self.roster().map(|roster| roster.root)
    }

    pub(crate) fn roster_network(&self) -> Option<Ipv4Net> {
        self.roster().map(|roster| roster.network)
    }

    /// This Machine, while it has a Cluster identity.
    #[must_use]
    pub(crate) fn cluster_machine(&self) -> Option<&Machine> {
        self.machine().filter(|_| self.has_cluster_identity())
    }

    /// Admit work that runs only in a Cluster this Machine has joined.
    ///
    /// # Errors
    /// Returns [`LocalMachineError::NotParticipating`] in any other phase, `Joining` too.
    pub(crate) fn require_participating(&self) -> Result<(), LocalMachineError> {
        if self.phase() != LocalMachinePhase::Participating {
            return Err(LocalMachineError::NotParticipating);
        }
        if self.assignments().is_empty() {
            return Err(LocalMachineError::DirectoryUnavailable);
        }
        Ok(())
    }

    #[must_use]
    pub fn management_secret(&self) -> &ManagementSecret {
        &self.management_secret
    }

    /// Inspect phase-specific fields without changing lifecycle or key identity.
    #[must_use]
    pub fn body(&self) -> &LocalMachineBody {
        &self.body
    }

    /// How this Machine came to its Cluster; only a Participating Machine has an answer.
    #[must_use]
    pub fn founding(&self) -> ployz_core::Founding {
        match &self.body {
            LocalMachineBody::Participating { origin, .. } => origin.founding(),
            LocalMachineBody::Uninitialized { .. }
            | LocalMachineBody::Joining { .. }
            | LocalMachineBody::Resetting { .. } => ployz_core::Founding::Unrecorded,
        }
    }

    #[must_use]
    pub fn waypost_key(&self) -> ployz_core::WaypostPublicKey {
        self.waypost_secret.public_key()
    }

    /// Private material corresponding to the local advertised public key.
    #[must_use]
    pub fn private_key(&self) -> &WireGuardPrivateKey {
        &self.wireguard_private_key
    }

    /// Durable identity of this local Machine.
    #[must_use]
    pub fn id(&self) -> MachineId {
        self.body.id()
    }

    #[must_use]
    pub fn phase(&self) -> LocalMachinePhase {
        self.body.phase()
    }

    /// Advertised Machine when this phase owns one.
    #[must_use]
    pub fn machine(&self) -> Option<&Machine> {
        self.body.machine()
    }

    /// This Machine's own enrollment facts, as lifecycle refusals report them.
    #[must_use]
    pub fn now(&self) -> ployz_core::MachineNow {
        ployz_core::MachineNow {
            id: self.id(),
            phase: self.phase(),
            machine: self.machine().cloned(),
        }
    }

    /// Cluster IPv4 pool when this participating Machine has one.
    #[must_use]
    pub fn cluster_network(&self) -> Option<Ipv4Net> {
        self.body.cluster_network()
    }

    /// The Sealing Key this founder waits to recover, when it founded without one.
    #[must_use]
    pub fn recovery_seed(&self) -> Option<&RecoverySeed> {
        self.body.recovery_seed()
    }

    /// Join traffic waits for the sealed restrictions and exact witnessed assignment.
    #[must_use]
    pub fn join_assignment_ready(&self) -> bool {
        matches!(self.body(),LocalMachineBody::Joining { machine, awaits_restrictions, .. }
            if ployz_decide::member_removal::ready(!*awaits_restrictions,self.accepts_machine(machine)))
    }

    fn into_resetting(self) -> Self {
        Self {
            body: LocalMachineBody::Resetting {
                prior: Box::new(self.body.into_prior()),
            },
            // Reset has no live directory. Reopening this record skips journal replay.
            history: Default::default(),
            journal_active: Vec::new(),
            conflicts: Vec::new(),
            had_peers: false,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_reset_does_not_change_phase_until_commit() {
        let data_dir = std::env::temp_dir().join(format!(
            "ployzd-prepared-reset-{}",
            ployz_core::MachineId::random()
        ));
        let mut store = LocalMachineStore::open(&data_dir).unwrap();
        let prepared = store.prepare_reset().unwrap();

        assert_eq!(store.record().phase(), LocalMachinePhase::Uninitialized);
        assert!(data_dir.join(PENDING_RESET_FILE_NAME).exists());
        drop(prepared);
        assert!(!data_dir.join(PENDING_RESET_FILE_NAME).exists());

        let missing = store.prepare_reset().unwrap();
        fs::remove_file(data_dir.join(PENDING_RESET_FILE_NAME)).unwrap();
        assert!(missing.commit(&mut store).is_err());
        assert_eq!(store.record().phase(), LocalMachinePhase::Uninitialized);

        let prepared = store.prepare_reset().unwrap();
        store
            .persist_selected_endpoints([(
                MachineId::random(),
                SelectedEndpoint(std::net::SocketAddr::from(([192, 0, 2, 4], 51820))),
            )])
            .unwrap();
        prepared.commit(&mut store).unwrap();
        assert_eq!(store.record().phase(), LocalMachinePhase::Resetting);
        drop(store);
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn a_commit_recreates_a_missing_record_file() {
        let data_dir = std::env::temp_dir().join(format!(
            "ployzd-commit-recreates-record-{}",
            ployz_core::MachineId::random()
        ));
        let mut store = LocalMachineStore::open(&data_dir).unwrap();
        let id = store.record().id();
        let label = ManagementClientLabel::parse("cloud").unwrap();
        let pending = ClientKey::from_bytes([5; 32]);
        store
            .stage_management_client(label.clone(), pending)
            .unwrap();

        fs::remove_file(data_dir.join(store::STATE_FILE_NAME)).unwrap();
        store.stage_management_client(label, pending).unwrap();
        drop(store);

        assert_eq!(
            LocalMachineStore::open(&data_dir).unwrap().record().id(),
            id
        );
        fs::remove_dir_all(data_dir).unwrap();
    }
}
