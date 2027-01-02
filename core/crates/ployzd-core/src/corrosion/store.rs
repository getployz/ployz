//! Replicated publication, subscriptions, and observer-relative reads.

pub(super) mod crsql;
mod decode;
mod rows;
pub(super) mod tombstone;
pub(crate) use decode::decode_machine_row;
use decode::{
    INCOMPLETE_JSON_DOCUMENT, RowPolicy, actor_id, decode_container, decode_machine,
    decode_observations, decode_volume, id_and_json, is_incomplete_document, text,
};
pub(crate) use rows::{RowTable, TableChange, TableRows};
use tombstone::Tombstone;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ipnet::Ipv4Net;
use ployz_core::{
    CERTIFICATE_POLICY_CLUSTER_KEY, CertificateHost, ClusterName, ClusterRoute, ContainerId,
    ContainerKind, ContainerObservation, DockerVolume, DockerVolumeId, DockerVolumeName,
    IngressDoors, IngressHost, IssuanceClock, KeptNames, Machine, MachineId, QualifiedService,
    RecoverySeed, SIGNED_SERVICE_KEY_PREFIX, SealingPublicKey,
    authority::{BucketApproval, GrantDigest, RecordDigest, SessionWitness, Timestamp},
    signed_service_key,
};
use serde_json::json;

use super::{
    ApiClient, CertificateChallenge, CertificateMaterial, CertificateRow, Error, Statement,
    Subscription,
};
use crate::machine::{LocalMachineBody, LocalMachineError, LocalMachineRecord, RecordOwner};

/// The Cluster's declared Doors as this replica holds them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DeclaredDoors {
    Undeclared,
    Declared(IngressDoors),
    /// Not JSON, not a set of Doors, or a Door this release doesn't know.
    Unreadable,
}

impl DeclaredDoors {
    fn parse(stored: Option<&str>) -> Self {
        match stored {
            None => Self::Undeclared,
            Some(stored) => {
                ployz_core::declared_doors(stored).map_or(Self::Unreadable, Self::Declared)
            }
        }
    }

    /// The declaration readers follow. An unreadable one reads as undeclared, so
    /// readers infer the Doors from what runs, never Public from a bad value.
    pub(crate) fn followed(&self) -> Option<IngressDoors> {
        match self {
            Self::Declared(doors) => Some(doors.clone()),
            Self::Undeclared | Self::Unreadable => None,
        }
    }
}

#[derive(Clone)]
pub struct ReplicatedStore {
    api: ApiClient,
    authority: Option<RecordOwner>,
    machine_publication: Arc<tokio::sync::Mutex<()>>,
    certificates: Arc<super::certificate::DecodedCertificates>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RuntimeOverlay {
    pub(crate) building: bool,
    pub(crate) storage: Option<ployz_core::StorageReading>,
    pub(crate) docker_disk: Option<ployz_core::DockerDiskFlags>,
    pub(crate) health: Option<ployz_core::MachineHealth>,
    pub(crate) host_posture: Option<ployz_core::HostPosture>,
    pub(crate) sealing: Option<ployz_core::Sealing>,
}

pub struct MachinePublicationGuard<'a> {
    store: &'a ReplicatedStore,
    _guard: tokio::sync::MutexGuard<'a, ()>,
}

impl MachinePublicationGuard<'_> {
    /// Persist catch-up completion while this publication guard is held.
    ///
    /// Returns `false` when the record was not joining, so nothing changed.
    ///
    /// # Errors
    ///
    /// Returns [`LocalMachineError::RecordOwner`] when the record owner has stopped
    /// and [`LocalMachineError::Store`] when the record cannot be written.
    pub(crate) async fn complete_catch_up(
        &self,
        local: &RecordOwner,
    ) -> Result<bool, LocalMachineError> {
        let completed = local
            .mutate(|store| {
                if !matches!(store.record().body(), LocalMachineBody::Joining { .. }) {
                    return Ok(false);
                }
                store.complete_catch_up().map(|()| true)
            })
            .await??;
        Ok(completed)
    }

    pub async fn publish(&self, machine: &Machine) -> Result<(), Error> {
        self.store.publish_local_machine_unlocked(machine).await
    }

    /// Store a Register's row, as [`registration_upsert`] decides, and return the row
    /// it sent. The call succeeds whether the row was written, kept, or held back by a
    /// forget, and nothing tells the caller which: the returned row isn't read back, so
    /// a kept row is not the one returned.
    ///
    /// The Entry refuses a Register of a Server it holds removed, or whose row the store
    /// shows deleted, before it gets here. The write checks again, so a delete that reaches
    /// this store in between still wins: a Register never writes a row this store deleted,
    /// and never takes back a forget. A row a Register kept carries the mark, which outside
    /// tests only a publish of [`publishable_machine`] writes, and that row names a
    /// Management Identity. So forgetting a kept row leaves `forgotten:<identity>`, which
    /// the #2927 fence reads, and a joined Server that was forgotten is still not listed
    /// again (#3613).
    pub(crate) async fn register(&self, machine: Machine) -> Result<Machine, Error> {
        let row = RegisterRow::new(machine);
        self.store.api.execute([registration_upsert(&row)?]).await?;
        Ok(row.0)
    }

    pub(crate) async fn remove(&self, machine_id: &MachineId) -> Result<(), Error> {
        self.store.api.execute(removal(machine_id)).await
    }

    /// Say in `machine_id`'s row that it is leaving, or take that back, for a deploy
    /// that plans the Ingress Proxy and checks it (#3277). An update in place: a row
    /// the Cluster already forgot stays gone rather than coming back marked.
    pub(crate) async fn mark_leaving(
        &self,
        machine_id: &MachineId,
        leaving: bool,
    ) -> Result<(), Error> {
        let statement = if leaving {
            "UPDATE machines SET info = json_set(info, '$.runtime.leaving', json('true')) WHERE id = ?"
        } else {
            "UPDATE machines SET info = json_remove(info, '$.runtime.leaving') WHERE id = ?"
        };
        self.store
            .api
            .execute([Statement::new(statement, [json!(machine_id)])])
            .await
    }

    /// Remove a Machine another Machine forgot, leaving a tombstone so no publish of
    /// its own lists it again. A row with a Management Identity leaves one keyed by
    /// that identity, so the forgotten Machine can learn it was forgotten (#2927). A
    /// row without one, such as a Registered row, leaves `forgotten-id:<id>`. That key
    /// is outside the `forgotten:` prefix older daemons' guards read, so an older
    /// Machine lists the id again as before. One transaction, so no reader sees the
    /// row gone and the tombstone absent.
    pub(crate) async fn forget(&self, machine_id: &MachineId) -> Result<(), Error> {
        self.store.api.execute(forget_statements(machine_id)).await
    }

    pub(crate) async fn local_containers(
        &self,
        machine_id: &MachineId,
    ) -> Result<LocalContainerSnapshot, Error> {
        self.store.local_containers(machine_id).await
    }

    pub(crate) async fn apply_container_rows(
        &self,
        machine_id: &MachineId,
        deletions: &[ContainerId],
        upserts: &[ContainerObservation],
    ) -> Result<(), Error> {
        if upserts
            .iter()
            .any(|observation| &observation.machine_id != machine_id)
        {
            return Err(Error::Protocol(
                "local container reconciliation crossed Machine authority".into(),
            ));
        }
        let mut statements = deletions
            .iter()
            .map(|id| {
                Statement::new(
                    "DELETE FROM containers WHERE id = ? AND machine_id = ?",
                    [json!(id), json!(machine_id)],
                )
            })
            .collect::<Vec<_>>();
        for observation in upserts {
            statements.push(container_upsert(observation)?);
            // In the same transaction, so no replica holds a signed copy without its name.
            if observation.kind == ContainerKind::ServiceContainer && observation.signed() {
                statements.push(signed_service_insert(&observation.identity()));
            }
        }
        if !statements.is_empty() {
            self.store.api.execute(statements).await?;
        }
        Ok(())
    }

    pub(crate) async fn local_volumes(
        &self,
        machine_id: &MachineId,
    ) -> Result<LocalVolumeSnapshot, Error> {
        self.store.local_volumes(machine_id).await
    }

    pub(crate) async fn apply_volume_rows(
        &self,
        machine_id: &MachineId,
        deletions: &[DockerVolumeName],
        upserts: &[DockerVolume],
        incomplete: &[DockerVolumeName],
    ) -> Result<(), Error> {
        if upserts
            .iter()
            .any(|volume| &volume.id.machine_id != machine_id)
        {
            return Err(Error::Protocol(
                "local volume reconciliation crossed Machine authority".into(),
            ));
        }
        let mut statements = deletions
            .iter()
            .map(|name| {
                Statement::new(
                    "DELETE FROM volumes WHERE machine_id = ? AND name = ?",
                    [json!(machine_id), json!(name)],
                )
            })
            .collect::<Vec<_>>();
        for name in incomplete {
            statements.push(volume_incomplete(machine_id, name));
        }
        for volume in upserts {
            statements.push(volume_upsert(volume)?);
        }
        if !statements.is_empty() {
            self.store.api.execute(statements).await?;
        }
        Ok(())
    }
}

