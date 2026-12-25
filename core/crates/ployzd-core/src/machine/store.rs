//! Durable Local Machine record ownership and persistence.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use ployz_core::{
    ClientKey, DeviceCode, DeviceKey, EnrollAs, EnrollRequest, LocalMachinePhase, Machine,
    MachineId, MachineNow, MachineUpdate, MachineUpdateError, ManagementClientLabel,
    OBSERVE_DIR_NAME, PREPARE_DIR_NAME, PinnedAddresses, PublicIpUpdate, RecoverySeed, Registered,
    Retired, SelectedEndpoint, apply_machine_update,
    authority::{KeyRef, Member, SigningPublicKey},
};
use reqwest::Url;
use thiserror::Error;

use super::{
    FoundingCluster, KeyChangeHeld, LiveSlot, LocalMachineBody, LocalMachineRecord,
    ManagementClientSlot, ParticipationOrigin, RemovedMember, RosterIdentity,
};
use crate::management::ManagementSecret;
use crate::network::{DiscoveredNetwork, WireGuardPrivateKey, allocate_machine_subnet};
use crate::sealing_key::{Floors, KeyFile, OpenError, SealingKey};
use crate::written::{
    Content, Encoding, Inspection, Json, Verdict, Written, file_holds, inspect, keep_aside,
    kept_index, remove_written,
};
use ployz_core::first_key::{FirstKey, FirstKeyError, FirstKeyFile};

pub(crate) const STATE_FILE_NAME: &str = "machine.json";
const TEMPORARY_FILE_NAME: &str = ".machine.json.tmp";
pub(super) const PENDING_RESET_FILE_NAME: &str = ".machine.reset.pending";
const LOCK_FILE_NAME: &str = ".ployzd.lock";

pub struct LocalMachineStore {
    pub(super) data_dir: PathBuf,
    pub(super) run_dir: PathBuf,
    record: LocalMachineRecord,
    pub(super) restart: tokio::sync::watch::Sender<bool>,
    _lock: File,
    // Lock order: admission, then publication/ingress/Docker. Record mutations queue
    // on the record owner and take no lock of their own.
    // Reset waits for admitted operations, including Docker streams with no total deadline.
    // Exclusive for changes to the record or Service Containers; shared for image
    // transfers, which run side by side while all exclusive work waits for them.
    pub(super) admission_lock: Arc<tokio::sync::RwLock<()>>,
    pub(super) mutation_gate: crate::mutation::MutationGate,
    pub(super) sealing: tokio::sync::watch::Sender<Option<KeyFile<ployz_core::SealingPublicKey>>>,
}

pub(crate) struct PreparedReset {
    data_dir: PathBuf,
    original: LocalMachineRecord,
    resetting: LocalMachineRecord,
}

pub struct Installation {
    machine: Machine,
    installing: Installing,
    sealing_key: Option<SealingKey>,
    /// The floors sealed beside the Sealing Key, which the joiner takes before the key.
    floors: Floors,
    keys: ployz_core::authority::TrustedKeys,
    removed: Removed,
    wireguard_mtu: Option<u32>,
    pinned: PinnedAddresses,
    enrollment: EnrollRequest,
}

/// The keys and Members a joiner's admitting Machine had removed, which the joiner holds
/// removed from its first commit.
#[derive(Default)]
struct Removed {
    keys: Vec<KeyRef>,
    /// The keys of `keys` removed as a CI or agent key.
    grants: Vec<SigningPublicKey>,
    members: Vec<RemovedMember>,
}

/// How the enrolled Machine takes part in its Cluster.
enum Installing {
    /// It founds the Cluster, so it participates at once.
    Founding(FoundingCluster),
    /// Only the signed approval provides first-contact anchors.
    Joining { roster: RosterIdentity },
}

/// What an enrollment installs: the Machine, how it takes part, the Cluster's key with
/// the floors sealed beside it, the keys it trusts, and the ones it holds removed.
struct Enrolled {
    machine: Machine,
    installing: Installing,
    sealing_key: Option<SealingKey>,
    floors: Floors,
    keys: ployz_core::authority::TrustedKeys,
    removed: Removed,
}

impl Installation {
    pub(crate) fn machine(&self) -> &Machine {
        &self.machine
    }

    /// The Cluster whose Sealing Key this installs, and the floors sealed beside it.
    pub(crate) fn floors(&self) -> Option<(ployz_core::SealingPublicKey, &Floors)> {
        self.sealing_key
            .as_ref()
            .map(|key| (key.public_key(), &self.floors))
    }

    pub(crate) fn wireguard_mtu(&self) -> Option<u32> {
        self.wireguard_mtu
    }
}

/// What an Enroll does on this Machine. A fresh one carries what it installs.
#[derive(Clone, Debug, PartialEq)]
pub enum EnrollPlan<Fresh = ()> {
    Fresh(Fresh),
    /// Already enrolled exactly as asked; the stored Machine.
    Replay(Machine),
    /// Enrolled as someone else, or resetting.
    Conflict(MachineNow),
}

/// What daemon-start discovery did to this Machine's own row.
#[derive(Clone, Debug, PartialEq)]
pub enum Rediscovered {
    Unchanged,
    Updated(Box<Machine>),
    PublicIpLookupFailed,
}

/// Replay when the stored Machine and MTU equal what the request would produce.
impl EnrollPlan {
    fn installing(self, installation: Installation) -> EnrollPlan<Installation> {
        match self {
            Self::Fresh(()) => EnrollPlan::Fresh(installation),
            Self::Replay(machine) => EnrollPlan::Replay(machine),
            Self::Conflict(now) => EnrollPlan::Conflict(now),
        }
    }
}

pub(crate) fn plan_enroll(
    now: &MachineNow,
    stored_mtu: Option<u32>,
    wanted: &Machine,
    wanted_mtu: Option<u32>,
) -> EnrollPlan {
    match now.phase {
        LocalMachinePhase::Uninitialized => EnrollPlan::Fresh(()),
        LocalMachinePhase::Joining | LocalMachinePhase::Participating
            if now.machine.as_ref() == Some(wanted) && stored_mtu == wanted_mtu =>
        {
            EnrollPlan::Replay(wanted.clone())
        }
        LocalMachinePhase::Joining
        | LocalMachinePhase::Participating
        | LocalMachinePhase::Resetting
        | LocalMachinePhase::Unrecognized(_) => EnrollPlan::Conflict(now.clone()),
    }
}

impl PreparedReset {
    pub(crate) fn commit(self, store: &mut LocalMachineStore) -> Result<(), StoreError> {
        let mut current = store.record.clone();
        current
            .selected_endpoints
            .clone_from(&self.original.selected_endpoints);
        if store.data_dir != self.data_dir || current != self.original {
            return Err(StoreError::ResetPreparationLost(store.data_dir.clone()));
        }
        fs::rename(
            self.data_dir.join(PENDING_RESET_FILE_NAME),
            path(&self.data_dir),
        )?;
        store.record = self.resetting.clone();
        if let Err(error) = File::open(&self.data_dir).and_then(|directory| directory.sync_all()) {
            eprintln!(
                "failed to sync committed local Machine reset: {error}",
                error = ployz_core::error_chain::inline(&error),
            );
        }
        Ok(())
    }
}

impl Drop for PreparedReset {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.data_dir.join(PENDING_RESET_FILE_NAME));
    }
}

impl Drop for LocalMachineStore {
    fn drop(&mut self) {
        // A concurrently forked child can briefly inherit the flock before exec closes the fd.
        let _ = fs2::FileExt::unlock(&self._lock);
    }
}

/// A store opened by the daemon. A reset that stopped before clearing the data
/// directory comes back as [`Opened::Resetting`], so the caller removes what
/// still runs from that directory before it is deleted.
pub enum Opened {
    Ready(LocalMachineStore),
    Resetting(InterruptedReset),
}

pub struct InterruptedReset(LocalMachineStore);

impl InterruptedReset {
    #[must_use]
    pub fn record(&self) -> &LocalMachineRecord {
        self.0.record()
    }

    pub fn complete(self) -> Result<LocalMachineStore, StoreError> {
        let store = self.0;
        store.complete_reset()?;
        let data_dir = store.data_dir.clone();
        let run_dir = store.run_dir.clone();
        drop(store);
        match LocalMachineStore::open_with_admission(&data_dir, run_dir)? {
            Opened::Ready(store) => Ok(store),
            Opened::Resetting(_) => Err(StoreError::ResetInterrupted(data_dir)),
        }
    }
}

impl LocalMachineStore {
    /// Check the disk before starting any writer. A restart can run while its
    /// installer holds the installation lock, so this takes neither lock.
    ///
    /// # Errors
    ///
    /// Refuses an incompatible record or a directory a fresh Machine cannot claim.
    pub fn check_data_dir(data_dir: &Path) -> Result<Option<LocalMachineRecord>, StoreError> {
        let record = Self::committed_record(data_dir)?;
        if record.is_none() {
            claim_data_dir(data_dir)?;
        }
        Ok(record)
    }

