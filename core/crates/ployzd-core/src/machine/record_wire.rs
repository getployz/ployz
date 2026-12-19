//! Admit persisted Local Machine records before exposing lifecycle state.

use super::{
    LocalMachineBody, LocalMachineRecord, ManagementClientSlot, StoreError, WireGuardPrivateKey,
};
use crate::management::ManagementSecret;
use ployz_core::{MachineId, ManagementClientLabel, PinnedAddresses, SelectedEndpoint};
use reqwest::Url;
use serde::Deserialize;
use std::collections::BTreeMap;

/// Untrusted persisted input; only checked conversion admits a local record.
#[derive(Deserialize)]
pub(super) struct LocalMachineRecordWire {
    body_v1: LocalMachineBody,
    #[serde(default, rename = "body")]
    _reject_legacy_body: (),
    wireguard_private_key: WireGuardPrivateKey,
    management_secret: ManagementSecret,
    waypost_secret: super::WaypostSecret,
    /// Required: a record without it predates Management Clients, and reading it
    /// as "no slots" would silently forget every admitted key.
    management_clients: BTreeMap<ManagementClientLabel, ManagementClientSlot>,
    #[serde(default)]
    wireguard_mtu: Option<u32>,
    #[serde(default)]
    selected_endpoints: BTreeMap<MachineId, SelectedEndpoint>,
    pinned_addresses: PinnedAddresses,
    push_target: Option<Url>,
    #[serde(default)]
    directory_checkpoint: Option<super::waypost::directory::Checkpoint>,
    /// Read one by one in [`readable`], so an entry a newer daemon wrote never
    /// stops the record from loading.
    #[serde(default)]
    passkeys: Vec<serde_json::Value>,
    /// Read one by one in [`readable`], so an entry a newer daemon wrote never stops the
    /// record from loading, and trusts nothing here.
    #[serde(default)]
    grants: Vec<serde_json::Value>,
    #[serde(default)]
    membership_cluster: Option<ployz_core::SealingPublicKey>,
    #[serde(default)]
    enrollment: Option<ployz_core::EnrollRequest>,
    #[serde(default)]
    removed_keys: Vec<ployz_core::authority::KeyRef>,
    #[serde(default)]
    removed_grants: Vec<ployz_core::authority::SigningPublicKey>,
    #[serde(default)]
    removed_members: Vec<super::RemovedMember>,
    /// Read one by one in [`readable`], as `grants` are.
    #[serde(default)]
    clients: Vec<serde_json::Value>,
    #[serde(default)]
    removed_clients: Vec<ployz_core::ClientKey>,
}

impl TryFrom<LocalMachineRecordWire> for LocalMachineRecord {
    type Error = StoreError;

    fn try_from(wire: LocalMachineRecordWire) -> Result<Self, Self::Error> {
        let mut record = Self::with_keys(
            wire.body_v1,
            wire.wireguard_private_key,
            wire.management_secret,
            wire.waypost_secret,
        )?;
        record.management_clients = wire.management_clients;
        record.wireguard_mtu = wire.wireguard_mtu;
        record.selected_endpoints = wire.selected_endpoints;
        record.pinned_addresses = wire.pinned_addresses;
        record.push_target = wire.push_target;
        record.directory_checkpoint = wire.directory_checkpoint;
        record.passkeys = readable(wire.passkeys, "trusted passkey");
        record.grants = readable(wire.grants, "CI or agent key");
        record.membership_cluster = wire.membership_cluster;
        record.enrollment = wire.enrollment;
        record.removed_keys = wire.removed_keys;
        record.removed_grants = wire.removed_grants;
        record.removed_members = wire.removed_members;
        record.clients = readable(wire.clients, "browser or visitor key");
        record.removed_clients = wire.removed_clients;
        Ok(record)
    }
}

/// The trusted keys of one list this daemon can read. One it can't, such as a passkey with
/// an algorithm a newer daemon added or a grant with a field it doesn't know, is logged and
/// left out: it approves nothing here, and the next save drops it.
fn readable<T: serde::de::DeserializeOwned>(
    entries: Vec<serde_json::Value>,
    what: &'static str,
) -> Vec<T> {
    entries
        .into_iter()
        .filter_map(|entry| match serde_json::from_value(entry) {
            Ok(trusted) => Some(trusted),
            Err(_) => {
                tracing::warn!("skipped a {what} this daemon can't read");
                None
            }
        })
        .collect()
}