/// This Machine as it publishes: its record with what it observes of itself now.
pub(crate) fn publishable_machine(
    local: &LocalMachineRecord,
    overlay: RuntimeOverlay,
) -> Option<Machine> {
    match local.body() {
        LocalMachineBody::Participating { machine, .. } => {
            let mut machine = machine.clone();
            machine.runtime.building = Some(overlay.building);
            machine.runtime.storage = overlay.storage;
            machine.runtime.docker_disk_flags =
                overlay.docker_disk.map(|disk| ployz_core::DockerDiskFlags {
                    under_build_floor: disk.under_build_floor && machine.accepts_builds,
                    ..disk
                });
            machine.runtime.sealing = overlay.sealing;
            machine.runtime.health = overlay.health;
            machine.runtime.host_posture = overlay.host_posture.map(Box::new);
            machine.runtime.device_enforcement = Some(true);
            machine.runtime.management_identity = Some(local.management_secret().public_key());
            Some(machine)
        }
        LocalMachineBody::Uninitialized { .. }
        | LocalMachineBody::Joining { .. }
        | LocalMachineBody::Resetting { .. } => None,
    }
}

/// Write `machine`'s row, as this Machine's own publish, unless its id is forgotten
/// and not listed.
///
/// A forgotten id comes back only through a Register: a reset Machine rejoins under a
/// new one. So neither the forgotten Machine's still-running publisher (#3418) nor an
/// Entry's Register for a plain add of a joined Server (#3613) may write its row
/// again. A joined row's tombstone is keyed by its identity and names the id in its
/// value; a Registered row's is keyed `forgotten-id:<id>`, which only a Register
/// clears.
///
/// The row gets `"self_published": true`, a key outside [`Machine`]'s fields that
/// readers ignore. In the daemon only this statement writes it, and outside tests only
/// the publisher reaches it, with [`publishable_machine`].
/// [`MachinePublicationGuard::mark_leaving`] edits the row in place and keeps it. A
/// Register under the same WireGuard key keeps a row that has it
/// ([`registration_upsert`]), so keep the name out of [`Machine`]: a field by that name
/// would let a Register write it.
fn machine_upsert(machine: &Machine) -> Result<Statement, Error> {
    Ok(Statement::new(
        format!(
            "INSERT INTO machines (id, info) \
             SELECT ?1, json_set(?2, '$.self_published', json('true')) \
             WHERE EXISTS (SELECT 1 FROM machines WHERE id = ?1) \
             OR ({}) \
             ON CONFLICT (id) DO UPDATE SET info = excluded.info",
            Tombstone::not_forgotten_sql("?1"),
        ),
        [json!(machine.id), json!(serde_json::to_string(machine)?)],
    ))
}

/// A Machine row as a Register writes it. It names no Management Identity, because a
/// Register can't vouch for one: [`RegisterRow::new`] drops any the request carried,
/// and [`MachinePublicationGuard::register`] builds its row only through it. It is only
/// [`Machine`]'s fields, so it never carries the mark [`machine_upsert`] writes.
struct RegisterRow(Machine);

impl RegisterRow {
    fn new(mut machine: Machine) -> Self {
        machine.runtime.management_identity = None;
        Self(machine)
    }
}

/// Write a Register's row unless its id is forgotten and not listed, as
/// [`machine_upsert`] does, or this store held the row and deleted it: cr-sqlite keeps a
/// deleted row's key, and an insert over it would outlive the delete on every replica. An
/// existing row is kept only when this Entry's copy
/// carries the `self_published` mark and names the Register's WireGuard key. Every
/// other row is replaced: a Register's row, a marked row under another key, and a row
/// whose whole body a daemon without the mark wrote, including one that names a
/// Management Identity. So no Register keeps a row on the strength of an identity an
/// older Entry stored from a Register request. The check reads only this Entry's
/// replica: a self-publish that hasn't arrived is still overwritten, until that
/// Machine's publisher writes its row back.
fn registration_upsert(row: &RegisterRow) -> Result<Statement, Error> {
    let RegisterRow(machine) = row;
    Ok(Statement::new(
        format!(
            "INSERT INTO machines (id, info) SELECT ?1, ?2 \
             WHERE EXISTS (SELECT 1 FROM machines WHERE id = ?1) \
             OR (({}) AND {}) \
             ON CONFLICT (id) DO UPDATE SET info = excluded.info \
             WHERE json_extract(machines.info, '$.self_published') IS NULL \
                OR json_extract(machines.info, '$.public_key') \
                   IS NOT json_extract(excluded.info, '$.public_key')",
            Tombstone::not_forgotten_sql("?1"),
            crsql::never_held_sql("?1"),
        ),
        [json!(machine.id), json!(serde_json::to_string(machine)?)],
    ))
}

pub const SEALING_PUBLIC_KEY_CLUSTER_KEY: &str = "sealing_public_key";
const BACKUP_BUCKET_PREFIX: &str = "backup_bucket/";
pub const SEALING_AWAITS_RECOVERY_CLUSTER_KEY: &str = "sealing_awaits_recovery";

pub(super) const CLUSTER_SEALING_QUERY: &str = "SELECT \
     (SELECT value FROM cluster WHERE key = 'sealing_public_key') AS published, \
     (SELECT value FROM cluster WHERE key = 'sealing_awaits_recovery') AS awaits";

/// The Cluster's Sealing Key as this Machine reads it: one query on its own
/// replica for the published key and the recovery marker, then its own
/// record's [`RecoverySeed`]. A key that replicates after the read is not seen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClusterSealing {
    /// Neither row is on this replica, and this Machine's record holds no
    /// seed.
    Unsealed,
    /// No key is published on this replica. The recovery marker names this
    /// key, or, with no marker, this Machine's seed does.
    AwaitsRecovery(SealingPublicKey),
    /// A key is published on this replica. Nothing clears the recovery marker,
    /// so one may still be present beside it.
    Published {
        /// The key published on this replica.
        key: SealingPublicKey,
        /// The key the recovery marker on this replica names, when it names a
        /// key other than `key`. `None` means one of three things: no marker,
        /// a marker naming `key`, or a marker that is not a Sealing public
        /// key. The published key decides, so a marker that does not decode
        /// beside it is not an error. The seed never fills this.
        superseded: Option<SealingPublicKey>,
    },
}

impl ClusterSealing {
    /// Decides from the two row values one read returned, in precedence
    /// order: a published key, then the recovery marker, then the seed's
    /// expected key.
    ///
    /// - A published key decides [`Self::Published`]. The marker beside it
    ///   only fills `superseded`, and one that does not decode fills `None`
    ///   rather than failing the read.
    /// - With no key published, the marker decides [`Self::AwaitsRecovery`].
    /// - With neither row, the seed's expected key decides `AwaitsRecovery`,
    ///   and with no seed either, [`Self::Unsealed`].
    ///
    /// # Errors
    /// Returns [`Error::Protocol`] when the deciding row value is not a
    /// Sealing public key: the published key, or, with none published, the
    /// marker. A malformed deciding value never reads as absent.
    pub(crate) fn decide(
        published: &serde_json::Value,
        awaits: &serde_json::Value,
        seed: Option<&RecoverySeed>,
    ) -> Result<Self, Error> {
        if let Some(key) = sealing_key_value(published, "Sealing public key")? {
            let superseded = sealing_key_value(awaits, "Sealing public key awaiting recovery")
                .ok()
                .flatten()
                .filter(|marker| *marker != key);
            return Ok(Self::Published { key, superseded });
        }
        if let Some(awaits) = sealing_key_value(awaits, "Sealing public key awaiting recovery")? {
            return Ok(Self::AwaitsRecovery(awaits));
        }
        Ok(seed.map_or(Self::Unsealed, |seed| {
            Self::AwaitsRecovery(seed.expected_public_key)
        }))
    }