    pub(crate) fn committed_record(
        data_dir: &Path,
    ) -> Result<Option<LocalMachineRecord>, StoreError> {
        validate_data_dir(data_dir)?;
        if data_dir.is_symlink() {
            validate_data_dir(&fs::canonicalize(data_dir)?)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(path(data_dir));
        let mut file = match file {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() > 1 {
            return Err(StoreError::IncompatibleRecord);
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        // A serde error can quote a private field from the record.
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| StoreError::IncompatibleRecord)
    }

    /// # Errors
    ///
    /// Returns [`StoreError::ResetInterrupted`] when the record is Resetting:
    /// only the daemon may finish that reset.
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, StoreError> {
        let data_dir = data_dir.as_ref();
        match Self::open_with_admission(data_dir, data_dir.join(".run"))? {
            Opened::Ready(store) => Ok(store),
            Opened::Resetting(_) => Err(StoreError::ResetInterrupted(data_dir.to_owned())),
        }
    }

    pub fn open_with_admission(
        data_dir: impl AsRef<Path>,
        run_dir: impl AsRef<Path>,
    ) -> Result<Opened, StoreError> {
        let data_dir = data_dir.as_ref().to_owned();
        let run_dir = run_dir.as_ref().to_owned();
        Self::check_data_dir(&data_dir)?;
        fs::create_dir_all(&data_dir)?;
        fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o711))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(data_dir.join(LOCK_FILE_NAME))?;
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                StoreError::AlreadyRunning(data_dir.clone())
            } else {
                StoreError::Io(error)
            }
        })?;
        let record = match Self::check_data_dir(&data_dir)? {
            Some(record) => record,
            None => {
                clear_temporary(&data_dir)?;
                let record = LocalMachineRecord::parse(
                    LocalMachineBody::Uninitialized {
                        id: MachineId::random(),
                    },
                    WireGuardPrivateKey::generate(),
                    super::WaypostSecret(iroh::SecretKey::generate().to_bytes()),
                )?;
                save(&data_dir, &record)?;
                record
            }
        };

        let mut store = Self {
            data_dir: data_dir.clone(),
            record,
            restart: tokio::sync::watch::Sender::new(false),
            _lock: lock,
            admission_lock: Arc::new(tokio::sync::RwLock::new(())),
            run_dir: run_dir.clone(),
            mutation_gate: crate::mutation::MutationGate::new(&run_dir, &data_dir),
            sealing: tokio::sync::watch::Sender::new(SealingKey::observe(&data_dir)),
        };
        if store.record.phase() == LocalMachinePhase::Resetting {
            return Ok(Opened::Resetting(InterruptedReset(store)));
        }
        store.spend_first_key_if_enrolled()?;
        if let Some(directory) = store.record.read_directory(&data_dir)? {
            store.replace_directory(&directory)?;
        }
        store.refresh_on_open()?;
        Ok(Opened::Ready(store))
    }

    /// Run `edit` on a copy of the record and keep what it left: the file is written even
    /// when the copy equals the record, which recreates a file that went missing, and a
    /// refusal from `edit` or a failed write leaves the record, and the file, as they were.
    /// The store holds the copy only once the file does.
    fn commit<R, E: From<StoreError>>(
        &mut self,
        edit: impl FnOnce(&mut LocalMachineRecord) -> Result<R, E>,
    ) -> Result<R, E> {
        let mut updated = self.record.clone();
        let answer = edit(&mut updated)?;
        save(&self.data_dir, &updated)?;
        self.record = updated;
        Ok(answer)
    }

    /// As [`Self::commit`], except a copy equal to the record writes nothing.
    fn commit_if_changed<R, E: From<StoreError>>(
        &mut self,
        edit: impl FnOnce(&mut LocalMachineRecord) -> Result<R, E>,
    ) -> Result<R, E> {
        let mut updated = self.record.clone();
        let answer = edit(&mut updated)?;
        if updated != self.record {
            save(&self.data_dir, &updated)?;
            self.record = updated;
        }
        Ok(answer)
    }

    #[must_use]
    pub fn record(&self) -> &LocalMachineRecord {
        &self.record
    }

    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(super) fn replace_directory(
        &mut self,
        directory: &super::waypost::directory::Directory,
    ) -> Result<(), StoreError> {
        if self.record.phase() == LocalMachinePhase::Resetting {
            return Err(StoreError::AlreadyResetting);
        }
        self.commit_if_changed(|record| record.apply_directory(directory))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_assignments_for_test(&mut self, machines: Vec<Machine>) {
        self.record.set_assignments_for_test(machines);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_membership_cluster_for_test(&mut self, cluster: ployz_core::SealingPublicKey) {
        self.commit::<_, StoreError>(|record| {
            record.membership_cluster = Some(cluster);
            Ok(())
        })
        .expect("the test record saves");
    }

    pub(super) fn commit_facts(
        &mut self,
        facts: Vec<super::waypost::directory::Fact>,
    ) -> Result<(), StoreError> {
        use super::waypost::directory::invalid;
        if self.record.phase() == LocalMachinePhase::Resetting {
            return Err(StoreError::AlreadyResetting);
        }
        let mut next = self
            .record
            .read_directory(&self.data_dir)?
            .ok_or_else(invalid)?;
        // A crash can leave a signed extension ahead of the checkpoint.
        // Install it before retrying another decision against that revision.
        if next != *self.record.history {
            self.replace_directory(&next)?;
            return Err(invalid().into());
        }
        for item in facts {
            next.push(item)?;
        }
        if next == *self.record.history {
            return Ok(());
        }
        let mut updated = self.record.clone();
        updated.apply_directory(&next)?;
        next.write(&self.data_dir, &updated)?;
        if let Err(error) = save(&self.data_dir, &updated) {
            // The signed file is ahead of its checkpoint. Stop using the old
            // roster now. Reopen verifies the extension before exposing it.
            self.record.journal_active.clear();
            self.restart.send_replace(true);
            return Err(error);
        }
        self.record = updated;
        Ok(())
    }

    fn refresh_on_open(&mut self) -> Result<(), StoreError> {
        let runtime = crate::host_facts::local_runtime_blocking(&self.data_dir);
        self.commit_if_changed(|record| {
            record.merge_removals(&[]);
            if let LocalMachineBody::Joining { machine, .. }
            | LocalMachineBody::Participating { machine, .. } = &mut record.body
            {
                machine.runtime = runtime;
            }
            Ok(())
        })
    }

    pub fn begin_reset(&mut self) -> Result<(), StoreError> {
        let prepared = self.prepare_reset()?;
        prepared.commit(self)
    }

    pub(crate) fn prepare_reset(&self) -> Result<PreparedReset, StoreError> {
        if self.record.phase() == LocalMachinePhase::Resetting {
            return Err(StoreError::AlreadyResetting);
        }
        let resetting = self.record.clone().into_resetting();
        write_record(&self.data_dir.join(PENDING_RESET_FILE_NAME), &resetting)?;
        File::open(&self.data_dir)?.sync_all()?;
        Ok(PreparedReset {
            data_dir: self.data_dir.clone(),
            original: self.record.clone(),
            resetting,
        })
    }

    /// Persist a fresh enrollment without the leftovers check `LocalMachine::enroll`
    /// runs first, for tests that hold only a store. A replay or a conflict changes
    /// nothing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn enroll(&mut self, request: EnrollRequest) -> Result<EnrollPlan, StoreError> {
        self.enroll_with(request, None)
    }

    /// As [`Self::enroll`], for a founding that holds no Sealing Key until it recovers
    /// the one `recovery` names.
    #[cfg(any(test, feature = "test-support"))]
    pub fn enroll_for_recovery(
        &mut self,
        request: EnrollRequest,
        recovery: RecoverySeed,
    ) -> Result<EnrollPlan, StoreError> {
        self.enroll_with(request, Some(recovery))
    }

    #[cfg(any(test, feature = "test-support"))]
    fn enroll_with(
        &mut self,
        request: EnrollRequest,
        recovery: Option<RecoverySeed>,
    ) -> Result<EnrollPlan, StoreError> {
        let now = ployz_core::authority::Timestamp::now();
        let file = self.first_key_file();
        let held = file.lock()?;
        let first_key = held.read()?;
        Ok(
            match self.plan_enrollment(request, recovery, first_key.as_ref(), now)? {
                EnrollPlan::Fresh(installation) => {
                    self.install(installation, now)?;
                    held.spend(now)?;
                    EnrollPlan::Fresh(())
                }
                EnrollPlan::Replay(machine) => EnrollPlan::Replay(machine),
                EnrollPlan::Conflict(now) => EnrollPlan::Conflict(now),
            },
        )
    }

    /// The First Key file beside this store's data directory.
    pub(crate) fn first_key_file(&self) -> FirstKeyFile {
        FirstKeyFile::beside(&self.data_dir)
    }

    /// Mark the First Key Spent on a disk that enrolled, holding its lock: an enrollment
    /// that crashed before it spent the key, or a disk from before First Keys.
    fn spend_first_key_if_enrolled(&self) -> Result<(), StoreError> {
        if self.record.enrolled() {
            self.first_key_file()
                .lock()?
                .spend(ployz_core::authority::Timestamp::now())?;
        }
        Ok(())
    }

    /// Whether this Machine takes the request fresh, with the Installation it would
    /// persist, already holds it, or holds another enrollment. `now` is this Machine's
    /// floored clock, which a Member's join approval must be open at. `first_key` is what
    /// the First Key file holds, read under its lock, which the caller keeps until it
    /// spends the key after the install.
    pub fn plan_enrollment(
        &self,
        request: EnrollRequest,
        recovery: Option<RecoverySeed>,
        first_key: Option<&FirstKey>,
        now: ployz_core::authority::Timestamp,
    ) -> Result<EnrollPlan<Installation>, StoreError> {
        if self.record.enrollment.as_ref() == Some(&request) {
            // A replay founds for the same awaited key, or for none, as the first did.
            let awaited = |seed: Option<&RecoverySeed>| seed.map(|seed| seed.expected_public_key);
            let same = awaited(self.record.recovery_seed()) == awaited(recovery.as_ref());
            return Ok(match (self.record.phase(), self.record.machine()) {
                (LocalMachinePhase::Joining | LocalMachinePhase::Participating, Some(machine))
                    if same =>
                {
                    EnrollPlan::Replay(machine.clone())
                }
                _ => EnrollPlan::Conflict(self.record.now()),
            });
        }
        let enrollment = request.clone();
        let EnrollRequest {
            role,
            wireguard_mtu,
            pinned,
        } = request;
        let Enrolled {
            machine,
            installing,
            sealing_key,
            floors,
            keys,
            removed,
        } = match role {
            EnrollAs::Founder {
                name,
                cluster_network,
                initial_policy,
                public_ip,
                advertised_endpoints,
                grant,
            } => Enrolled {
                keys: founding_keys(grant.as_ref(), first_key)?,
                ..self.founder(
                    name,
                    FoundingCluster {
                        network: cluster_network,
                        recovery,
                        grant,
                    },
                    initial_policy,
                    public_ip,
                    advertised_endpoints,
                )?
            },
            EnrollAs::Member { .. } if recovery.is_some() => {
                return Err(StoreError::RecoveryWithoutFounding);
            }
            EnrollAs::Member { registration, pin } => {
                // After publication Cloud returns the assignment without its capsule.
                // Replay the installed join even if the snapshot's versions advanced.
                let assigned = &registration.assigned_machine;
                if let LocalMachineBody::Joining { machine, .. } = &self.record.body
                    && registration.sealing_key.is_none()
                    && machine.join_approval.is_some()
                    && machine.join_approval == assigned.join_approval
                    && Member::from(machine) == Member::from(assigned)
                    && self.record.wireguard_mtu == wireguard_mtu
                {
                    return Ok(EnrollPlan::Replay(machine.clone()));
                }
                self.member(registration, pin, first_key, now)?
            }
        };
        let plan = plan_enroll(
            &self.record.now(),
            self.record.wireguard_mtu,
            &machine,
            wireguard_mtu,
        );
        Ok(plan.installing(Installation {
            machine,
            installing,
            sealing_key,
            floors,
            keys,
            removed,
            wireguard_mtu,
            pinned,
            enrollment,
        }))
    }

    fn founder(
        &self,
        name: ployz_core::MachineName,
        cluster: FoundingCluster,
        initial_policy: ployz_core::InitialMachinePolicy,
        public_ip: Option<std::net::IpAddr>,
        advertised_endpoints: Vec<ployz_core::AdvertisedEndpoint>,
    ) -> Result<Enrolled, StoreError> {
        if advertised_endpoints.is_empty() {
            return Err(StoreError::MissingEndpoints);
        }
        let machine = Machine {
            labels: initial_policy.labels,
            accepts_builds: initial_policy.accepts_builds,
            accepts_services: initial_policy.accepts_services,
            accepts_ingress: initial_policy.accepts_ingress,
            id: self.record.id(),
            name,
            subnet: allocate_machine_subnet(cluster.network, []).map_err(|error| {
                StoreError::InvalidNetwork(ployz_core::error_chain::inline(&error))
            })?,
            public_key: self.record.wireguard_private_key.public_key(),
            waypost_key: self.record.waypost_key(),
            public_ip,
            advertised_endpoints,
            runtime: crate::host_facts::local_runtime_blocking(&self.data_dir),
            join_approval: None,
            build_concurrency: None,
        };
        let sealing_key = cluster.recovery.is_none().then(SealingKey::generate);
        Ok(Enrolled {
            machine,
            installing: Installing::Founding(cluster),
            sealing_key,
            floors: Floors::new(),
            keys: ployz_core::authority::TrustedKeys::default(),
            removed: Removed::default(),
        })
    }

    /// A Member's enrollment, admitted only under an approved capsule: one that opens to this
    /// Machine and carries a join approval signed by a key in `pin` or by the Waiting First
    /// Key, and the trust its admitting Machine sealed after the floors. The joiner trusts
    /// exactly that sealed trust: no key a relayed body lists. Anything else is refused and
    /// the record stays as it was.
    fn member(
        &self,
        registration: Registered,
        pin: Option<ployz_core::JoinPin>,
        first_key: Option<&FirstKey>,
        now: ployz_core::authority::Timestamp,
    ) -> Result<Enrolled, StoreError> {
        let Registered {
            assigned_machine: mut machine,
            sealing_key,
            devices: _,
            grants: _,
            restrictions: _,
        } = registration;
        if self.record.id() != machine.id {
            return Err(StoreError::IdentityMismatch);
        }
        if self.record.wireguard_private_key.public_key() != machine.public_key
            || self.record.waypost_key() != machine.waypost_key
        {
            return Err(StoreError::KeyMismatch);
        }
        if machine.advertised_endpoints.is_empty() {
            return Err(StoreError::MissingEndpoints);
        }
        let anchor = join_anchor(pin.as_ref(), first_key)?;
        let opened = sealing_key
            .map(|sealed| SealingKey::open_join(&sealed, &self.record.wireguard_private_key))
            .transpose()?;
        let Some(crate::sealing_key::OpenedJoin {
            key: sealing_key,
            approval: Some(approval),
            floors,
            trust,
        }) = opened
        else {
            return Err(StoreError::JoinRefused(
                ployz_core::authority::AuthorityRefusal::Unsigned {
                    purpose: ployz_core::authority::Purpose::Join,
                },
            ));
        };
        let body = ployz_core::authority::join::verify_as_joiner(
            &approval,
            &anchor,
            &(&machine).into(),
            Some(sealing_key.public_key()),
            now,
        )
        .map_err(|refusal| not_first_key(refusal, first_key))?;
        let Some(trust) = trust else {
            return Err(StoreError::JoinTrustMissing {
                admitting: body.admitting_machines.first().copied(),
            });
        };
        let approved_by = match body.signer {
            ployz_core::authority::SignerKey::Device(signer) => {
                ployz_core::authority::PasskeyApprover::Device {
                    code: signer.code(),
                }
            }
            ployz_core::authority::SignerKey::Passkey(_) => {
                ployz_core::authority::PasskeyApprover::Unknown
            }
        };
        let roster = RosterIdentity {
            root: trust.roster_root,
            network: body.network,
        };
        let (keys, removed) = sealed_trust(trust, approved_by)?;
        super::check_contacts(&machine, &body)?;
        machine.join_approval = Some(approval);
        machine.runtime = crate::host_facts::local_runtime_blocking(&self.data_dir);
        Ok(Enrolled {
            machine,
            installing: Installing::Joining { roster },
            sealing_key: Some(sealing_key),
            floors,
            keys,
            removed,
        })
    }

    /// Persist a fresh enrollment. A join's approval, and the bundle it rides in, must
    /// still be open at `now`, this Machine's floored clock, so work done since the plan
    /// can't carry an approval past its window.
    pub fn install(
        &mut self,
        installation: Installation,
        now: ployz_core::authority::Timestamp,
    ) -> Result<(), StoreError> {
        self.require_uninitialized()?;
        if let Installing::Joining { .. } = &installation.installing {
            let approval =
                installation
                    .machine
                    .join_approval
                    .as_ref()
                    .ok_or(StoreError::JoinRefused(
                        ployz_core::authority::AuthorityRefusal::Unsigned {
                            purpose: ployz_core::authority::Purpose::Join,
                        },
                    ))?;
            ployz_core::authority::join::windows(approval, now).map_err(StoreError::JoinRefused)?;
        }
        self.set_sealing_key(installation.sealing_key.as_ref())?;
        // A recovery founder holds no key yet: it is bound to the one its seed names, so
        // only that key can end its wait.
        let cluster = match (&installation.sealing_key, &installation.installing) {
            (Some(key), _) => Some(key.public_key()),
            (None, Installing::Founding(cluster)) => cluster
                .recovery
                .as_ref()
                .map(|seed| seed.expected_public_key),
            (None, Installing::Joining { .. }) => None,
        };
        let data = self.data_dir.clone();
        self.commit(|installed| {
            installed.body = match installation.installing {
                Installing::Founding(cluster) => LocalMachineBody::Participating {
                    machine: installation.machine,
                    origin: ParticipationOrigin::Founder { cluster },
                },
                Installing::Joining { roster } => LocalMachineBody::Joining {
                    roster,
                    machine: installation.machine,
                    awaits_restrictions: true,
                },
            };
            let joins = installed.phase() == LocalMachinePhase::Joining;
            installed.membership_cluster = cluster;
            installed.enrollment = Some(installation.enrollment);
            installed.wireguard_mtu = installation.wireguard_mtu;
            installed.pinned_addresses = installation.pinned;
            if joins {
                installed
                    .management_clients
                    .retain(|label, _| !DeviceCode::reserves(label));
            }
            installed.passkeys = installation.keys.passkeys().cloned().collect();
            installed.grants = installation.keys.grants().cloned().collect();
            for key in installation.removed.keys {
                if !installed.removed_keys.contains(&key) {
                    installed.removed_keys.push(key);
                }
            }
            for key in installation.removed.grants {
                if !installed.removed_grants.contains(&key) {
                    installed.removed_grants.push(key);
                }
            }
            installed.merge_removals(&installation.removed.members);
            installed
                .management_clients
                .extend(installation.keys.devices().map(|key| {
                    (
                        key.label(),
                        ManagementClientSlot::Live(LiveSlot::Active {
                            accepted: ClientKey::from(key),
                        }),
                    )
                }));
            installed.start_directory(&data)
        })
    }

    pub(crate) fn set_sealing_key(&mut self, key: Option<&SealingKey>) -> io::Result<()> {
        SealingKey::set(&self.data_dir, key)?;
        if self.record.cluster_machine().is_some() && self.record.membership_cluster.is_none() {
            self.commit::<_, StoreError>(|record| {
                record.membership_cluster = key.map(SealingKey::public_key);
                Ok(())
            })
            .map_err(io::Error::other)?;
        }
        self.sealing
            .send_replace(SealingKey::observe(&self.data_dir));
        Ok(())
    }

    /// The ingress role is only ever the signed setting. It is signed before
    /// the rest of the profile is kept, and the local row reads it back from
    /// the history, so a failed profile write leaves no second answer.
    pub fn update(
        &mut self,
        mut update: MachineUpdate,
        visible: &[Machine],
    ) -> Result<Machine, StoreError> {
        let pinned = self.record.pinned_addresses.with_update(&update);
        if let Some(accepts) = update.accepts_ingress.take() {
            self.sign_ingress(accepts)?;
        }
        self.apply(update, visible, pinned)
    }

    fn sign_ingress(&mut self, accepts: bool) -> Result<bool, StoreError> {
        let member = super::waypost::owner(&self.record).ok_or(StoreError::NotParticipating)?;
        self.write_setting(super::waypost::setting::Value::Ingress { member, accepts })
    }

    /// Sign one Cluster setting that replaces every held change to its subject.
    /// Returns whether anything changed.
    pub(crate) fn write_setting(
        &mut self,
        value: super::waypost::setting::Value,
    ) -> Result<bool, StoreError> {
        use super::waypost::{
            directory::Fact,
            setting::{Admission, Setting, Share},
        };
        let record = &self.record;
        if record.phase() != LocalMachinePhase::Participating || record.assignments().is_empty() {
            return Err(StoreError::NotParticipating);
        }
        let Some((generation, after)) = record.setting_next(&value) else {
            return Ok(false);
        };
        let item = Setting::issue(record, generation, after, value)?;
        if record.admit_setting(&item, &record.history, false) != Admission::Accept {
            return Err(StoreError::NotParticipating);
        }
        let share = record.history.share(&item);
        let mut room = record.history.setting_room()?;
        if !room.take(share, &item)? || (share == Share::Unsigned && !room.keeps_signed()) {
            if record.reads(&item.value) {
                return Ok(false);
            }
            return Err(if share == Share::End {
                StoreError::RuleEndsFull
            } else {
                StoreError::SettingsFull
            });
        }
        self.commit_facts(vec![Fact::Setting(Box::new(item))])?;
        Ok(true)
    }

    /// Replace the unpinned public IP and Advertised Endpoints with `discovered`.
    ///
    /// # Errors
    /// Rejects a Machine that is not participating, an empty endpoint list, or a failed save.
    pub fn rediscover(
        &mut self,
        discovered: DiscoveredNetwork,
    ) -> Result<Rediscovered, StoreError> {
        let LocalMachineBody::Participating { machine, .. } = &self.record.body else {
            return Err(StoreError::NotParticipating);
        };
        let pinned = self.record.pinned_addresses;
        // Without an IPv4 route, a stored IPv4 public IP was a NAT64 gateway's.
        let foreign = !discovered.ipv4_route && machine.public_ip.is_some_and(|ip| ip.is_ipv4());
        if !pinned.public_ip
            && discovered.public_ip.is_none()
            && machine.public_ip.is_some()
            && !foreign
        {
            return Ok(Rediscovered::PublicIpLookupFailed);
        }
        let update = MachineUpdate {
            public_ip: match discovered.public_ip {
                Some(address) if !pinned.public_ip && machine.public_ip != Some(address) => {
                    PublicIpUpdate::Set(address)
                }
                None if !pinned.public_ip && foreign => PublicIpUpdate::Remove,
                _ => PublicIpUpdate::Keep,
            },
            advertised_endpoints: (!pinned.advertised_endpoints
                && discovered.endpoints != machine.advertised_endpoints)
                .then_some(discovered.endpoints),
            ..MachineUpdate::default()
        };
        if update.is_empty() {
            return Ok(Rediscovered::Unchanged);
        }
        self.apply(update, &[], pinned)
            .map(|machine| Rediscovered::Updated(Box::new(machine)))
    }

    fn apply(
        &mut self,
        update: MachineUpdate,
        visible: &[Machine],
        pinned: PinnedAddresses,
    ) -> Result<Machine, StoreError> {
        self.commit(|record| {
            let LocalMachineBody::Participating { machine, .. } = &mut record.body else {
                return Err(StoreError::NotParticipating);
            };
            let updated = apply_machine_update(machine, visible, update)?;
            *machine = updated.clone();
            record.pinned_addresses = pinned;
            Ok(updated)
        })
    }

    fn require_uninitialized(&self) -> Result<(), StoreError> {
        if matches!(self.record.body, LocalMachineBody::Uninitialized { .. }) {
            Ok(())
        } else {
            Err(StoreError::AlreadyInitialized)
        }
    }

    pub fn complete_catch_up(&mut self) -> Result<(), StoreError> {
        self.commit(|record| {
            let LocalMachineBody::Joining {
                roster,
                machine,
                awaits_restrictions,
                ..
            } = record.body.clone()
            else {
                return Err(StoreError::NotJoining);
            };
            if awaits_restrictions {
                return Err(StoreError::JoinRestrictionsPending);
            }
            if !record.accepts_machine(&machine) {
                return Err(StoreError::JoinAssignmentPending);
            }
            record.body = LocalMachineBody::Participating {
                machine,
                origin: ParticipationOrigin::Join { roster },
            };
            Ok(())
        })
    }

    /// Take the restrictions this joiner's admitting Machine answered its confirmation with,
    /// or a holder sealed beside the Sealing Key over Share, in one write: stop trusting each
    /// removed key, hold it and each removed Member removed, and stop waiting, so a joiner
    /// may participate. Unlike [`Self::remove_key`] the last key goes too: the other Machine
    /// removed it. Taking them again changes nothing.
    ///
    /// # Errors
    /// Returns [`StoreError::NotJoining`] when this Machine neither joins nor participates,
    /// and a storage error if the updated record cannot be saved atomically.
    pub(crate) fn apply_join_restrictions(
        &mut self,
        _held: &KeyChangeHeld,
        set: &ployz_core::JoinRestrictionSet,
    ) -> Result<(), StoreError> {
        self.commit_if_changed(|record| {
            match &mut record.body {
                LocalMachineBody::Joining {
                    awaits_restrictions,
                    ..
                } => *awaits_restrictions = false,
                LocalMachineBody::Participating { .. } => {}
                LocalMachineBody::Uninitialized { .. } | LocalMachineBody::Resetting { .. } => {
                    return Err(StoreError::NotJoining);
                }
            }
            for key in &set.removed_keys {
                if !matches!(key, KeyRef::Client { .. }) && !record.removed_keys.contains(key) {
                    record.removed_keys.push(*key);
                }
                match *key {
                    KeyRef::Signing { key } => {
                        let signing = SigningPublicKey::from(key);
                        if record.grants.iter().any(|held| held.grant.key == signing)
                            && !record.removed_grants.contains(&signing)
                        {
                            record.removed_grants.push(signing);
                        }
                        record.grants.retain(|held| held.grant.key != signing);
                        let label = key.label();
                        if let Some(was) = record
                            .management_clients
                            .get(&label)
                            .and_then(|slot| slot.live())
                            .filter(|live| live.accepted() == Some(ClientKey::from(key)))
                        {
                            record
                                .management_clients
                                .insert(label, ManagementClientSlot::Cleared { was });
                        }
                    }
                    KeyRef::Passkey { key } => {
                        record
                            .passkeys
                            .retain(|held| held.passkey.public_key != key);
                    }
                    KeyRef::Client { key } => record.forget_client(key),
                }
            }
            record.merge_removals(&set.removed_members);
            Ok(())
        })
    }

    /// Hold each of `grants` as removed as a CI or agent key, as another Member sealed them
    /// beside its removals. A key this Machine doesn't hold removed is skipped.
    ///
    /// # Errors
    /// Returns a storage error if the updated record cannot be saved atomically.
    pub(crate) fn hold_removed_grants(
        &mut self,
        grants: &[SigningPublicKey],
    ) -> Result<(), StoreError> {
        self.commit_if_changed(|record| {
            for key in grants {
                if record.removes_key(&KeyRef::Signing { key: (*key).into() })
                    && !record.removed_grants.contains(key)
                {
                    record.removed_grants.push(*key);
                }
            }
            Ok(())
        })
    }

    pub fn persist_selected_endpoints(
        &mut self,
        selections: impl IntoIterator<Item = (MachineId, SelectedEndpoint)>,
    ) -> Result<(), StoreError> {
        self.commit_if_changed(|record| {
            record.selected_endpoints.extend(selections);
            Ok(())
        })
    }

    /// Stage a fresh client key in `label`'s slot, beside any key it has accepted.
    /// A Cleared tombstone is replaced.
    ///
    /// # Errors
    /// Returns a storage error if the updated record cannot be saved atomically.
    pub fn stage_management_client(
        &mut self,
        label: ManagementClientLabel,
        pending: ClientKey,
    ) -> Result<(), StoreError> {
        let slot = match self.record.accepted_client(&label) {
            Some(accepted) => ManagementClientSlot::Live(LiveSlot::Rotating { accepted, pending }),
            None => ManagementClientSlot::Live(LiveSlot::Pending { pending }),
        };
        self.commit(|record| {
            record.management_clients.insert(label, slot);
            Ok(())
        })
    }

    /// Turn `label`'s slot into a Cleared tombstone of its public keys, in one write.
    /// An absent label stays absent and a tombstone stays unchanged, without a write.
    ///
    /// # Errors
    /// Returns a storage error if the updated record cannot be saved atomically.
    pub(crate) fn clear_management_client(
        &mut self,
        _held: &KeyChangeHeld,
        label: &ManagementClientLabel,
    ) -> Result<(), StoreError> {
        let Some(was) = self
            .record
            .management_clients
            .get(label)
            .and_then(|slot| slot.live())
        else {
            return Ok(());
        };
        self.commit(|record| {
            record
                .management_clients
                .insert(label.clone(), ManagementClientSlot::Cleared { was });
            Ok(())
        })
    }

    /// Commit a pending key for its holder's first operational RPC, after identity
    /// verification, in a slot that accepted no key, so the write trusts the key and retires
    /// none. Returns `false`, without a write, when the slot accepted a key, which only
    /// [`Self::activate_management_client`] retires; `true` when the write landed or the key
    /// is no longer pending.
    ///
    /// # Errors
    /// Returns a storage error if the updated record cannot be saved atomically.
    pub(crate) fn activate_unrotated_client(
        &mut self,
        remote: ClientKey,
    ) -> Result<bool, StoreError> {
        let Some(label) = self.record.pending_label(&remote).cloned() else {
            return Ok(true);
        };
        if self.record.accepted_client(&label).is_some() {
            return Ok(false);
        }
        self.commit::<_, StoreError>(|record| {
            record.management_clients.insert(
                label,
                ManagementClientSlot::Live(LiveSlot::Active { accepted: remote }),
            );
            Ok(())
        })?;
        Ok(true)
    }

    /// Commit a pending key for its holder's first operational RPC, after identity verification.
    ///
    /// # Errors
    /// Returns a storage error if the updated record cannot be saved atomically.
    pub fn activate_management_client(
        &mut self,
        _held: &KeyChangeHeld,
        remote: ClientKey,
    ) -> Result<(), StoreError> {
        let Some(label) = self.record.pending_label(&remote).cloned() else {
            return Ok(());
        };
        self.commit(|record| {
            record.management_clients.insert(
                label,
                ManagementClientSlot::Live(LiveSlot::Active { accepted: remote }),
            );
            Ok(())
        })
    }

    /// Admit `key` as an accepted client in the slot its [`DeviceCode`] names, in one
    /// write. Returns `false`, without a write, when the slot already holds exactly it.
    /// It only adds a key: one whose code another live key's slot holds is refused, since
    /// replacing that key would remove it without the locks a removal takes.
    ///
    /// # Errors
    /// Returns [`StoreError::KeyRemoved`] for a key this Machine removed,
    /// [`StoreError::CodeHeld`] when another live key holds its slot, and a storage error
    /// if the updated record cannot be saved atomically.
    pub fn approve_device(&mut self, key: DeviceKey) -> Result<bool, StoreError> {
        if self.record.removes_key(&KeyRef::Signing { key }) {
            return Err(StoreError::KeyRemoved(KeyRef::Signing { key }));
        }
        let label = key.label();
        let slot = ManagementClientSlot::Live(LiveSlot::Active {
            accepted: ClientKey::from(key),
        });
        let was = self.record.management_clients.get(&label).copied();
        if was.is_some_and(|was| was.live().is_some() && was != slot) {
            return Err(StoreError::CodeHeld(key.code()));
        }
        let held = was == Some(slot);
        self.commit_if_changed::<_, StoreError>(|record| {
            record.management_clients.insert(label, slot);
            Ok(())
        })?;
        Ok(!held)
    }

    /// Remove the key `code` names, as [`Self::remove_key`] does: the Device its slot holds,
    /// or the trusted passkey or grant with that code. Returns whether any held it.
    ///
    /// # Errors
    /// Returns [`StoreError::AmbiguousCode`] when `code` names more than one key here, and
    /// otherwise as [`Self::remove_key`].
    pub fn remove_by_code(
        &mut self,
        held: &KeyChangeHeld,
        code: DeviceCode,
    ) -> Result<bool, StoreError> {
        let device = self
            .record
            .management_clients
            .get(&code.label())
            .and_then(|slot| slot.accepted())
            .map(|accepted| KeyRef::Signing {
                key: DeviceKey::from_bytes(*accepted.as_bytes()),
            });
        let passkeys = self
            .record
            .passkeys
            .iter()
            .filter(|held| held.passkey.code() == code)
            .map(|held| KeyRef::Passkey {
                key: held.passkey.public_key,
            });
        let grants = self
            .record
            .grants
            .iter()
            .filter(|held| held.grant.key.code() == code)
            .map(|held| KeyRef::Signing {
                key: held.grant.key.into(),
            });
        let clients = self
            .record
            .clients
            .iter()
            .map(|client| KeyRef::Client { key: client.key })
            .filter(|client| client.code() == code);
        let mut named: Vec<KeyRef> = device
            .into_iter()
            .chain(passkeys)
            .chain(grants)
            .chain(clients)
            .collect();
        named.dedup();
        match named.as_slice() {
            [] => Ok(false),
            [key] => self.remove_key(held, *key),
            _ => Err(StoreError::AmbiguousCode(code)),
        }
    }

    /// Stop trusting `key` for good, in one write: drop it from the trusted keys, clearing a
    /// Device's slot or dropping a grant, and add it to the removed keys, so no later
    /// approval trusts it here again. A key this Machine never trusted is still marked
    /// removed. Returns whether it was trusted.
    ///
    /// # Errors
    /// Returns [`StoreError::LastKey`] when `key` is the last person's or full CLI key this
    /// Machine trusts, which alone change keys, and a storage error if the updated record
    /// cannot be saved atomically.
    pub fn remove_key(&mut self, _held: &KeyChangeHeld, key: KeyRef) -> Result<bool, StoreError> {
        self.remove(key, false)
    }

    /// Stop trusting the CI or agent key `key` for good, as [`Self::remove_key`] does, and
    /// keep that it was removed as one. With `retired`, only while `key` holds the grant
    /// issued when the rotation read it and the new key holds its grant beside it, checked
    /// in the same write, so a change made after that read never lands only to be lost.
    /// A key a removal from before typed tombstones already removed stays as it is.
    ///
    /// # Errors
    /// Returns [`StoreError::NotGrant`] when `key` is a Device here,
    /// [`StoreError::GrantMoved`] when either grant `retired` names isn't the one held
    /// here, and what [`Self::remove_key`] returns.
    pub(crate) fn remove_grant(
        &mut self,
        _held: &KeyChangeHeld,
        key: SigningPublicKey,
        retired: Option<Retired>,
    ) -> Result<bool, StoreError> {
        let removed = KeyRef::Signing { key: key.into() };
        if self.record.devices().any(|device| device == key.into()) {
            return Err(StoreError::NotGrant(key.code()));
        }
        let issued = |key: SigningPublicKey| {
            self.record
                .grants
                .iter()
                .find(|held| held.grant.key == key)
                .map(|held| held.grant.issued_at)
        };
        if let Some(retired) = retired {
            if issued(key) != Some(retired.issued_at) {
                return Err(StoreError::GrantMoved(key.code()));
            }
            if retired.by == key || issued(retired.by) != Some(retired.by_issued_at) {
                return Err(StoreError::GrantMoved(retired.by.code()));
            }
        }
        if self.record.removes_key(&removed) && !self.record.removed_grants.contains(&key) {
            return Ok(false);
        }
        self.remove(removed, true)
    }

    fn remove(&mut self, key: KeyRef, grant: bool) -> Result<bool, StoreError> {
        let trusted = self.record.trusted_keys();
        let holds = |held: &ployz_core::authority::TrustedKey| match (key, held) {
            (KeyRef::Signing { key }, _) => held.signing_key() == Some(key.into()),
            (KeyRef::Passkey { key }, ployz_core::authority::TrustedKey::Passkey(passkey)) => {
                passkey.passkey.public_key == key
            }
            (KeyRef::Passkey { .. } | KeyRef::Client { .. }, _) => false,
        };
        let held = match key {
            KeyRef::Client { key } => self.record.clients.iter().any(|client| client.key == key),
            KeyRef::Signing { .. } | KeyRef::Passkey { .. } => trusted.keys().any(holds),
        };
        let whole_cluster = |held: &&ployz_core::authority::TrustedKey| held.kind().whole_cluster();
        if trusted.keys().filter(whole_cluster).any(holds)
            && trusted.keys().filter(whole_cluster).count() == 1
        {
            return Err(StoreError::LastKey(key.code()));
        }
        self.commit_if_changed(|record| {
            if !matches!(key, KeyRef::Client { .. }) && !record.removed_keys.contains(&key) {
                record.removed_keys.push(key);
            }
            match key {
                KeyRef::Signing { key } => {
                    let signing = SigningPublicKey::from(key);
                    let granted = record.grants.iter().any(|held| held.grant.key == signing);
                    if (grant || granted) && !record.removed_grants.contains(&signing) {
                        record.removed_grants.push(signing);
                    }
                    record.grants.retain(|held| held.grant.key != signing);
                    let label = key.label();
                    if let Some(was) = record
                        .management_clients
                        .get(&label)
                        .and_then(|slot| slot.live())
                        .filter(|live| live.accepted() == Some(ClientKey::from(key)))
                    {
                        record
                            .management_clients
                            .insert(label, ManagementClientSlot::Cleared { was });
                    }
                }
                KeyRef::Passkey { key } => {
                    record
                        .passkeys
                        .retain(|held| held.passkey.public_key != key);
                }
                KeyRef::Client { key } => record.forget_client(key),
            }
            Ok(held)
        })
    }

    /// Trust `trusted` to approve workflows. Returns `false` when a passkey with its code
    /// is already trusted, which keeps its first approval.
    ///
    /// # Errors
    /// Returns [`StoreError::KeyRemoved`] for a passkey this Machine removed, and a storage
    /// error if the updated record cannot be saved atomically.
    pub fn approve_passkey(
        &mut self,
        trusted: ployz_core::authority::TrustedPasskey,
    ) -> Result<bool, StoreError> {
        let code = trusted.passkey.code();
        let removed = KeyRef::Passkey {
            key: trusted.passkey.public_key,
        };
        if self.record.removes_key(&removed) {
            return Err(StoreError::KeyRemoved(removed));
        }
        self.commit_if_changed(|record| {
            let held = record
                .passkeys
                .iter()
                .any(|held| held.passkey.code() == code);
            if !held {
                record.passkeys.push(trusted);
            }
            Ok(!held)
        })
    }

    /// Trust `trusted` as a browser's or visitor's key, in place of an approval it already
    /// holds that an earlier bundle issued. An approval no newer than the one held changes
    /// nothing, so a replay of an older one never widens a narrower re-approval. Returns
    /// whether the record changed.
    ///
    /// # Errors
    /// Returns [`StoreError::KeyRemoved`] for a key this Machine removed, and a storage
    /// error if the updated record cannot be saved atomically.
    pub fn approve_client(
        &mut self,
        _held: &KeyChangeHeld,
        trusted: ployz_core::authority::TrustedClient,
    ) -> Result<bool, StoreError> {
        if self.record.removed_clients.contains(&trusted.key) {
            return Err(StoreError::KeyRemoved(KeyRef::Client { key: trusted.key }));
        }
        self.commit_if_changed(|record| {
            if record
                .clients
                .iter()
                .any(|held| held.key == trusted.key && held.issued_at >= trusted.issued_at)
            {
                return Ok(false);
            }
            record.clients.retain(|client| client.key != trusted.key);
            record.clients.push(trusted);
            Ok(true)
        })
    }

    /// Trust `trusted` as a CI or agent key, edit the grant it holds, or trust it in place
    /// of another key's grant, as `prior` says the signer read this Machine's grants. The
    /// check and the write are one record write, so a narrowing or rotation signed from a
    /// read another change has since moved never lands. Returns whether the record changed.
    ///
    /// - No `prior`: trust a key this Machine holds no grant of. The same bundle again
    ///   changes nothing.
    /// - [`Prior::Edit`]: the key holds the grant a bundle issued at that time set, and the
    ///   new one, issued later, takes its scope, Volumes and approver. The same bundle
    ///   again changes nothing.
    /// - [`Prior::Replace`]: the source key holds the grant a bundle issued at that time
    ///   set, and the new key takes the same kind beside it. A new key already held
    ///   changes nothing, so a rotation resumes with it.
    ///
    /// # Errors
    /// Returns [`StoreError::GrantRemoved`] for a key this Machine removed,
    /// [`StoreError::GrantKind`] for a key granted here as the other kind,
    /// [`StoreError::GrantHeld`] for a trust with no `prior` of a key already granted
    /// here, [`StoreError::GrantMoved`] when the grant `prior` names isn't the one held
    /// here, and a storage error if the updated record cannot be saved atomically.
    ///
    /// [`Prior::Edit`]: ployz_core::authority::Prior::Edit
    /// [`Prior::Replace`]: ployz_core::authority::Prior::Replace
    pub(crate) fn approve_grant(
        &mut self,
        _held: &KeyChangeHeld,
        trusted: ployz_core::authority::TrustedGrant,
        prior: Option<ployz_core::authority::Prior>,
    ) -> Result<bool, StoreError> {
        use ployz_core::authority::Prior;
        let removed = KeyRef::Signing {
            key: trusted.grant.key.into(),
        };
        if self.record.removes_key(&removed) {
            return Err(StoreError::GrantRemoved(trusted.grant.key.code()));
        }
        let grant_of = |key| {
            self.record
                .grants
                .iter()
                .find(move |held| held.grant.key == key)
        };
        let held = grant_of(trusted.grant.key);
        if let Some(held) = held.filter(|held| held.grant.kind != trusted.grant.kind) {
            return Err(StoreError::GrantKind {
                code: held.grant.key.code(),
                held: held.grant.kind.into(),
            });
        }
        let issued_at = trusted.grant.issued_at;
        // Only the same grant again is a replay: another one issued in the same
        // millisecond is a change this Machine never applied.
        let replays = held.is_some_and(|held| held.grant == trusted.grant);
        let edits = match (held, prior) {
            (_, None | Some(Prior::Edit { .. })) if replays => return Ok(false),
            (None, None) => false,
            (Some(_), None) => return Err(StoreError::GrantHeld(trusted.grant.key.code())),
            (Some(held), Some(Prior::Edit { issued_at: read }))
                if held.grant.issued_at == read && read < issued_at =>
            {
                true
            }
            (_, Some(Prior::Edit { .. })) => {
                return Err(StoreError::GrantMoved(trusted.grant.key.code()));
            }
            (
                _,
                Some(Prior::Replace {
                    key,
                    issued_at: read,
                }),
            ) => {
                let source = grant_of(key).filter(|source| {
                    key != trusted.grant.key
                        && source.grant.kind == trusted.grant.kind
                        && source.grant.issued_at == read
                });
                if source.is_none() {
                    return Err(StoreError::GrantMoved(key.code()));
                }
                if held.is_some() {
                    return Ok(false);
                }
                false
            }
        };
        self.commit_if_changed(|record| {
            match edits {
                true => record
                    .grants
                    .iter_mut()
                    .filter(|held| held.grant.key == trusted.grant.key)
                    .for_each(|held| *held = trusted.clone()),
                false => record.grants.push(trusted),
            }
            Ok(true)
        })
    }

    /// Remember `removed` as Members this Machine no longer admits, and stop trusting them,
    /// in one write. A Member's WireGuard key is filled in from its trusted entry when the
    /// caller knows only its ID. Nothing is ever taken back out.
    ///
    /// # Errors
    /// Returns a storage error if the updated record cannot be saved atomically.
    pub fn remove_members(&mut self, removed: &[RemovedMember]) -> Result<(), StoreError> {
        self.commit_if_changed(|record| {
            record.merge_removals(removed);
            Ok(())
        })
    }

    /// Replace the push target in one write. An unchanged target skips the write.
    ///
    /// # Errors
    /// Returns a storage error if the updated record cannot be saved atomically.
    pub fn set_push_target(&mut self, url: Option<Url>) -> Result<(), StoreError> {
        self.commit_if_changed(|record| {
            record.push_target = url;
            Ok(())
        })
    }

    /// Trust `starting` as Members beside those already trusted, and filter peers by them.
    /// A record that did not filter peers trusts exactly `starting` from now on.
    ///
    /// # Errors
    /// Returns a storage error if the updated record cannot be saved atomically.
    #[cfg(any(test, feature = "test-support"))]
    pub fn trust_members(
        &mut self,
        starting: Vec<ployz_core::authority::Member>,
    ) -> Result<(), StoreError> {
        let mut rows = self.record.journal_active.clone();
        let own = self
            .record
            .machine()
            .cloned()
            .ok_or(StoreError::NotParticipating)?;
        if !rows.iter().any(|row| row.id == own.id) {
            rows.push(own.clone());
        }
        for member in starting {
            if rows
                .iter()
                .any(|row| ployz_core::authority::Member::from(row) == member)
            {
                continue;
            }
            rows.push(Machine {
                id: member.id,
                public_key: member.public_key,
                waypost_key: member.waypost_key,
                subnet: member.subnet,
                ..own.clone()
            });
        }
        self.record.set_assignments_for_test(rows);
        Ok(())
    }

    pub fn complete_reset(&self) -> Result<(), StoreError> {
        self.complete_reset_closing(|| ())
    }

    pub(crate) fn complete_reset_closing(
        &self,
        before_removal: impl FnOnce(),
    ) -> Result<(), StoreError> {
        if self.record.phase() != LocalMachinePhase::Resetting {
            return Err(StoreError::NotResetting);
        }
        let persisted: LocalMachineRecord =
            serde_json::from_slice(&fs::read(path(&self.data_dir))?)?;
        if persisted != self.record {
            return Err(StoreError::OwnershipLost(self.data_dir.clone()));
        }
        before_removal();
        // Spent before anything goes, and the lock held until the record is gone, so no
        // install line arms this disk while it still shows an enrollment.
        let file = self.first_key_file();
        let held = file.lock()?;
        if self.record.enrolled() {
            held.spend(ployz_core::authority::Timestamp::now())?;
        }
        // The record goes last. A cleanup that stops partway, as one killed at the
        // unit's stop timeout does, leaves a directory that still opens as
        // Resetting, so the next start finishes the reset instead of refusing an
        // unowned directory.
        for entry in fs::read_dir(&self.data_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == STATE_FILE_NAME || name == LOCK_FILE_NAME || name == PREPARE_DIR_NAME {
                continue;
            }
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
        File::open(&self.data_dir)?.sync_all()?;
        fs::remove_file(path(&self.data_dir))?;
        if self.data_dir.join(PREPARE_DIR_NAME).exists() {
            fs::remove_file(self.data_dir.join(LOCK_FILE_NAME))?;
            return Ok(());
        }
        fs::remove_dir_all(&self.data_dir).map_err(StoreError::Io)
    }
}

fn validate_data_dir(path: &Path) -> Result<(), StoreError> {
    if path.file_name().is_none()
        || path
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(StoreError::UnsafeDataDirectory(path.to_owned()));
    }
    Ok(())
}