    /// `Some(awaited)` only for [`Self::AwaitsRecovery`] naming a key other
    /// than `key`; `None` for [`Self::Unsealed`], for `AwaitsRecovery` naming
    /// `key`, and for every [`Self::Published`].
    ///
    /// `AwaitsRecovery` already covers a seed with no marker on this replica
    /// ([`Self::decide`]). Under `Published` this never bars: inserting a key
    /// there is a no-op (`ON CONFLICT (key) DO NOTHING`), and whether a held
    /// key beside another published key should be refused is not decided
    /// here.
    pub(crate) fn awaits_another(self, key: SealingPublicKey) -> Option<SealingPublicKey> {
        match self {
            Self::AwaitsRecovery(awaited) if awaited != key => Some(awaited),
            Self::Unsealed | Self::AwaitsRecovery(_) | Self::Published { .. } => None,
        }
    }

    pub(crate) fn blocking_recovery(
        self,
        replaces: Option<SealingPublicKey>,
    ) -> Option<SealingPublicKey> {
        match self {
            Self::AwaitsRecovery(awaited) if replaces != Some(awaited) => Some(awaited),
            Self::Unsealed | Self::AwaitsRecovery(_) | Self::Published { .. } => None,
        }
    }
}

fn sealing_key_value(
    value: &serde_json::Value,
    what: &str,
) -> Result<Option<SealingPublicKey>, Error> {
    if value.is_null() {
        return Ok(None);
    }
    SealingPublicKey::try_from(text(value, what)?.to_owned())
        .map(Some)
        .map_err(|error| {
            Error::Protocol(format!(
                "invalid {what}: {error}",
                error = ployz_core::error_chain::inline(&error),
            ))
        })
}

impl ReplicatedStore {
    #[must_use]
    pub fn new(api: ApiClient) -> Self {
        Self {
            api,
            authority: None,
            machine_publication: Arc::new(tokio::sync::Mutex::new(())),
            certificates: Arc::default(),
        }
    }

    pub(crate) fn with_authority(mut self, owner: RecordOwner) -> Self {
        self.authority = Some(owner);
        self
    }

    fn accepts_machine(&self, machine: &Machine) -> bool {
        self.authority
            .as_ref()
            .is_none_or(|owner| owner.record().accepts_machine(machine))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn api(&self) -> &ApiClient {
        &self.api
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn publish_local_machine(&self, machine: &Machine) -> Result<(), Error> {
        self.machine_publication().await.publish(machine).await
    }

    pub async fn remove_machine(&self, machine_id: &MachineId) -> Result<(), Error> {
        self.machine_publication().await.remove(machine_id).await
    }

    pub async fn forget_machine(&self, machine_id: &MachineId) -> Result<(), Error> {
        self.machine_publication().await.forget(machine_id).await
    }

    /// Apply another Member's forget of `machine_id` as gossip does: its writes land with
    /// no regard for this Machine's publication guard.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn receive_forget(&self, machine_id: &MachineId) -> Result<(), Error> {
        self.api.execute(forget_statements(machine_id)).await
    }

    pub async fn machine_publication(&self) -> MachinePublicationGuard<'_> {
        MachinePublicationGuard {
            store: self,
            _guard: self.machine_publication.lock().await,
        }
    }

    async fn publish_local_machine_unlocked(&self, machine: &Machine) -> Result<(), Error> {
        let current = self.machine(machine.id.as_str()).await?;
        if current.as_ref() == Some(machine) {
            return Ok(());
        }
        self.api.execute([machine_upsert(machine)?]).await?;
        Ok(())
    }

    /// Write the Cluster network unless the store already holds it, so a publisher's tick
    /// costs a read, not a Corrosion transaction.
    pub async fn publish_cluster_network(&self, network: Ipv4Net) -> Result<(), Error> {
        if matches!(self.cluster_network().await, Ok(Some(held)) if held == network) {
            return Ok(());
        }
        self.api
            .execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES ('network', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [json!(network.to_string())],
            )])
            .await?;
        Ok(())
    }

    /// Name the Cluster. The last write wins, here and across replicas.
    pub async fn publish_cluster_name(&self, name: &ClusterName) -> Result<(), Error> {
        self.api
            .execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES ('name', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [json!(name.as_str())],
            )])
            .await?;
        Ok(())
    }

    /// Declare the Cluster's Doors. The last write wins, here and across replicas.
    ///
    /// # Errors
    /// Returns an error when the Corrosion write fails.
    pub async fn publish_cluster_doors(&self, doors: &IngressDoors) -> Result<(), Error> {
        let stored = serde_json::to_string(doors).expect("a set of Doors serializes");
        self.api
            .execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES ('doors', ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [json!(stored)],
            )])
            .await?;
        Ok(())
    }

    pub async fn publish_sealing_public_key(&self, key: SealingPublicKey) -> Result<(), Error> {
        if self
            .holds_cluster_key(SEALING_PUBLIC_KEY_CLUSTER_KEY)
            .await?
        {
            return Ok(());
        }
        self.api
            .execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES ('sealing_public_key', ?) ON CONFLICT (key) DO NOTHING",
                [json!(key.to_string())],
            )])
            .await?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn unpublish_sealing_public_key(&self) -> Result<(), Error> {
        self.api
            .execute([Statement::new(
                "DELETE FROM cluster WHERE key = 'sealing_public_key'",
                [],
            )])
            .await?;
        Ok(())
    }

    pub async fn publish_backup_bucket(
        &self,
        generation: u64,
        digest: RecordDigest,
        approval: &BucketApproval,
    ) -> Result<(), Error> {
        let stored = serde_json::to_string(approval).expect("a bucket approval serializes");
        self.api
            .execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES (?, ?) ON CONFLICT (key) DO NOTHING",
                [
                    json!(format!("{BACKUP_BUCKET_PREFIX}{generation:020}/{digest}")),
                    json!(stored),
                ],
            )])
            .await?;
        Ok(())
    }

    pub(crate) async fn unverified_backup_buckets(&self) -> Result<Vec<BucketApproval>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value FROM cluster WHERE key LIKE 'backup_bucket/%' ORDER BY key DESC",
                [],
            ))
            .await?;
        query
            .rows(["value"])?
            .iter()
            .map(|[value]| {
                serde_json::from_str(text(value, "backup bucket")?).map_err(|error| {
                    Error::Protocol(format!("invalid backup bucket record: {error}"))
                })
            })
            .collect()
    }

    /// Name the Sealing public key a keyless founder waits to recover. The
    /// first write wins and nothing clears it; a published
    /// `sealing_public_key` supersedes it.
    pub async fn publish_sealing_awaits_recovery(
        &self,
        key: SealingPublicKey,
    ) -> Result<(), Error> {
        if self
            .holds_cluster_key(SEALING_AWAITS_RECOVERY_CLUSTER_KEY)
            .await?
        {
            return Ok(());
        }
        self.api
            .execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES ('sealing_awaits_recovery', ?) ON CONFLICT (key) DO NOTHING",
                [json!(key.to_string())],
            )])
            .await?;
        Ok(())
    }

    /// The Cluster's Sealing Key as this Machine reads it, given the
    /// [`RecoverySeed`] its own record holds, decided by
    /// [`ClusterSealing::decide`].
    ///
    /// # Errors
    /// Returns an error when the Corrosion query fails or answers no row, or
    /// the deciding stored value is not a Sealing public key.
    pub async fn cluster_sealing(
        &self,
        seed: Option<&RecoverySeed>,
    ) -> Result<ClusterSealing, Error> {
        let query = self
            .api
            .query(Statement::new(CLUSTER_SEALING_QUERY, []))
            .await?;
        let rows = query.rows(["published", "awaits"])?;
        let Some([published, awaits]) = rows.first() else {
            return Err(Error::Protocol(
                "the Cluster's Sealing read answered no row".to_owned(),
            ));
        };
        ClusterSealing::decide(published, awaits, seed)
    }

    /// The Cluster's published Sealing public key, or `None` for a Cluster
    /// founded before Sealing Keys existed and not yet backfilled.
    ///
    /// # Errors
    /// Returns an error when the Corrosion query fails, or the stored value
    /// is not a Sealing public key.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn sealing_public_key(&self) -> Result<Option<SealingPublicKey>, Error> {
        self.sealing_cluster_key(SEALING_PUBLIC_KEY_CLUSTER_KEY, "Sealing public key")
            .await
    }

    /// The Sealing public key a recovery is waiting on, written when the
    /// Cluster lost its key.
    ///
    /// # Errors
    /// Returns an error when the Corrosion query fails, or the stored value
    /// is not a Sealing public key.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn sealing_awaits_recovery(&self) -> Result<Option<SealingPublicKey>, Error> {
        self.sealing_cluster_key(
            SEALING_AWAITS_RECOVERY_CLUSTER_KEY,
            "Sealing public key awaiting recovery",
        )
        .await
    }

    async fn holds_cluster_key(&self, key: &str) -> Result<bool, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value FROM cluster WHERE key = ?",
                [json!(key)],
            ))
            .await?;
        Ok(!query.rows(["value"])?.is_empty())
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn sealing_cluster_key(
        &self,
        key: &str,
        what: &str,
    ) -> Result<Option<SealingPublicKey>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value FROM cluster WHERE key = ?",
                [json!(key)],
            ))
            .await?;
        let rows = query.rows(["value"])?;
        let Some([value]) = rows.first() else {
            return Ok(None);
        };
        sealing_key_value(value, what)
    }

    /// The published Cluster network, or `None` before the founder's
    /// publisher has written it.
    ///
    /// # Errors
    /// Returns an error when the Corrosion query fails, or the stored value
    /// is not a valid Cluster network.
    pub async fn cluster_network(&self) -> Result<Option<Ipv4Net>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value FROM cluster WHERE key = 'network'",
                [],
            ))
            .await?;
        let rows = query.rows(["value"])?;
        let Some([value]) = rows.first() else {
            return Ok(None);
        };
        text(value, "Cluster network")?
            .parse()
            .map(Some)
            .map_err(|error| {
                Error::Protocol(format!(
                    "invalid Cluster network: {error}",
                    error = ployz_core::error_chain::inline(&error),
                ))
            })
    }

    /// Keep `service` signed on every replica, for good. The row is only ever inserted,
    /// so replicas that wrote it apart agree, and nothing takes it back.
    pub(crate) async fn keep_signed_service(
        &self,
        service: &QualifiedService,
    ) -> Result<(), Error> {
        if self.signed_service_kept(service).await? {
            return Ok(());
        }
        self.api.execute([signed_service_insert(service)]).await
    }

    /// Whether this replica holds `service` signed.
    ///
    /// # Errors
    /// Returns an error when the Corrosion query fails.
    pub(crate) async fn signed_service_kept(
        &self,
        service: &QualifiedService,
    ) -> Result<bool, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT 1 AS kept FROM cluster WHERE key = ?",
                [json!(signed_service_key(service))],
            ))
            .await?;
        Ok(!query.rows(["kept"])?.is_empty())
    }

    pub(crate) async fn keep_session_admission(
        &self,
        grant: &GrantDigest,
        version: &str,
        at: Timestamp,
    ) -> Result<(), Error> {
        self.api
            .execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES (?, ?) ON CONFLICT (key) DO NOTHING",
                [
                    json!(session_admission_key(grant, version)),
                    json!(at.as_millis()),
                ],
            )])
            .await
    }

    pub(crate) async fn session_admitted_at(
        &self,
        grant: &GrantDigest,
        version: &str,
    ) -> Result<Option<Timestamp>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value AS at FROM cluster WHERE key = ?",
                [json!(session_admission_key(grant, version))],
            ))
            .await?;
        Ok(query
            .rows(["at"])?
            .first()
            .and_then(|[at]| at.as_u64())
            .and_then(|at| Timestamp::from_millis(at).ok()))
    }

    pub(crate) async fn keep_session_witness(
        &self,
        witness: &SessionWitness,
        at: Timestamp,
    ) -> Result<(), Error> {
        self.api
            .execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES (?, ?) ON CONFLICT (key) DO NOTHING",
                [json!(session_witness_key(witness)), json!(at.as_millis())],
            )])
            .await
    }

    pub(crate) async fn session_witnessed_at(
        &self,
        witness: &SessionWitness,
    ) -> Result<Option<Timestamp>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value AS at FROM cluster WHERE key = ?",
                [json!(session_witness_key(witness))],
            ))
            .await?;
        Ok(query
            .rows(["at"])?
            .first()
            .and_then(|[at]| at.as_u64())
            .and_then(|at| Timestamp::from_millis(at).ok()))
    }

    /// Every name this replica holds signed.
    ///
    /// # Errors
    /// Returns an error when the Corrosion query fails.
    pub(crate) async fn signed_services(&self) -> Result<KeptNames, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT key AS name FROM cluster WHERE key LIKE ?",
                [json!(format!("{SIGNED_SERVICE_KEY_PREFIX}%"))],
            ))
            .await?;
        let rows = query.rows(["name"])?;
        let mut kept = KeptNames::default();
        kept.keep_keys(rows.iter().filter_map(|[name]| name.as_str()));
        Ok(kept)
    }

    /// The Cluster Name on this replica, or `None` when the Cluster has none or
    /// its row has not replicated here yet.
    ///
    /// # Errors
    /// Returns an error when the Corrosion query fails, or the stored value is
    /// not a Cluster Name.
    pub async fn cluster_name(&self) -> Result<Option<ClusterName>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value FROM cluster WHERE key = 'name'",
                [],
            ))
            .await?;
        let rows = query.rows(["value"])?;
        let Some([value]) = rows.first() else {
            return Ok(None);
        };
        ClusterName::parse(text(value, "Cluster Name")?)
            .map(Some)
            .map_err(|error| {
                Error::Protocol(format!(
                    "invalid Cluster Name: {error}",
                    error = ployz_core::error_chain::inline(&error),
                ))
            })
    }

    /// The Cluster's declared Doors on this replica.
    ///
    /// # Errors
    /// Only when the Corrosion query fails. A stored value that isn't a set of known
    /// Doors is [`DeclaredDoors::Unreadable`], not an error.
    pub(crate) async fn cluster_doors(&self) -> Result<DeclaredDoors, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value FROM cluster WHERE key = 'doors'",
                [],
            ))
            .await?;
        let rows = query.rows(["value"])?;
        Ok(DeclaredDoors::parse(
            rows.first()
                .map(|[value]| value.as_str().unwrap_or_default()),
        ))
    }

    pub async fn machine(&self, id: &str) -> Result<Option<Machine>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT info FROM machines WHERE id = ?",
                [json!(id)],
            ))
            .await?;
        let rows = query.rows(["info"])?;
        let Some([info]) = rows.first() else {
            return Ok(None);
        };
        Ok(decode_machine(id, text(info, "machine info")?)?
            .filter(|machine| self.accepts_machine(machine)))
    }

    pub async fn machines(&self) -> Result<ReplicatedObservations<Machine, MachineId>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT id, info FROM machines ORDER BY name",
                [],
            ))
            .await?;
        let mut snapshot = decode_observations(
            id_and_json(query.rows(["id", "info"])?, |id| Ok(MachineId::parse(id)?))?,
            RowPolicy::FailRead,
            |id, encoded| decode_machine(id.as_str(), encoded),
        )?;
        if let Some(owner) = &self.authority {
            self.record_removed(owner, &snapshot.observations).await?;
        }
        snapshot
            .observations
            .retain(|machine| self.accepts_machine(machine));
        if let Some(owner) = &self.authority {
            let record = owner.record();
            if record.filters_peers()
                && snapshot
                    .observations
                    .iter()
                    .any(|machine| !record.pins_machine(machine))
            {
                let accepted = snapshot.observations.clone();
                owner
                    .mutate(move |store| store.pin_machines(&accepted))
                    .await
                    .map_err(std::io::Error::other)?
                    .map_err(std::io::Error::other)?;
            }
        }
        Ok(snapshot)
    }

    /// The Machine `id` as [`Self::machines`] accepts it, reading every row only when this
    /// Machine's record doesn't already trust it as a Member.
    pub async fn peer(&self, id: &MachineId) -> Result<Option<Machine>, Error> {
        if let Some(member) = self.pinned_row(id).await?
            && let Some(owner) = &self.authority
        {
            let sharing = owner.record().members_keyed(member.public_key);
            self.record_removed_ids(owner, &sharing).await?;
            if self.trusts_member(&member) {
                return Ok(Some(member));
            }
        }
        Ok(self
            .machines()
            .await?
            .observations
            .into_iter()
            .find(|machine| machine.id == *id))
    }

    /// `id`'s row when this Machine's record trusts it as a Member. Trust read before
    /// [`Self::refresh_removed_members`] misses a deleted Member that shared its key.
    pub(crate) async fn pinned_row(&self, id: &MachineId) -> Result<Option<Machine>, Error> {
        Ok(self
            .machine(id.as_str())
            .await?
            .filter(|machine| self.trusts_member(machine)))
    }

    pub(crate) fn trusts_member(&self, machine: &Machine) -> bool {
        self.authority
            .as_ref()
            .is_some_and(|owner| owner.record().trusts_member(machine))
    }

    pub async fn refresh_removed_members(&self) -> Result<(), Error> {
        if let Some(owner) = &self.authority {
            self.record_removed(owner, &[]).await?;
        }
        Ok(())
    }

    /// Record as removed each trusted Member whose row this store shows deleted. A Member
    /// merely missing from `rows`, as on a joiner before catch-up, stays trusted.
    async fn record_removed(&self, owner: &RecordOwner, rows: &[Machine]) -> Result<(), Error> {
        let listed = rows.iter().map(|machine| machine.id).collect();
        let unlisted = owner.record().unlisted_members(&listed);
        self.record_removed_ids(owner, &unlisted).await
    }

    /// Record as removed each of `ids` whose row this store shows deleted.
    async fn record_removed_ids(
        &self,
        owner: &RecordOwner,
        ids: &[MachineId],
    ) -> Result<(), Error> {
        let removed: Vec<_> = self
            .removed_machines(ids)
            .await?
            .into_iter()
            .map(|id| crate::machine::RemovedMember {
                id,
                public_key: None,
            })
            .collect();
        if removed.is_empty() {
            return Ok(());
        }
        owner
            .mutate(move |store| store.remove_members(&removed))
            .await
            .map_err(std::io::Error::other)?
            .map_err(std::io::Error::other)?;
        Ok(())
    }

    #[cfg(test)]
    pub async fn publish_container(&self, observation: &ContainerObservation) -> Result<(), Error> {
        if self.container(&observation.container_id).await? == Some(observation.clone()) {
            return Ok(());
        }
        self.api.execute([container_upsert(observation)?]).await?;
        Ok(())
    }

    pub async fn container(&self, id: &ContainerId) -> Result<Option<ContainerObservation>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT machine_id, container FROM containers WHERE id = ?",
                [json!(id)],
            ))
            .await?;
        let rows = query.rows(["machine_id", "container"])?;
        let Some([machine_id, encoded]) = rows.first() else {
            return Ok(None);
        };
        decode_container(
            id,
            text(machine_id, "container Machine ID")?,
            text(encoded, "replicated container JSON")?,
        )
    }

    #[cfg(test)]
    pub(crate) async fn raw_container(&self, id: &ContainerId) -> Result<Option<String>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT container FROM containers WHERE id = ?",
                [json!(id)],
            ))
            .await?;
        query
            .rows(["container"])?
            .first()
            .map(|[encoded]| text(encoded, "replicated container JSON").map(ToOwned::to_owned))
            .transpose()
    }

    async fn local_containers(
        &self,
        machine_id: &MachineId,
    ) -> Result<LocalContainerSnapshot, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT id, container FROM containers WHERE machine_id = ? ORDER BY id",
                [json!(machine_id)],
            ))
            .await?;
        let mut snapshot = LocalContainerSnapshot::default();
        for [id, encoded] in query.rows(["id", "container"])? {
            let id = ContainerId::parse(text(&id, "container ID")?)?;
            let observation = decode_container(
                &id,
                machine_id.as_str(),
                text(&encoded, "replicated container JSON")?,
            )?;
            snapshot.inventory.insert(id);
            if let Some(observation) = observation {
                snapshot.observations.insert(id, observation);
            }
        }
        Ok(snapshot)
    }

    pub async fn containers(
        &self,
    ) -> Result<ReplicatedObservations<ContainerObservation, ContainerId>, Error> {
        self.container_rows(Statement::new(
            format!("{CONTAINERS_QUERY} ORDER BY id"),
            [],
        ))
        .await
    }

    /// [`Self::containers`] of the rows whose document names `service`.
    pub(crate) async fn service_containers(
        &self,
        service: &QualifiedService,
    ) -> Result<ReplicatedObservations<ContainerObservation, ContainerId>, Error> {
        self.container_rows(Statement::new(
            format!("{CONTAINERS_QUERY} WHERE namespace = ? AND service_name = ? ORDER BY id"),
            [json!(service.namespace), json!(service.name)],
        ))
        .await
    }

    async fn container_rows(
        &self,
        statement: Statement,
    ) -> Result<ReplicatedObservations<ContainerObservation, ContainerId>, Error> {
        let query = self.api.query(statement).await?;
        let mut observations = Vec::new();
        let mut incomplete_ids = Vec::new();
        for [id, machine_id, encoded] in query.rows(["id", "machine_id", "container"])? {
            let id = ContainerId::parse(text(&id, "container ID")?)?;
            match decode_container(
                &id,
                text(&machine_id, "container Machine ID")?,
                text(&encoded, "replicated container JSON")?,
            )? {
                Some(observation) => observations.push(observation),
                None => incomplete_ids.push(id),
            }
        }
        Ok(ReplicatedObservations {
            observations,
            incomplete_ids,
        })
    }

    pub(crate) async fn services(
        &self,
    ) -> Result<std::collections::HashMap<crate::docker::ServiceKey, String>, Error> {
        self.api
            .query(Statement::new(
                "SELECT DISTINCT namespace, service_id, service_name FROM containers",
                [],
            ))
            .await?
            .rows(["namespace", "service_id", "service_name"])?
            .into_iter()
            .map(|[namespace, id, name]| {
                let invalid = |error: ployz_core::ValueError| {
                    Error::Protocol(format!("invalid container Service: {error}"))
                };
                Ok((
                    crate::docker::ServiceKey::new(
                        ployz_core::Namespace::parse(text(&namespace, "container Namespace")?)
                            .map_err(invalid)?,
                        ployz_core::ServiceId::parse(text(&id, "container Service ID")?)
                            .map_err(invalid)?,
                    ),
                    text(&name, "container Service name")?.to_owned(),
                ))
            })
            .collect()
    }

    /// Wake when any Machine row changes. The payload is discarded; callers re-read.
    ///
    /// # Errors
    ///
    /// Returns if the subscription cannot be opened.
    pub(crate) async fn subscribe_machine_changes(&self) -> Result<Subscription, Error> {
        self.api.subscribe(Statement::new(MACHINES_QUERY, [])).await
    }

    pub(crate) async fn subscribe_machine_rows(&self) -> Result<Subscription, Error> {
        self.api
            .subscribe_rows(Statement::new(MACHINES_QUERY, []))
            .await
    }

    /// Wake when this replica gains a name kept signed. The payload is discarded;
    /// callers re-read with [`Self::signed_services`].
    ///
    /// # Errors
    ///
    /// Returns if the subscription cannot be opened.
    pub(crate) async fn subscribe_signed_service_changes(&self) -> Result<Subscription, Error> {
        self.api
            .subscribe(Statement::new(
                format!(
                    "SELECT key AS name FROM cluster WHERE key LIKE '{SIGNED_SERVICE_KEY_PREFIX}%'"
                ),
                [],
            ))
            .await
    }

    pub async fn subscribe_container_changes(&self) -> Result<Subscription, Error> {
        self.api
            .subscribe(Statement::new(CONTAINERS_QUERY, []))
            .await
    }

    /// Publish a Docker Volume observation. Unchanged documents are not rewritten.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or written.
    #[cfg(test)]
    pub async fn publish_volume(&self, volume: &DockerVolume) -> Result<(), Error> {
        if self.volume(&volume.id).await?.as_ref() == Some(volume) {
            return Ok(());
        }
        self.api.execute([volume_upsert(volume)?]).await?;
        Ok(())
    }

    /// Return one Docker Volume observation, or `None` if the row is missing or incomplete.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or decoded.
    pub async fn volume(&self, id: &DockerVolumeId) -> Result<Option<DockerVolume>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT volume FROM volumes WHERE machine_id = ? AND name = ?",
                [json!(id.machine_id), json!(id.name)],
            ))
            .await?;
        let rows = query.rows(["volume"])?;
        let Some([encoded]) = rows.first() else {
            return Ok(None);
        };
        decode_volume(id, text(encoded, "replicated volume JSON")?)
    }

    /// Return decoded Docker Volume observations and typed incomplete volume IDs.
    ///
    /// An incomplete row is listed in `incomplete_ids`; it is not a deletion.
    ///
    /// # Errors
    ///
    /// Returns if rows cannot be read or decoded.
    pub async fn volumes(
        &self,
    ) -> Result<ReplicatedObservations<DockerVolume, DockerVolumeId>, Error> {
        self.volume_rows(Statement::new(
            format!("{VOLUMES_QUERY} ORDER BY machine_id, name"),
            [],
        ))
        .await
    }

    pub(crate) async fn named_volumes(
        &self,
        names: &[&DockerVolumeName],
    ) -> Result<ReplicatedObservations<DockerVolume, DockerVolumeId>, Error> {
        let names = json!(serde_json::to_string(names)?);
        self.volume_rows(Statement::new(
            format!(
                "{VOLUMES_QUERY} WHERE name IN (SELECT value FROM json_each(?)) \
                 OR json_extract(volume, '$.id.name') IN (SELECT value FROM json_each(?)) \
                 ORDER BY machine_id, name"
            ),
            [names.clone(), names],
        ))
        .await
    }

    async fn volume_rows(
        &self,
        statement: Statement,
    ) -> Result<ReplicatedObservations<DockerVolume, DockerVolumeId>, Error> {
        let query = self.api.query(statement).await?;
        let mut rows = Vec::new();
        for [machine_id, name, encoded] in query.rows(["machine_id", "name", "volume"])? {
            rows.push((
                DockerVolumeId {
                    machine_id: MachineId::parse(text(&machine_id, "volume Machine ID")?)?,
                    name: DockerVolumeName::parse(text(&name, "Docker Volume name")?)?,
                },
                text(&encoded, "replicated volume JSON")?.to_owned(),
            ));
        }
        decode_observations(rows, RowPolicy::FailRead, |id, encoded| {
            decode_volume(id, encoded)
        })
    }

    async fn local_volumes(&self, machine_id: &MachineId) -> Result<LocalVolumeSnapshot, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT name, volume FROM volumes WHERE machine_id = ? ORDER BY name",
                [json!(machine_id)],
            ))
            .await?;
        let mut names = Vec::new();
        let mut observations = Vec::new();
        for [name, encoded] in query.rows(["name", "volume"])? {
            let name = DockerVolumeName::parse(text(&name, "Docker Volume name")?)?;
            let observation = decode_volume(
                &DockerVolumeId {
                    machine_id: *machine_id,
                    name: name.clone(),
                },
                text(&encoded, "replicated volume JSON")?,
            )?;
            names.push(name);
            if let Some(observation) = observation {
                observations.push(observation);
            }
        }
        let mut snapshot = LocalVolumeSnapshot::from_inventory(names);
        for observation in observations {
            snapshot.observed(observation);
        }
        Ok(snapshot)
    }

    /// Write material newly issued along `route` over this replica's ACME row for `hostname`,
    /// clearing its challenge and refusal. Keeps a row that already holds exactly that.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or written.
    pub(crate) async fn publish_certificate(
        &self,
        hostname: &IngressHost,
        material: &CertificateMaterial,
        route: ClusterRoute,
    ) -> Result<AcmeWrite, Error> {
        let issued = CertificateRow::issued(material.clone(), route);
        self.write_acme_row(hostname, |latest| {
            if *latest == issued {
                AcmeEdge::Keep
            } else {
                AcmeEdge::Write(issued.clone())
            }
        })
        .await
    }

    /// Hold published material for `hostname`. Once this replica holds it, this daemon's ACME
    /// writers leave the row alone. A write another Machine made before replication delivered
    /// this one, or an older daemon's write, can still replace it.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or written.
    pub async fn publish_certificate_material(
        &self,
        hostname: &CertificateHost,
        material: CertificateMaterial,
    ) -> Result<(), Error> {
        if self.row(hostname).await?.published() == Some(&material) {
            return Ok(());
        }
        self.upsert_certificate(hostname, &CertificateRow::Published(material))
            .await
    }

    /// Remove published material so ACME owns `hostname` again. ACME-issued rows stay.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or deleted.
    pub async fn clear_published_certificate(
        &self,
        hostname: &CertificateHost,
    ) -> Result<(), Error> {
        if self.row(hostname).await?.published().is_none() {
            return Ok(());
        }
        self.api
            .execute([Statement::new(
                "DELETE FROM certificates WHERE hostname = ?",
                [json!(hostname.as_str())],
            )])
            .await
    }

    #[cfg(test)]
    pub(crate) async fn certificate(
        &self,
        hostname: &IngressHost,
    ) -> Result<Option<CertificateMaterial>, Error> {
        Ok(self.certificate_row(hostname).await?.into_material())
    }

    pub(crate) async fn certificate_row(
        &self,
        hostname: &IngressHost,
    ) -> Result<CertificateRow, Error> {
        self.row(&CertificateHost::from(hostname.clone())).await
    }

    /// This replica's row for `hostname` as ACME may write it, or `None` when it holds published
    /// material.
    pub(super) async fn acme_row(
        &self,
        hostname: &IngressHost,
    ) -> Result<Option<AcmeRowRead>, Error> {
        let key = CertificateHost::from(hostname.clone());
        let (row, stored) = match self.stored_row(&key).await? {
            Some((row, stored)) => (row, Some(stored)),
            None => (CertificateRow::default(), None),
        };
        Ok(row
            .published()
            .is_none()
            .then_some(AcmeRowRead { key, row, stored }))
    }

    async fn row(&self, hostname: &CertificateHost) -> Result<CertificateRow, Error> {
        Ok(self
            .stored_row(hostname)
            .await?
            .map_or_else(CertificateRow::default, |(row, _)| row))
    }

    /// This replica's row for `hostname`, decoded and as its body text stands; `None` with no row.
    async fn stored_row(
        &self,
        hostname: &CertificateHost,
    ) -> Result<Option<(CertificateRow, String)>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT body FROM certificates WHERE hostname = ?",
                [json!(hostname.as_str())],
            ))
            .await?;
        let rows = query.rows(["body"])?;
        let Some([encoded]) = rows.first() else {
            return Ok(None);
        };
        let stored = text(encoded, "certificate body")?;
        Ok(Some((CertificateRow::decode(stored)?, stored.to_owned())))
    }

    /// Read this replica's ACME row for `hostname` and write the edge `edge` decides from it, only
    /// over the body that was read. A row that moved is read again, up to
    /// [`ACME_WRITE_ATTEMPTS`] reads in all.
    async fn write_acme_row(
        &self,
        hostname: &IngressHost,
        edge: impl Fn(&CertificateRow) -> AcmeEdge,
    ) -> Result<AcmeWrite, Error> {
        for _ in 0..ACME_WRITE_ATTEMPTS {
            let Some(read) = self.acme_row(hostname).await? else {
                return Ok(AcmeWrite::Kept);
            };
            let next = match edge(&read.row) {
                AcmeEdge::Write(next) => next,
                AcmeEdge::Keep => return Ok(AcmeWrite::Kept),
            };
            match self.compare_and_set(&read, &next).await? {
                AcmeWrite::Moved => {}
                written @ (AcmeWrite::Changed | AcmeWrite::Kept) => return Ok(written),
            }
        }
        Ok(AcmeWrite::Moved)
    }

    /// Write `next` for `read`'s hostname only if this replica still holds the body text `read`
    /// found, or still holds no row if it found none. Answers `Changed` or `Moved`.
    pub(super) async fn compare_and_set(
        &self,
        read: &AcmeRowRead,
        next: &CertificateRow,
    ) -> Result<AcmeWrite, Error> {
        let key = json!(read.key.as_str());
        let body = json!(next.encode()?);
        let statement = match &read.stored {
            None => Statement::new(
                "INSERT INTO certificates (hostname, body) VALUES (?, ?) ON CONFLICT (hostname) DO NOTHING",
                [key, body],
            ),
            // No `NOT published` clause: text that `CertificateRow::decode` read as an ACME row
            // already holds `published` false.
            Some(stored) => Statement::new(
                "UPDATE certificates SET body = ? WHERE hostname = ? AND body = ?",
                [body, key, json!(stored)],
            ),
        };
        acme_written(self.api.execute_counted([statement]).await?)
    }

    /// Write `row` for `hostname` whatever the row holds. Only published material is written so.
    async fn upsert_certificate(
        &self,
        hostname: &CertificateHost,
        row: &CertificateRow,
    ) -> Result<(), Error> {
        self.api
            .execute([Statement::new(
                "INSERT INTO certificates (hostname, body) VALUES (?, ?) ON CONFLICT (hostname) DO UPDATE SET body = excluded.body",
                [json!(hostname.as_str()), json!(row.encode()?)],
            )])
            .await
    }

    /// Set the pending HTTP-01 challenge on this replica's ACME row for `hostname`, keeping its
    /// material and refusal. Keeps a row that already holds that challenge.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or written.
    pub(crate) async fn publish_certificate_challenge(
        &self,
        hostname: &IngressHost,
        challenge: &CertificateChallenge,
    ) -> Result<AcmeWrite, Error> {
        self.write_acme_row(hostname, |latest| {
            if latest.challenge() == Some(challenge) {
                AcmeEdge::Keep
            } else {
                AcmeEdge::Write(latest.clone().with_challenge(challenge.clone()))
            }
        })
        .await
    }

    /// Record why a hostname has no certificate and when the Cluster may try again. Keeps a row
    /// that holds material.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or written.
    pub(crate) async fn record_order_failure(
        &self,
        hostname: &IngressHost,
        last_error: impl Into<String>,
        clock: IssuanceClock,
    ) -> Result<AcmeWrite, Error> {
        let last_error = last_error.into();
        self.write_acme_row(hostname, |latest| {
            if latest.material().is_some() {
                AcmeEdge::Keep
            } else {
                AcmeEdge::Write(latest.clone().with_backoff(last_error.clone(), clock))
            }
        })
        .await
    }

    /// Record why the renewal of `tried` failed and when the Cluster may try again. Writes only
    /// the failure fields, and answers `Moved` when the row no longer holds `tried`, unpublished.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or written.
    pub(crate) async fn record_renewal_failure(
        &self,
        hostname: &IngressHost,
        tried: &CertificateMaterial,
        last_error: impl Into<String>,
        clock: IssuanceClock,
    ) -> Result<AcmeWrite, Error> {
        let Some(AcmeRowRead {
            key, row: latest, ..
        }) = self.acme_row(hostname).await?
        else {
            return Ok(AcmeWrite::Kept);
        };
        // A failed renewal keeps serving its material and backs off like a first order. Only the
        // failure fields change, and only over the ACME material that failed, so a renewal, a
        // publication or another Machine's challenge landing after the read survives.
        let patch = latest.with_backoff(last_error, clock).failure_patch();
        let set = patch
            .iter()
            .map(|(path, _)| format!("'{path}', ?"))
            .collect::<Vec<_>>()
            .join(", ");
        let counts = self
            .api
            .execute_counted([Statement::new(
                format!(
                    "UPDATE certificates SET body = json_set(body, {set}) \
                     WHERE hostname = ? \
                     AND json_extract(body, '$.certificate') = ? \
                     AND NOT coalesce(json_extract(body, '$.published'), 0)"
                ),
                patch
                    .into_iter()
                    .map(|(_, value)| value)
                    .chain([json!(key.as_str()), json!(tried.certificate())]),
            )])
            .await?;
        acme_written(counts)
    }

    /// Record why the Certificate Policy refuses issuance on this replica's ACME row for
    /// `hostname`, keeping its material and challenge and dropping any backoff clock. Keeps a row
    /// that already holds this reason, clock and all.
    ///
    /// # Errors
    ///
    /// Returns if the row cannot be read or written.
    pub(crate) async fn record_certificate_error(
        &self,
        hostname: &IngressHost,
        reason: &str,
    ) -> Result<AcmeWrite, Error> {
        self.write_acme_row(hostname, |latest| {
            if latest.last_error() == Some(reason) {
                AcmeEdge::Keep
            } else {
                AcmeEdge::Write(latest.clone().with_error(reason))
            }
        })
        .await
    }

    pub async fn certificate_policy(&self) -> Result<Option<String>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value FROM cluster WHERE key = ?",
                [json!(CERTIFICATE_POLICY_CLUSTER_KEY)],
            ))
            .await?;
        let rows = query.rows(["value"])?;
        let Some([value]) = rows.first() else {
            return Ok(None);
        };
        let encoded = text(value, "certificate policy")?;
        Ok((!encoded.is_empty()).then(|| encoded.to_owned()))
    }

    pub async fn disabled_proxies(&self) -> Result<BTreeSet<MachineId>, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT key AS name, value FROM cluster WHERE key LIKE ?",
                [json!(format!("{PROXY_KEY_PREFIX}%"))],
            ))
            .await?;
        Ok(query
            .rows(["name", "value"])?
            .iter()
            .filter_map(|[key, value]| {
                let machine =
                    MachineId::parse(key.as_str()?.strip_prefix(PROXY_KEY_PREFIX)?).ok()?;
                ProxyRow::decode(value)?.disabled.then_some(machine)
            })
            .collect())
    }

    pub(crate) async fn proxy_disabled(&self, machine_id: &MachineId) -> Result<bool, Error> {
        let query = self
            .api
            .query(Statement::new(
                "SELECT value FROM cluster WHERE key = ?",
                [json!(proxy_key(machine_id))],
            ))
            .await?;
        Ok(query
            .rows(["value"])?
            .first()
            .and_then(|[value]| ProxyRow::decode(value))
            .is_some_and(|row| row.disabled))
    }

    pub async fn publish_proxy(
        &self,
        machine_id: &MachineId,
        state: ProxyState,
    ) -> Result<(), Error> {
        let disabled = state == ProxyState::Disabled;
        self.api
            .execute(vec![Statement::new(
                "INSERT INTO cluster (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [
                    json!(proxy_key(machine_id)),
                    json!(serde_json::to_string(&ProxyRow { v: 1, disabled })?),
                ],
            )])
            .await
    }

    #[cfg(test)]
    pub(crate) async fn certificates(
        &self,
    ) -> Result<BTreeMap<CertificateHost, CertificateMaterial>, Error> {
        Ok(self
            .certificate_state()
            .await?
            .into_iter()
            .filter_map(|(hostname, row)| row.into_material().map(|material| (hostname, material)))
            .collect())
    }

    /// Return decoded certificate rows and typed incomplete certificate hostnames.
    ///
    /// An incomplete row is listed in `incomplete_ids`; it is not a deletion. A row that
    /// won't decode is logged and left out.
    ///
    /// # Errors
    ///
    /// Returns if rows cannot be read.
    pub async fn certificate_rows(
        &self,
    ) -> Result<ReplicatedObservations<(CertificateHost, CertificateRow), CertificateHost>, Error>
    {
        let query = self
            .api
            .query(Statement::new(
                format!("{CERTIFICATES_QUERY} ORDER BY hostname"),
                [],
            ))
            .await?;
        let mut rows = Vec::new();
        for [hostname, encoded] in query.rows(["hostname", "body"])? {
            let encoded = text(&encoded, "certificate body")?;
            let Some(hostname) = certificate_host(text(&hostname, "certificate hostname")?) else {
                continue;
            };
            rows.push((hostname, encoded.to_owned()));
        }
        self.certificates
            .keep_only(&rows.iter().map(|(hostname, _)| hostname).collect());
        decode_observations(
            rows,
            RowPolicy::Skip {
                table: "certificate",
            },
            |hostname, encoded| {
                if is_incomplete_document(encoded) {
                    return Ok(None);
                }
                Ok(Some((
                    hostname.clone(),
                    self.certificates.decode(hostname, encoded)?,
                )))
            },
        )
    }

    /// Every certificate row that decodes, an incomplete one as its empty body.
    pub async fn certificate_state(
        &self,
    ) -> Result<BTreeMap<CertificateHost, CertificateRow>, Error> {
        let rows = self.certificate_rows().await?;
        let incomplete = rows.incomplete_ids.into_iter().filter_map(|hostname| {
            CertificateRow::decode(INCOMPLETE_JSON_DOCUMENT)
                .inspect_err(|error| {
                    tracing::warn!(
                        %hostname,
                        error = %ployz_core::error_chain::inline(error),
                        "skipping certificate row"
                    );
                })
                .ok()
                .map(|row| (hostname, row))
        });
        Ok(rows.observations.into_iter().chain(incomplete).collect())
    }

    pub(crate) async fn subscribe_certificate_changes(&self) -> Result<Subscription, Error> {
        self.api
            .subscribe(Statement::new(CERTIFICATES_QUERY, []))
            .await
    }
}