fn claim_data_dir(data_dir: &Path) -> Result<(), StoreError> {
    match fs::read_dir(data_dir) {
        Ok(entries) => {
            let names = entries
                .map(|entry| Ok(entry?.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            if holds_only_ours(data_dir, &names)? {
                Ok(())
            } else {
                Err(StoreError::UnownedDataDirectory(data_dir.to_owned()))
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Whether every entry is one the daemon, host preparation or the Observe Store writes.
fn holds_only_ours(data_dir: &Path, names: &[std::ffi::OsString]) -> io::Result<bool> {
    for name in names {
        // The daemon starts `ployzd observe` before it claims this directory, so the
        // Observe Store can already be here on a Machine's first start.
        let path = data_dir.join(name);
        let ours = ((name == TEMPORARY_FILE_NAME || kept_temporary(name))
            && staged_first_write(&path)?)
            || (name == LOCK_FILE_NAME && holds(&path, &Written::new(Content::Empty, false))?)
            || (name == PREPARE_DIR_NAME && fs::symlink_metadata(&path)?.is_dir())
            || (name == OBSERVE_DIR_NAME && crate::observe::layout::holds_only_store(data_dir)?);
        if !ours {
            return Ok(false);
        }
    }
    Ok(true)
}

fn staged_first_write(path: &Path) -> io::Result<bool> {
    const FIRST_WRITE: &[u8] = b"{\n  \"body_v1\": {\n    \"phase\": \"uninitialized\"";
    Ok(match inspect(path, Some(&temporary_record()))? {
        Inspection::Absent
        | Inspection::File {
            verdict: Verdict::Ours,
            ..
        } => true,
        Inspection::File { bytes, .. } => {
            FIRST_WRITE.starts_with(&bytes)
                || (bytes.starts_with(FIRST_WRITE)
                    && serde_json::from_slice::<LocalMachineRecord>(&bytes)
                        .is_err_and(|e| e.is_eof()))
        }
        Inspection::Odd => false,
    })
}

/// Whether the file at `path` holds what `written` describes, or is gone.
fn holds(path: &Path, written: &Written) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => file_holds(metadata.file_type(), path, Some(written)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

/// What [`save`] stages a record in before a Machine has one: a new record, as any release
/// writes one, or nothing yet.
fn temporary_record() -> Written {
    Written::new(
        Content::Json(Box::new(Json {
            identity: |_: &LocalMachineRecord| (),
            named: (),
            retired: &[],
            valid: LocalMachineRecord::is_new,
            widest: LocalMachineRecord::clone,
            encoding: Encoding::PrettyLine,
        })),
        true,
    )
}

/// Clears what a first write a stop cut short left staged, under the store's lock. A new record
/// is removed. Anything else, a cut record included, is never removed: [`keep_aside`] keeps it
/// as `.machine.json.tmp.kept-<n>`, once per distinct file, and the record is written fresh.
fn clear_temporary(data_dir: &Path) -> Result<(), StoreError> {
    let temporary = data_dir.join(TEMPORARY_FILE_NAME);
    let inspection = inspect(&temporary, Some(&temporary_record()))?;
    match inspection.verdict() {
        None => {}
        Some(Verdict::Ours) => {
            remove_written(&temporary, Some(&temporary_record()), inspection.digest())?;
        }
        Some(Verdict::Oversized | Verdict::Foreign) => {
            keep_aside(&temporary, &inspection)?;
        }
    }
    Ok(())
}

/// Whether `name` is one [`clear_temporary`] keeps a staged record aside under.
fn kept_temporary(name: &std::ffi::OsStr) -> bool {
    kept_index(name, &format!("{TEMPORARY_FILE_NAME}.kept-")).is_some()
}

/// Where the Machine record lives under `data_dir`.
pub(crate) fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(STATE_FILE_NAME)
}

pub(crate) fn holds_record(data_dir: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path(data_dir)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// What the observe process learns about this Machine from its record.
pub(crate) struct MachineIdentity {
    pub(crate) id: MachineId,
    pub(crate) push_target: Option<Url>,
    pub(crate) management_secret: ManagementSecret,
}

/// Read the record fresh, without the store's lock: a reset or Cloud setting a
/// push target changes what the next read returns. None while the record is
/// missing or unreadable.
pub(crate) fn identity(data_dir: &Path) -> Option<MachineIdentity> {
    let bytes = fs::read(path(data_dir)).ok()?;
    let record = serde_json::from_slice::<LocalMachineRecord>(&bytes).ok()?;
    Some(MachineIdentity {
        id: record.id(),
        push_target: record.push_target().cloned(),
        management_secret: record.management_secret().clone(),
    })
}

fn save(data_dir: &Path, record: &LocalMachineRecord) -> Result<(), StoreError> {
    fs::create_dir_all(data_dir)?;
    fs::set_permissions(data_dir, fs::Permissions::from_mode(0o711))?;

    let temporary = data_dir.join(TEMPORARY_FILE_NAME);
    write_record(&temporary, record)?;
    fs::rename(temporary, path(data_dir))?;
    File::open(data_dir)?.sync_all()?;
    Ok(())
}

fn write_record(path: &Path, record: &LocalMachineRecord) -> Result<(), StoreError> {
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(&serde_json::to_vec_pretty(record)?)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

fn display_data_directory(path: &Path) -> String {
    let mut text = String::new();
    for chunk in path.as_os_str().as_encoded_bytes().utf8_chunks() {
        text.extend(chunk.valid().escape_debug());
        text.extend(chunk.invalid().escape_ascii().map(char::from));
    }
    text
}

/// The keys a founding trusts: on a Cloud founding, the Waiting First Key its install line
/// armed. A Cloud founding with no Waiting First Key is refused, so no Cluster Cloud starts
/// trusts nobody, and a reset disk can't be steered into a Cluster of someone else's. Other
/// foundings never read the First Key: `ployz server add --standalone` approves its Device over
/// the SSH connection it founds through.
fn founding_keys(
    grant: Option<&ployz_core::FoundingGrant>,
    first_key: Option<&FirstKey>,
) -> Result<ployz_core::authority::TrustedKeys, StoreError> {
    if !matches!(grant, Some(ployz_core::FoundingGrant::Claim { .. })) {
        return Ok(ployz_core::authority::TrustedKeys::default());
    }
    match first_key {
        Some(FirstKey::Waiting { key }) => Ok(key.trusted()),
        Some(FirstKey::Spent { .. }) => Err(StoreError::FirstKeySpent),
        None => Err(StoreError::NoFirstKey),
    }
}

/// The only keys whose join approval this Machine takes: the Devices the person's CLI pinned,
/// and the Waiting First Key. With neither, nothing vouches for the approval.
fn join_anchor(
    pin: Option<&ployz_core::JoinPin>,
    first_key: Option<&FirstKey>,
) -> Result<ployz_core::authority::TrustedKeys, StoreError> {
    let pinned = pin.map(|pin| pin.devices.clone()).unwrap_or_default();
    let anchor = match first_key.and_then(FirstKey::waiting) {
        Some(ployz_core::first_key::LineKey::Device { key }) => {
            ployz_core::authority::TrustedKeys::new(pinned.into_iter().chain([*key]), [], [])
        }
        Some(line @ ployz_core::first_key::LineKey::Passkey { .. }) => {
            ployz_core::authority::TrustedKeys::new(pinned, line.trusted().passkeys().cloned(), [])
        }
        None => ployz_core::authority::TrustedKeys::new(pinned, [], []),
    };
    if anchor.keys().next().is_none() {
        return Err(StoreError::JoinUnanchored);
    }
    Ok(anchor)
}

/// A join approval no trusted key signed, named against the key the install line armed, so
/// the person sees which key to approve with.
fn not_first_key(
    refusal: ployz_core::authority::AuthorityRefusal,
    first_key: Option<&FirstKey>,
) -> StoreError {
    use ployz_core::authority::AuthorityRefusal::{UnknownKey, UnknownPasskey};
    match (&refusal, first_key.and_then(FirstKey::waiting)) {
        (UnknownKey { .. } | UnknownPasskey, Some(line)) => StoreError::NotFirstKey {
            expected: line.describe(),
        },
        _ => StoreError::JoinRefused(refusal),
    }
}

fn sealed_trust(
    trust: crate::sealing_key::JoinTrust,
    approved_by: ployz_core::authority::PasskeyApprover,
) -> Result<(ployz_core::authority::TrustedKeys, Removed), StoreError> {
    let refused = || {
        StoreError::JoinRefused(ployz_core::authority::AuthorityRefusal::Mismatch {
            field: ployz_core::authority::MismatchField::SealedTrust,
        })
    };
    let crate::sealing_key::JoinTrust {
        mut devices,
        passkeys: listed,
        grants,
        removed_keys,
        removed_grants,
        removed_members,
        ..
    } = trust;
    devices.sort_unstable();
    devices.dedup();
    let mut passkeys: Vec<ployz_core::authority::Passkey> = Vec::new();
    for passkey in listed {
        if !passkeys.iter().any(|held| held.code() == passkey.code()) {
            passkeys.push(passkey);
        }
    }
    let mut codes: Vec<DeviceCode> = devices
        .iter()
        .map(DeviceKey::code)
        .chain(passkeys.iter().map(ployz_core::authority::Passkey::code))
        .chain(grants.iter().map(|grant| grant.key.code()))
        .collect();
    let listed = codes.len();
    codes.sort_unstable();
    codes.dedup();
    let removed = |key: KeyRef| removed_keys.contains(&key);
    if codes.len() != listed
        || devices
            .iter()
            .any(|key| removed(KeyRef::Signing { key: *key }))
        || passkeys.iter().any(|passkey| {
            removed(KeyRef::Passkey {
                key: passkey.public_key,
            })
        })
        || grants.iter().any(|grant| {
            removed(KeyRef::Signing {
                key: grant.key.into(),
            })
        })
    {
        return Err(refused());
    }
    Ok((
        ployz_core::authority::TrustedKeys::new(
            devices,
            passkeys
                .into_iter()
                .map(|passkey| ployz_core::authority::TrustedPasskey {
                    passkey,
                    approved_by,
                }),
            grants
                .into_iter()
                .map(|grant| ployz_core::authority::TrustedGrant { grant, approved_by }),
        ),
        Removed {
            grants: removed_grants
                .into_iter()
                .filter(|key| removed(KeyRef::Signing { key: (*key).into() }))
                .collect(),
            keys: removed_keys,
            members: removed_members,
        },
    ))
}

fn join_trust_missing_text(admitting: Option<&MachineId>) -> String {
    let member = admitting.map_or_else(
        || "The admitting Server".to_owned(),
        |id| format!("Admitting Server {id}"),
    );
    format!(
        "{member} didn't seal the keys this Server must trust ({}). Upgrade that Server, then add this one again.",
        ployz_core::JOIN_TRUST_CAPABILITY
    )
}

fn removed_key_text(key: &KeyRef) -> String {
    match key {
        KeyRef::Signing { key } => format!(
            "Device {} was removed from this Server for good. To trust that computer again, delete its device.key and run: ployz device approve --this-device --connect ssh://root@HOST",
            key.code()
        ),
        KeyRef::Passkey { key } => format!(
            "Passkey {} was removed from this Server for good. Add a new passkey instead.",
            key.code()
        ),
        KeyRef::Client { .. } => format!(
            "Key {} was removed from this Server for good. Make a new key instead.",
            key.code()
        ),
    }
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("join approval refused: {0}")]
    JoinRefused(ployz_core::authority::AuthorityRefusal),
    #[error(
        "This Server's disk already started or joined a Cluster, so an install line can't name its first key again."
    )]
    FirstKeySpent,
    #[error(
        "This Server has no first key, so it can't found a Cluster through Ployz Cloud: a Cluster must trust a key from the start."
    )]
    NoFirstKey,
    #[error(
        "This Server has no key to check its join approval against: its install line named none, or its disk already used one."
    )]
    JoinUnanchored,
    #[error(
        "This Server's join was approved by a key it doesn't trust. Approve it with {expected}, the key its install line named."
    )]
    NotFirstKey { expected: String },
    #[error("{}", join_trust_missing_text(.admitting.as_ref()))]
    JoinTrustMissing { admitting: Option<MachineId> },
    #[error(
        "This Server is still waiting for the restrictions its admitting Server answers its join with."
    )]
    JoinRestrictionsPending,
    #[error("This Server is waiting for its confirmed assignment in Waypost.")]
    JoinAssignmentPending,
    #[error(transparent)]
    FirstKey(#[from] FirstKeyError),
    #[error("{}", removed_key_text(.0))]
    KeyRemoved(KeyRef),
    #[error(
        "CI or agent key {0} was removed from this Server for good. Make a new one with ployz key add --ci or --agent."
    )]
    GrantRemoved(DeviceCode),
    #[error(
        "Key {0} is the last person's or full CLI key this Server trusts. Approve another first."
    )]
    LastKey(DeviceCode),
    #[error("Key {code} is already a {held} key on this Server. Remove it first.")]
    GrantKind {
        code: DeviceCode,
        held: ployz_core::authority::KeyKind,
    },
    #[error("Code {0} names more than one key on this Server. Remove it by its full key.")]
    AmbiguousCode(DeviceCode),
    #[error(
        "Another device already holds code {0} on this Server. Nothing changed here. Make a new key, or remove that device first."
    )]
    CodeHeld(DeviceCode),
    #[error("Key {0} is already on this Server. Change it with ployz key scope.")]
    GrantHeld(DeviceCode),
    #[error(
        "Key {0} changed on this Server while this ran. Nothing changed here. Run the command again."
    )]
    GrantMoved(DeviceCode),
    #[error("Key {0} is a device on this Server, not a CI or agent key. Nothing changed here.")]
    NotGrant(DeviceCode),
    #[error(
        "This Cluster's settings history is full, so this change wasn't saved. Servers never drop old settings, so making this change takes a new Cluster. You can still turn off automatic deploys and remove Devices and Servers."
    )]
    SettingsFull,
    #[error(
        "This Cluster has no room to record another automatic deploy rule being turned off, so nothing changed. To stop this rule, remove the Device or passkey that signed it."
    )]
    RuleEndsFull,
    #[error("local Machine record I/O failed")]
    Io(#[from] io::Error),
    #[error("local Machine record JSON is invalid")]
    Json(#[from] serde_json::Error),
    #[error("machine is not participating")]
    NotParticipating,
    #[error("machine is already resetting")]
    AlreadyResetting,
    #[error("machine is not resetting")]
    NotResetting,
    #[error("machine is not joining")]
    NotJoining,
    #[error("machine is already initialized")]
    AlreadyInitialized,
    #[error("only a founding Machine recovers a Sealing Key")]
    RecoveryWithoutFounding,
    #[error("at least one advertised endpoint is required")]
    MissingEndpoints,
    #[error("at least one visible peer is required to join")]
    MissingPeers,
    #[error("assigned public key does not match this Machine")]
    KeyMismatch,
    #[error("assignment does not match the local durable Machine ID")]
    IdentityMismatch,
    #[error(transparent)]
    SealingKey(#[from] OpenError),
    #[error("invalid Cluster network: {0}")]
    InvalidNetwork(String),
    #[error(transparent)]
    MachineUpdate(#[from] MachineUpdateError),
    #[error("another daemon already owns data directory {}", display_data_directory(.0))]
    AlreadyRunning(PathBuf),
    #[error("refusing to clear broad data directory {}", display_data_directory(.0))]
    UnsafeDataDirectory(PathBuf),
    #[error(
        "Cannot read this Server's Machine record as Ployz 0.5. Use a fresh Server for a new Cluster."
    )]
    IncompatibleRecord,
    #[error("refusing to claim nonempty data directory {}", display_data_directory(.0))]
    UnownedDataDirectory(PathBuf),
    #[error("local Machine record changed before clearing data directory {}", display_data_directory(.0))]
    OwnershipLost(PathBuf),
    #[error("local Machine record changed before prepared reset was committed in {}", display_data_directory(.0))]
    ResetPreparationLost(PathBuf),
    #[error("a reset of data directory {} did not finish; start the ployz daemon to finish it", display_data_directory(.0))]
    ResetInterrupted(PathBuf),
}

#[cfg(test)]
mod plan_enroll_tests {
    use ployz_core::{
        AdvertisedEndpoint, LocalMachinePhase, Machine, MachineId, MachineName, MachineNow,
        WireGuardPublicKey,
    };

    use super::{EnrollPlan, plan_enroll};

    fn wanted(id: &MachineId) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: *id,
            name: MachineName::parse("edge").unwrap(),
            subnet: "10.210.1.0/24".parse().unwrap(),
            public_key: WireGuardPublicKey([1; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    #[test]
    fn plan_enroll_replays_only_the_same_record_and_mtu() {
        let id = MachineId::random();
        let wanted = wanted(&id);
        let mut renamed = wanted.clone();
        renamed.name = MachineName::parse("other").unwrap();
        let now = |phase, machine: Option<&Machine>| MachineNow {
            id,
            phase,
            machine: machine.cloned(),
        };
        let participating = now(LocalMachinePhase::Participating, Some(&wanted));
        let joining = now(LocalMachinePhase::Joining, Some(&wanted));
        let different = now(LocalMachinePhase::Participating, Some(&renamed));
        let resetting = now(LocalMachinePhase::Resetting, None);
        let cases = [
            (
                "fresh",
                now(LocalMachinePhase::Uninitialized, None),
                None,
                EnrollPlan::Fresh(()),
            ),
            (
                "same record replays",
                participating.clone(),
                Some(1400),
                EnrollPlan::Replay(wanted.clone()),
            ),
            (
                "same joining record replays",
                joining,
                Some(1400),
                EnrollPlan::Replay(wanted.clone()),
            ),
            (
                "different record refused",
                different.clone(),
                Some(1400),
                EnrollPlan::Conflict(different),
            ),
            (
                "MTU differs",
                participating.clone(),
                None,
                EnrollPlan::Conflict(participating),
            ),
            (
                "resetting refused",
                resetting.clone(),
                Some(1400),
                EnrollPlan::Conflict(resetting),
            ),
        ];
        for (case, now, stored_mtu, expected) in cases {
            assert_eq!(
                plan_enroll(&now, stored_mtu, &wanted, Some(1400)),
                expected,
                "{case}"
            );
        }
    }
}

#[cfg(test)]
mod rediscover_tests {
    use std::net::IpAddr;

    use ployz_core::{
        AdvertisedEndpoint, EnrollAs, EnrollRequest, MachineName, MachineUpdate, PinnedAddresses,
        PublicIpUpdate,
    };

    use super::{LocalMachineStore, Rediscovered};
    use crate::network::DiscoveredNetwork;

    const OLD_IP: &str = "198.51.100.7";
    const NEW_IP: &str = "203.0.113.9";

    fn ip(address: &str) -> IpAddr {
        address.parse().unwrap()
    }

    fn endpoints(addresses: &[&str]) -> Vec<AdvertisedEndpoint> {
        addresses
            .iter()
            .map(|address| AdvertisedEndpoint(std::net::SocketAddr::new(ip(address), 51820)))
            .collect()
    }

    fn founded(pinned: PinnedAddresses) -> (tempfile::TempDir, LocalMachineStore) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LocalMachineStore::open(dir.path().join("data")).unwrap();
        store
            .enroll(EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: MachineName::parse("edge").unwrap(),
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: Some(ip(OLD_IP)),
                    advertised_endpoints: endpoints(&["10.0.0.4", OLD_IP]),
                    grant: None,
                },
                wireguard_mtu: None,
                pinned,
            })
            .unwrap();
        (dir, store)
    }

    fn moved_host() -> DiscoveredNetwork {
        DiscoveredNetwork {
            public_ip: Some(ip(NEW_IP)),
            endpoints: endpoints(&["10.0.0.5", NEW_IP]),
            ipv4_route: true,
        }
    }

    fn reopened(dir: &tempfile::TempDir, store: LocalMachineStore) -> LocalMachineStore {
        drop(store);
        LocalMachineStore::open(dir.path().join("data")).unwrap()
    }

    #[test]
    fn stale_discovered_addresses_are_replaced_and_persisted() {
        let (dir, mut store) = founded(PinnedAddresses::default());

        let outcome = store.rediscover(moved_host()).unwrap();

        let store = reopened(&dir, store);
        let machine = store.record().machine().unwrap().clone();
        assert_eq!(outcome, Rediscovered::Updated(Box::new(machine.clone())));
        assert_eq!(machine.public_ip, Some(ip(NEW_IP)));
        assert_eq!(machine.advertised_endpoints, moved_host().endpoints);
        assert_eq!(
            store.record().pinned_addresses(),
            PinnedAddresses::default()
        );
    }

    #[test]
    fn unchanged_discovery_writes_nothing() {
        let (_dir, mut store) = founded(PinnedAddresses::default());
        let same = DiscoveredNetwork {
            public_ip: Some(ip(OLD_IP)),
            endpoints: endpoints(&["10.0.0.4", OLD_IP]),
            ipv4_route: true,
        };

        assert_eq!(store.rediscover(same).unwrap(), Rediscovered::Unchanged);
    }

    #[test]
    fn addresses_chosen_at_enrollment_survive_rediscovery() {
        let (_dir, mut store) = founded(PinnedAddresses {
            public_ip: true,
            advertised_endpoints: true,
        });

        assert_eq!(
            store.rediscover(moved_host()).unwrap(),
            Rediscovered::Unchanged
        );
        let machine = store.record().machine().unwrap();
        assert_eq!(machine.public_ip, Some(ip(OLD_IP)));
        assert_eq!(
            machine.advertised_endpoints,
            endpoints(&["10.0.0.4", OLD_IP])
        );
    }

    #[test]
    fn server_set_pins_only_the_address_it_sets() {
        let (dir, mut store) = founded(PinnedAddresses::default());
        store
            .update(
                MachineUpdate {
                    public_ip: PublicIpUpdate::Remove,
                    ..MachineUpdate::default()
                },
                &[],
            )
            .unwrap();
        let mut store = reopened(&dir, store);

        store.rediscover(moved_host()).unwrap();

        let machine = store.record().machine().unwrap();
        assert_eq!(machine.public_ip, None);
        assert_eq!(machine.advertised_endpoints, moved_host().endpoints);
    }

    #[test]
    fn a_failed_public_ip_lookup_keeps_the_stored_row() {
        let (_dir, mut store) = founded(PinnedAddresses::default());
        let before = store.record().machine().unwrap().clone();

        let outcome = store
            .rediscover(DiscoveredNetwork {
                public_ip: None,
                endpoints: endpoints(&["10.0.0.5"]),
                ipv4_route: true,
            })
            .unwrap();

        assert_eq!(outcome, Rediscovered::PublicIpLookupFailed);
        assert_eq!(store.record().machine(), Some(&before));
    }

    #[test]
    fn a_server_without_an_ipv4_route_drops_the_ipv4_public_ip_it_stored() {
        // As a NAT64 gateway's address, stored before the lookup knew better.
        let (dir, mut store) = founded(PinnedAddresses::default());
        let own = endpoints(&["2001:db8::10"]);

        let outcome = store
            .rediscover(DiscoveredNetwork {
                public_ip: None,
                endpoints: own.clone(),
                ipv4_route: false,
            })
            .unwrap();

        let store = reopened(&dir, store);
        let machine = store.record().machine().unwrap().clone();
        assert_eq!(outcome, Rediscovered::Updated(Box::new(machine.clone())));
        assert_eq!(machine.public_ip, None);
        assert_eq!(machine.advertised_endpoints, own);
    }
}

#[cfg(test)]
mod device_slot_tests {
    use ployz_core::{DeviceKey, EnrollAs, EnrollRequest, MachineName, ManagementScope};

    use super::{LocalMachineStore, STATE_FILE_NAME};

    fn key() -> DeviceKey {
        DeviceKey::from_bytes([7; 32])
    }

    fn founded() -> (tempfile::TempDir, LocalMachineStore) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LocalMachineStore::open(dir.path().join("data")).unwrap();
        store
            .enroll(EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: MachineName::parse("edge").unwrap(),
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: Some("198.51.100.7".parse().unwrap()),
                    advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                        "198.51.100.7:51820".parse().unwrap(),
                    )],
                    grant: None,
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            })
            .unwrap();
        store.approve_device(key()).unwrap();
        (dir, store)
    }

    fn reopened(dir: &tempfile::TempDir, store: LocalMachineStore) -> LocalMachineStore {
        drop(store);
        LocalMachineStore::open(dir.path().join("data")).unwrap()
    }

    /// A Device slot an older daemon approved, after a downgrade, for a key this record
    /// also holds as a CI grant.
    #[test]
    fn a_device_slot_whose_key_a_ci_grant_holds_is_not_full() {
        let (dir, store) = founded();
        drop(store);
        let path = dir.path().join("data").join(STATE_FILE_NAME);
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json.as_object_mut().unwrap().insert(
            "grants".to_owned(),
            serde_json::json!([{
                "grant": {
                    "key": ployz_core::authority::SigningPublicKey::from(key()),
                    "kind": "ci",
                    "scope": {"caps": ["spec"], "places": "cluster"},
                    "issued_at": 1,
                },
                "approved_by": {"by": "server"},
            }]),
        );
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();

        let store = LocalMachineStore::open(dir.path().join("data")).unwrap();

        let record = store.record();
        assert_eq!(record.grants().len(), 1);
        assert_eq!(
            record.management_scope(&key().into()),
            Some(ManagementScope::Operator)
        );
        assert_eq!(record.devices().count(), 0);
    }

    #[test]
    fn an_approved_device_survives_reopening() {
        let (dir, store) = founded();
        let store = reopened(&dir, store);

        assert_eq!(
            store.record().management_scope(&key().into()),
            Some(ManagementScope::Full)
        );
        assert_eq!(store.record().devices().collect::<Vec<_>>(), vec![key()]);
    }

    /// Two Device keys whose codes collide, as 50-bit codes can: the second approval
    /// leaves the first key in its slot, since only a removal under its locks drops a key.
    #[test]
    fn a_device_whose_code_another_live_key_holds_is_refused() {
        let (_dir, mut store) = founded();
        let other = DeviceKey::from_bytes([8; 32]);
        store
            .commit::<_, super::StoreError>(|record| {
                let slot = record.management_clients.remove(&key().label()).unwrap();
                record.management_clients.insert(other.label(), slot);
                Ok(())
            })
            .unwrap();

        let refused = store.approve_device(other);

        assert!(matches!(refused, Err(super::StoreError::CodeHeld(code)) if code == other.code()));
        assert_eq!(
            store
                .record()
                .management_clients
                .get(&other.label())
                .and_then(|slot| slot.accepted()),
            Some(key().into())
        );
    }
}