#[derive(Default)]
pub(crate) struct LocalContainerSnapshot {
    pub(crate) inventory: BTreeSet<ContainerId>,
    pub(crate) observations: BTreeMap<ContainerId, ContainerObservation>,
}

impl LocalContainerSnapshot {
    pub(crate) fn from_inventory(ids: Vec<ContainerId>) -> Self {
        Self {
            inventory: ids.into_iter().collect(),
            observations: BTreeMap::new(),
        }
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = &ContainerId> {
        self.inventory.iter()
    }

    pub(crate) fn observed(&mut self, observation: ContainerObservation) {
        debug_assert!(self.inventory.contains(&observation.container_id));
        self.observations
            .insert(observation.container_id, observation);
    }
}

#[derive(Default)]
pub(crate) struct LocalVolumeSnapshot {
    volumes: BTreeMap<DockerVolumeName, Option<DockerVolume>>,
}

impl LocalVolumeSnapshot {
    pub(crate) fn from_inventory(names: impl IntoIterator<Item = DockerVolumeName>) -> Self {
        Self {
            volumes: names.into_iter().map(|name| (name, None)).collect(),
        }
    }

    pub(crate) fn observed(&mut self, volume: DockerVolume) {
        self.volumes.insert(volume.id.name.clone(), Some(volume));
    }

    pub(crate) fn get(&self, name: &DockerVolumeName) -> Option<Option<&DockerVolume>> {
        self.volumes.get(name).map(Option::as_ref)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&DockerVolumeName, Option<&DockerVolume>)> {
        self.volumes
            .iter()
            .map(|(name, volume)| (name, volume.as_ref()))
    }
}

fn session_admission_key(grant: &GrantDigest, version: &str) -> String {
    format!("session-version/{grant}/{version}")
}

fn session_witness_key(witness: &SessionWitness) -> String {
    format!("session-signed/{}/{}", witness.grant, witness.signed)
}

/// The row that keeps `service` signed: inserted once, never changed or deleted.
fn signed_service_insert(service: &QualifiedService) -> Statement {
    Statement::new(
        "INSERT INTO cluster (key, value) VALUES (?, 1) ON CONFLICT (key) DO NOTHING",
        [json!(signed_service_key(service))],
    )
}

fn container_upsert(observation: &ContainerObservation) -> Result<Statement, Error> {
    Ok(Statement::new(
        "INSERT INTO containers (id, container, machine_id) VALUES (?, ?, ?) ON CONFLICT (id) DO UPDATE SET container = excluded.container, machine_id = excluded.machine_id",
        [
            json!(observation.container_id),
            json!(serde_json::to_string(observation)?),
            json!(observation.machine_id),
        ],
    ))
}

const VOLUME_UPSERT: &str = "INSERT INTO volumes (machine_id, name, volume) VALUES (?, ?, ?) ON CONFLICT (machine_id, name) DO UPDATE SET volume = excluded.volume";

fn volume_upsert(volume: &DockerVolume) -> Result<Statement, Error> {
    Ok(Statement::new(
        VOLUME_UPSERT,
        [
            json!(volume.id.machine_id),
            json!(volume.id.name),
            json!(serde_json::to_string(volume)?),
        ],
    ))
}

fn volume_incomplete(machine_id: &MachineId, name: &DockerVolumeName) -> Statement {
    Statement::new(
        VOLUME_UPSERT,
        [
            json!(machine_id),
            json!(name),
            json!(INCOMPLETE_JSON_DOCUMENT),
        ],
    )
}

/// Every row of an observation table, as its base read and its subscriptions select it.
const CONTAINERS_QUERY: &str = "SELECT id, machine_id, container FROM containers";
const MACHINES_QUERY: &str = "SELECT id, info FROM machines";
const VOLUMES_QUERY: &str = "SELECT machine_id, name, volume FROM volumes";
const CERTIFICATES_QUERY: &str = "SELECT hostname, body FROM certificates";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplicatedObservations<T, Id> {
    pub observations: Vec<T>,
    pub incomplete_ids: Vec<Id>,
}

// One row that won't decode must not hide every other certificate, so it is logged and skipped.
fn certificate_host(hostname: &str) -> Option<CertificateHost> {
    CertificateHost::parse(hostname)
        .inspect_err(|error| tracing::warn!(%error, "skipping certificate row"))
        .ok()
}

/// How many times an ACME write reads its row before it answers [`AcmeWrite::Moved`]. Only
/// repeated misses use it up: a re-read can still answer `Kept` or `Changed`. A cap, not a
/// guarantee: each miss means a write landed on this replica between one read and its write, and
/// the certificate loop's next pass reads again.
pub(super) const ACME_WRITE_ATTEMPTS: usize = 3;

/// What an ACME write to a certificate row did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AcmeWrite {
    /// The write landed.
    Changed,
    /// No write was sent, because the row is Published or the writer's no-write rule held.
    Kept,
    /// The row no longer met the write's condition when it ran, so nothing was written.
    Moved,
}