#[cfg(test)]
mod commit_tests {
    use std::fs;

    use super::{LocalMachineRecord, LocalMachineStore, StoreError, TEMPORARY_FILE_NAME, path};

    fn opened() -> (tempfile::TempDir, LocalMachineStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalMachineStore::open(dir.path().join("data")).unwrap();
        (dir, store)
    }

    fn url(text: &str) -> Option<reqwest::Url> {
        Some(reqwest::Url::parse(text).unwrap())
    }

    fn stored(store: &LocalMachineStore) -> LocalMachineRecord {
        serde_json::from_slice(&fs::read(path(store.data_dir())).unwrap()).unwrap()
    }

    #[test]
    fn member_removal_keeps_every_verified_key_across_import_and_restart() {
        use crate::machine::test_support::{ApprovingCluster, founder};
        use ployz_core::{
            JoinRestrictionSet, MachineId, RemovedMember, WireGuardPublicKey, authority::Member,
        };

        enum Source {
            Local,
            Import,
        }
        for source in [Source::Local, Source::Import] {
            let dir = tempfile::tempdir().unwrap();
            let mut store = founder(dir.path(), "a");
            let pin = Member::from(&ApprovingCluster::new(1).admitting);
            let id = pin.id;
            let fresh = MachineId::random();
            let first = pin.public_key;
            let second = WireGuardPublicKey([2; 32]);
            let other = Member {
                public_key: second,
                ..pin.clone()
            };
            let alias = Member {
                id: fresh,
                ..pin.clone()
            };
            store.trust_members(vec![pin, other, alias]).unwrap();

            let keyless = RemovedMember {
                id,
                public_key: None,
            };
            match source {
                Source::Local => store.remove_members(&[keyless]).unwrap(),
                Source::Import => store
                    .apply_join_restrictions(
                        &super::KeyChangeHeld::for_test(),
                        &JoinRestrictionSet {
                            removed_keys: Vec::new(),
                            removed_members: vec![keyless],
                            floors: Default::default(),
                        },
                    )
                    .unwrap(),
            }
            for key in [first, second] {
                assert!(store.record().removes_member(fresh, Some(key)));
                assert!(
                    !store
                        .record()
                        .assignments()
                        .iter()
                        .any(|row| row.public_key == key)
                );
            }

            let later = WireGuardPublicKey([3; 32]);
            store
                .remove_members(&[RemovedMember {
                    id,
                    public_key: Some(later),
                }])
                .unwrap();
            let before = store.record().removed_members().to_vec();
            store.remove_members(&[keyless]).unwrap();
            drop(store);
            let store = LocalMachineStore::open(dir.path()).unwrap();
            assert_eq!(store.record().removed_members(), before);
            assert!(store.record().removes_member(id, None));
            for key in [first, second, later] {
                assert!(store.record().removes_member(fresh, Some(key)));
            }
            assert!(
                !store
                    .record()
                    .removes_member(fresh, Some(WireGuardPublicKey([4; 32])))
            );
        }
    }