/// One read of this replica's row for an Ingress Hostname, taken only when the row holds no
/// published material. An ACME write lands only over the body text it holds.
pub(super) struct AcmeRowRead {
    key: CertificateHost,
    row: CertificateRow,
    /// The body text as this replica stored it; `None` when there was no row.
    stored: Option<String>,
}

/// What an ACME writer does with the row it read, as `RotationEdge` does for a rotation.
enum AcmeEdge {
    Write(CertificateRow),
    /// Allowed with nothing to write: the writer's no-write rule holds for the row.
    Keep,
}

/// `hostname` is the primary key, so one certificate write changes one row or none.
fn acme_written(counts: Vec<usize>) -> Result<AcmeWrite, Error> {
    match counts.as_slice() {
        [1] => Ok(AcmeWrite::Changed),
        [0] => Ok(AcmeWrite::Moved),
        counts => Err(Error::Protocol(format!(
            "a certificate write changed {counts:?} rows"
        ))),
    }
}

/// The statements of a forget, in the order they run in one transaction: both tombstones,
/// then the removal.
fn forget_statements(machine_id: &MachineId) -> Vec<Statement> {
    Tombstone::forget(machine_id)
        .into_iter()
        .chain(removal(machine_id))
        .collect()
}

const PROXY_KEY_PREFIX: &str = "proxy:";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProxyState {
    Serving,
    Disabled,
}

fn proxy_key(machine_id: &MachineId) -> String {
    format!("{PROXY_KEY_PREFIX}{machine_id}")
}

#[derive(serde::Deserialize, serde::Serialize)]
struct ProxyRow {
    v: u8,
    disabled: bool,
}

impl ProxyRow {
    fn decode(value: &serde_json::Value) -> Option<Self> {
        serde_json::from_str(value.as_str()?).ok()
    }
}

/// The deletes that take a Machine and everything it published out of the Cluster.
fn removal(machine_id: &MachineId) -> [Statement; 4] {
    [
        Statement::new(
            "DELETE FROM cluster WHERE key = ?",
            [json!(proxy_key(machine_id))],
        ),
        Statement::new(
            "DELETE FROM volumes WHERE machine_id = ?",
            [json!(machine_id)],
        ),
        Statement::new(
            "DELETE FROM containers WHERE machine_id = ?",
            [json!(machine_id)],
        ),
        Statement::new("DELETE FROM machines WHERE id = ?", [json!(machine_id)]),
    ]
}