    #[test]
    fn a_change_is_written_and_then_held() {
        let (_dir, mut store) = opened();

        store
            .set_push_target(url("https://cloud.example/push"))
            .unwrap();

        assert_eq!(
            store.record().push_target(),
            url("https://cloud.example/push").as_ref()
        );
        assert_eq!(stored(&store), *store.record());
    }

    #[test]
    fn an_edit_that_changes_nothing_writes_nothing() {
        let (_dir, mut store) = opened();
        store
            .set_push_target(url("https://cloud.example/push"))
            .unwrap();
        let file = path(store.data_dir());
        fs::remove_file(&file).unwrap();

        store
            .set_push_target(url("https://cloud.example/push"))
            .unwrap();

        assert!(!file.exists());
        store.set_push_target(None).unwrap();
        assert!(file.exists());
    }

    #[test]
    fn an_edit_that_refuses_leaves_the_record_and_the_file() {
        let (_dir, mut store) = opened();
        let before = store.record().clone();
        let file = fs::read(path(store.data_dir())).unwrap();

        let refused = store.complete_catch_up();

        assert!(matches!(refused, Err(StoreError::NotJoining)));
        assert_eq!(*store.record(), before);
        assert_eq!(fs::read(path(store.data_dir())).unwrap(), file);
    }

    #[test]
    fn a_failed_write_leaves_the_record_as_it_was() {
        let (_dir, mut store) = opened();
        let before = store.record().clone();
        let file = fs::read(path(store.data_dir())).unwrap();
        fs::create_dir(store.data_dir().join(TEMPORARY_FILE_NAME)).unwrap();

        let failed = store.set_push_target(url("https://cloud.example/push"));

        assert!(matches!(failed, Err(StoreError::Io(_))));
        assert_eq!(*store.record(), before);
        assert_eq!(fs::read(path(store.data_dir())).unwrap(), file);
    }
}
