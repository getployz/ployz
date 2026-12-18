//! Who owns a Machine's Machine Pool, between the installer that creates a device Pool on
//! a selected disk and the volume plugin that creates a root-backed Pool when it finds
//! none. The installer's named-device path (ployzd installer/storage.rs `prepare_storage`) checks the host, runs `zpool create ployz-device` (`create_device_pool`),
//! checks the Pool with `existing_device_pool`, and only then records
//! ownership with `remember_device_pool`, an atomic write of the CONFIRMED marker
//! (`DevicePoolFiles::confirm` in machine_pool.rs). `install_at` holds the installation gate's exclusive guard throughout
//! (`install_at` and `install_locked` in installer/mod.rs). The plugin's `VolumeStorage::create`
//! (`ployzd_volplugin::volume_plugin::pool::VolumeStorage::create`) takes the Pool mutation lock and runs `one_usable`; when it
//! finds nothing, it takes that gate's shared guard (`ployzd_volplugin::volume_plugin::storage::VolumeStorage::creation_gate`),
//! runs `one_usable` again, then `ployzd_volplugin::volume_plugin::pool::PoolStorage::recover` and, when both find nothing, `create`, which builds the root-backed `ployz` Pool on a backing file
//! and drops the guard once the Pool exists (`ployzd_volplugin::volume_plugin::pool::PoolStorage::create`). Copy's `first_pool`
//! takes the same path (`ployzd_volplugin::volume_plugin::mirror::VolumeStorage::admit` and `first_pool` in the same file). Meanwhile the disk can go
//! missing and return, ZFS imports at boot the Pools its cache file lists, and
//! `local_storage` (`ployzd_core::host_facts::local_storage_at`) reports what `zpool list` shows,
//! and None with no Pool listed once the Machine has held one.
//!
//! How ZFS imports at boot comes from a reboot run on Ubuntu 24.04.4 with ZFS 2.2.2 (the
//! verify-pool-ownership skill's ZFS at boot). Neither `zpool create` sets a cachefile, so
//! both Pools land in the default cache file. A boot without the disk fails to import
//! `ployz-device` and leaves the file as it is. A later Pool change rewrites the file from
//! the imported Pools (OpenZFS module/zfs/spa_config.c `spa_write_cachefile`).
//! `zfs-import-cache` imports only what the file lists, and nothing imports a disk attached
//! later.
//!
//! The finding needs a volume plugin installed before the installer creates `ployz-device`.
//! `install_locked` runs `prepare_storage` before it installs the binaries and units and
//! enables the plugin's socket (`install_locked` in installer/mod.rs, `activate_units` in installer/host.rs), so
//! a fresh host has no plugin until a run completes. An earlier `ployzd install`, whose
//! `--storage` defaults to `none` (ployzd's `install --storage`), installs both and enables the
//! socket whatever its storage, and a later `ployzd install --storage zfs:<device>` runs
//! `prepare_storage` again (`install_locked`'s `PrepareHost` arm in installer/mod.rs); docs/user/servers/add-a-server.md
//! names that command. The model starts from either host.
//!
//! Docker's List (`ployzd_volplugin::volume_plugin::removal::VolumeStorage::list`) and Inspect take the Pool
//! mutation lock but not the installation gate, and run `admit`: `one_usable`, which
//! writes CONFIRMED for an imported `ployz-device`, then `recover`. The
//! model has them as two steps, offered whenever a release is installed, including while
//! the installer runs: `List`, which is `one_usable`, then `ListRecover`, which is `recover`
//! when `one_usable` found nothing. The installer is another process (`ployzd install`),
//! so it can step between any two of a List's reads, not only at an await. In
//! `one_usable`, a `Record` between `zpool list` and the marker read or write
//! (`ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable`) leaves the CONFIRMED marker the List would have written. In `recover`, the
//! `zpool import` scan never lists `ployz-device` while the installer runs, since
//! the disk is blank or `zpool create` imported it, and the backing-file reads (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`)
//! see no file, which the installer never writes. So an installer step between the scan
//! and the marker read (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`) changes only that read: the List refuses with the device
//! imported, as a `ListRecover` placed after `Record` does
//! (`a_list_across_the_install_refuses_beside_the_imported_device`), or, with no `Record`
//! yet, returns `Ok(None)`, as one placed before it does. The import branch
//! needs a labelled disk not imported, which the bounds never pair with a running
//! installer. On an enrolled Machine the daemon's Docker volume rescan
//! calls List every 30 s (`ployzd_core::docker::observe::RESCAN_INTERVAL`, attached by
//! `ContainerRuntime::observing`). The model has no clock, so it cannot force
//! that rescan to run, and a rerun of the failed install, which also records the Pool, is out of its bounds. So on a real host the finding needs
//! the disk missing before any of them runs: an operator's `ployzd install` before
//! `ployz server add`, or a host that crashes right after `zpool create` and boots without
//! the disk.
//!
//! The finding: the installer can stop between `zpool create` and `remember_device_pool`,
//! by a crash, or by `existing_device_pool`'s backing check refusing with `ployz-device`
//! imported (`ployzd_core::installer::storage::existing_device_pool`). The disk then carries a
//! `ployz-device` label and the host has no marker. Once the disk is missing, `recover`
//! finds no importable device Pool and no marker and returns `Ok(None)`,
//! `create` passes its marker-only refusal (`ployzd_volplugin::volume_plugin::pool::PoolStorage::create`), and the plugin builds a root-backed
//! `ployz` beside the labelled disk. That `zpool create` rewrites the cache file
//! from the imported Pools alone, so no boot imports `ployz-device` again, and `admit`
//! returns `ployz` from `one_usable` without reaching `recover` (`ployzd_volplugin::volume_plugin::pool::PoolStorage::admit`). And
//! `local_storage` reads Ready while that unrecorded device Pool's disk is missing
//! (`local_storage`'s no-Pool arm). For a recorded one it reads None, since e2420abca2.
//!
//! The fix variant keeps the marker's bytes. Before `zpool create`, the installer writes an
//! intent, a sibling file naming the device. `recover` refuses while an intent's disk is
//! missing or labelled. It clears an intent whose disk is present with no label, but only
//! for a caller holding the installation gate's shared guard; List and Inspect leave it,
//! since their installer may still be before `zpool create`. `local_storage` reads None
//! where `recover` would refuse. Under the fix, a List's `recover` also reads the intent
//! and its disk after the marker. The installer writes them in the opposite order, so each
//! answer is that of a `ListRecover` placed at one point of the install; the skill's
//! Bounds goes through the cases.
//!
//! Out of scope: a re-run of the installer, the plain `--storage zfs` path and its
//! `reconcile_device_pool_marker`, a legacy or partial marker, a second disk, a disk that
//! vanishes under an imported Pool, a boot during an installation or a Volume create, an
//! operator's own `zpool` commands, and Volume operations other than List, Inspect and
//! creating the first Pool. So is `create`'s cleanup, which runs when
//! `create`'s `one_usable` finds a Pool other than `ployz`: between `recover` and `create`
//! the gate keeps the installer out, and only a boot or an operator imports `ployz-device`.

use std::fmt::Write as _;

use stateright::{Model, Property};

use crate::harness::{self, Variant, everywhere, took};

/// The disk the installer was given (`StoragePreparation::Zfs { device: Some(..) }`,
/// installer/storage.rs `prepare_storage`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Disk {
    /// The host sees the disk.
    present: bool,
    /// The disk carries a `ployz-device` ZFS label.
    label: bool,
    /// `ployz-device` is imported. The model takes a missing disk to mean the host booted
    /// without it, so ZFS lists nothing for it.
    imported: bool,
}

/// The host's release, its Pool files and the root-backed Pool.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Host {
    /// A release is installed with its units, so ployzd and its volume plugin answer
    /// (`install_binaries`, `install_units` and `activate_units` in installer/mod.rs, installer/host.rs).
    release: bool,
    /// The root-backed `ployz` Pool exists on `/var/lib/ployz-machine-pool`, imported
    /// (`MachineLayout::machine_pool_file`, `ployz_core::machine_layout::MachineLayout::machine_pool_file`).
    root: bool,
    /// `/var/lib/ployz-machine-pool.device` holds CONFIRMED (`MachineLayout::device_pool_marker`,
    /// `ployz_core::machine_layout::MachineLayout::device_pool_marker`; machine_pool.rs `DevicePoolFiles` and `CONFIRMED_DEVICE_POOL_MARKER`).
    marker: bool,
    /// The fix's intent file names the disk. Nothing in the code as it is writes one.
    intent: bool,
}

/// Where the installer is in `prepare_storage` and `create_device_pool`
/// (installer/storage.rs). In every phase but `Start`, `Done` and `Stopped`, `install_at`
/// holds the installation gate's exclusive guard (`install_at` in installer/mod.rs).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Installer {
    /// `install_at` has not run.
    Start,
    /// The checks passed; `zpool create` (`ployzd_core::installer::storage::create_device_pool`) is next, or in the fix the intent.
    Assessed,
    /// The fix: the intent is written; `zpool create` is next.
    Intended,
    /// Under Broken: `remember_device_pool` ran before `zpool create`.
    RecordedEarly,
    /// `zpool create ployz-device` ran; `existing_device_pool` (`ployzd_core::installer::storage::existing_device_pool`) is next.
    Created,
    /// `existing_device_pool` confirmed the Pool; `remember_device_pool` (`ployzd_core::installer::storage::remember_device_pool`) is next.
    Verified,
    /// `install_at` returned, after `prepare_storage` recorded or refused, or at once
    /// when the gate was busy, and dropped its guard.
    Done,
    /// The installer stopped between two steps; the OS released its guard.
    Stopped,
}

impl Installer {
    /// `install_at` holds the installation gate's exclusive guard.
    fn running(self) -> bool {
        !matches!(self, Self::Start | Self::Done | Self::Stopped)
    }
}

/// Where one Volume create is in `VolumeStorage::create` (volume_plugin/pool.rs), or
/// copy's `first_pool`, which takes the same path, or where a List or Inspect is.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Plugin {
    /// No request holds the installation gate's shared guard or the Pool mutation lock.
    Idle,
    /// The request holds the Pool mutation lock (`ployzd_volplugin::volume_plugin::pool::VolumeStorage::create`; `lock_mutation`) and not the
    /// installation gate; `pool_or_gate`'s `one_usable` is next (`ployzd_volplugin::volume_plugin::storage::VolumeStorage::pool_or_gate`).
    Probing,
    /// That `one_usable` found nothing imported; `creation_gate`'s `try_mutation` is next
    /// (`ployzd_volplugin::volume_plugin::storage::VolumeStorage::creation_gate`).
    Gating,
    /// The request holds the installation gate's shared guard too; `one_usable` is next.
    Admitting,
    /// `one_usable` found nothing imported; `ployzd_volplugin::volume_plugin::pool::PoolStorage::recover` is next.
    Recovering,
    /// `recover` returned `Ok(None)`; `ployzd_volplugin::volume_plugin::pool::PoolStorage::create` is next.
    Creating,
    /// A List's or Inspect's `one_usable` found nothing imported; its `recover` is next,
    /// under the Pool mutation lock and without the installation gate
    /// (`ployzd_volplugin::volume_plugin::removal::VolumeStorage::list` and `inspect`, through
    /// `ployzd_volplugin::volume_plugin::pool::PoolStorage::observe`). `observe` skips that
    /// `recover` for 600 s after one found nothing on a Machine that has held no Pool, which
    /// changes nothing, as a List the model never takes.
    Listing,
}

impl Plugin {
    /// A Volume create holds the installation gate's shared guard; a List holds only the
    /// Pool mutation lock.
    fn holds_gate(self) -> bool {
        matches!(self, Self::Admitting | Self::Recovering | Self::Creating)
    }
}

/// What `local_storage` (ployzd host_facts.rs) answered.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Observed {
    /// `MachineStorageObservation::Ready`: `zpool list` lists no Pool, and the Machine has
    /// held none (`ployzd_core::host_facts::local_storage_at`).
    Ready,
    /// `MachineStorageObservation::Pool`: one usable Pool (`ployzd_core::host_facts::local_storage_at`).
    Pool,
    /// `None`: `machine_pool::one_usable` refused two usable Pools (`ployzd_core::host_facts::local_storage_at`,
    /// `ployzd_volplugin::machine_pool::one_usable`). Not reached on the code as it is
    /// (`current_code_keeps_the_root_pool_once_the_disk_returns`); `installer_ignores_root`
    /// reaches it.
    Ambiguous,
    /// `None` with no Pool listed: the Machine has held a Pool (the marker), or, under the
    /// fix, an intent stands.
    Unresolved,
}

/// The branch the last step took.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Branch {
    /// `creation_gate`'s `try_mutation` refused: "a Ployz installation or upgrade is
    /// active" (`ployzd_volplugin::volume_plugin::storage::VolumeStorage::creation_gate`, `ployzd_volplugin::mutation::MutationGate::try_mutation`).
    InstallationActive,
    /// `install_at`'s `try_installation` refused at once while a Volume create holds the
    /// shared guard (`ployzd_volplugin::mutation::MutationGate::try_installation`, `install_at` in installer/mod.rs). The installer
    /// prints "another Ployz installation is active" (`Error::Busy`, from `map_admission_error` in installer/mod.rs).
    InstallerBusy,
    /// `prepare_storage` refuses beside a root-backed Pool: the backing check
    /// (`ployzd_core::installer::storage::prepare_storage`), or `existing_device_pool` finding `ployz`.
    InstallerRefusesRoot,
    /// `create_device_pool`'s `existing_device_pool` refused (`ployzd_core::installer::storage::create_device_pool`):
    /// `machine_pool::one_usable` found two usable Pools (`ployzd_volplugin::machine_pool::one_usable`). Reached
    /// on neither the code as it is nor the fix; `installer_ignores_root` reaches it.
    VerifyRefuses,
    /// `create_device_pool`'s `remember_device_pool` wrote CONFIRMED
    /// (`ployzd_core::installer::storage::create_device_pool`).
    Records,
    /// `PoolStorage::one_usable`'s `machine_pool::one_usable` refused two usable Pools
    /// (`ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable`, `ployzd_volplugin::machine_pool::one_usable`). Reached on neither the code
    /// as it is nor the fix; `installer_ignores_root` reaches it.
    Ambiguous,
    /// `PoolStorage::one_usable` refused the backing file beside device ownership
    /// (`ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable`). Reached on neither the code as it is nor the fix;
    /// the two marker flags together reach it.
    Conflict,
    /// `PoolStorage::one_usable` returned `ployz-device` and wrote CONFIRMED
    /// (`ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable`).
    Confirms,
    /// `PoolStorage::one_usable` returned `ployz-device` without writing CONFIRMED: it
    /// was there (`ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable`), or under Broken.
    UsesDevice,
    /// `PoolStorage::one_usable` returned `ployz` (`ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable`).
    UsesRoot,
    /// `recover` imported the one importable `ployz-device` (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`).
    RecoverImports,
    /// `recover` refused: no importable device Pool and the marker exists
    /// (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`).
    RefusesOwned,
    /// The fix: `recover` refused, the intent's disk missing or labelled. A present labelled
    /// disk is imported first (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`) unless the `zpool import`
    /// scan does not list it. Within the bounds that happens when a List's `one_usable`
    /// ran before the installer's `zpool create` and its `recover` after: the Pool is
    /// imported, so the scan does not list it. A label the scan skips for another reason
    /// has no state in the model.
    RefusesIntent,
    /// The fix: `recover` removed an intent whose disk is present with no label, for a
    /// caller that holds the installation gate's shared guard, a Volume create or copy
    /// (`creation_gate`, `ployzd_volplugin::volume_plugin::pool::VolumeStorage::create`, `ployzd_volplugin::volume_plugin::mirror::VolumeStorage::admit`). No installer runs
    /// while that guard is held (`ployzd_volplugin::mutation::MutationGate::try_installation`).
    ClearsStale,
    /// The fix: `recover` found an intent whose disk is present with no label, for List or
    /// Inspect, which hold no installation guard (`ployzd_volplugin::volume_plugin::removal::VolumeStorage::list`, `ployzd_volplugin::volume_plugin::removal::VolumeStorage::inspect`).
    /// An installer may still be before its `zpool create`, so `recover` leaves the intent
    /// and returns `Ok(None)`. The product change: `ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`
    /// takes whether its caller holds the shared guard; `ployzd_volplugin::volume_plugin::pool::PoolStorage::admit` passes it
    /// through, and copy's `first_pool`, which calls `recover` directly (`ployzd_volplugin::volume_plugin::mirror::VolumeStorage::first_pool`),
    /// passes yes.
    KeepsIntent,
    /// `recover` returned `Ok(None)` (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`).
    RecoverNone,
    /// `PoolStorage::create` refused on the marker (`ployzd_volplugin::volume_plugin::pool::PoolStorage::create`). Reached
    /// on neither the code as it is nor the fix, since `recover` read the same marker
    /// under the same gate and lock; `recover_ignores_marker` and
    /// `gate_admits_during_install` each reach it.
    CreateRefusesOwned,
    /// `PoolStorage::create` built `ployz`, and its `one_usable` returned it
    /// (`ployzd_volplugin::volume_plugin::pool::PoolStorage::create`).
    CreatesRoot,
    /// `local_storage` read None for device ownership.
    ObservesUnresolved,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// The host boots without the disk. ZFS's cache-file import of `ployz-device` fails and
    /// leaves the cache file as it is (verify-pool-ownership, ZFS at boot).
    DiskMissing,
    /// The disk is attached again. Nothing imports it on attach (verify-pool-ownership, ZFS
    /// at boot).
    DiskReturns,
    /// At boot, `zfs-import-cache` imports `ployz-device`, which the cache file still lists
    /// (verify-pool-ownership, ZFS at boot).
    AutoImport,
    /// The installer stops between two steps. It crashes, or, after `zpool create`,
    /// `existing_device_pool`'s backing check refuses with `ployz-device` still imported
    /// (`ployzd_core::installer::storage::existing_device_pool`). The process dies or `install_at` returns,
    /// and the guard goes with it (`ployzd_volplugin::mutation::InstallationGuard`).
    InstallerStops,
    /// `install_at` tries the installation gate's exclusive guard once
    /// (`install_at` in installer/mod.rs, `ployzd_volplugin::mutation::MutationGate::try_installation`), then `prepare_storage`'s checks
    /// run, from resolving the device (the `fs::canonicalize` call in `prepare_storage`) to `empty_device`.
    Assess,
    /// The fix: the installer writes the intent atomically.
    WriteIntent,
    /// `create_device_pool`'s `zpool create ployz-device <device>` (`ployzd_core::installer::storage::create_device_pool`).
    ZpoolCreate,
    /// `create_device_pool`'s `existing_device_pool` (`ployzd_core::installer::storage::existing_device_pool`).
    Verify,
    /// `remember_device_pool` (installer/storage.rs, `ployzd_core::installer::storage::remember_device_pool`). `install_locked` then
    /// installs the binaries and units and enables the plugin's socket
    /// (`install_binaries`, `install_units` and `activate_units` in installer/mod.rs, `activate_units` in installer/host.rs), which this step includes.
    Record,
    /// Docker asks the plugin to create a Provisioned Volume (`VolumeStorage::create`,
    /// `ployzd_volplugin::volume_plugin::pool::VolumeStorage::create`), or a copy asks for the first Pool (copy.rs `first_pool`).
    /// The request takes the plugin's mutation (`admit_mutation`,
    /// `ployzd_volplugin::volume_plugin::mirror::VolumeStorage::admit`), then the Pool mutation lock (`ployzd_volplugin::volume_plugin::mirror::VolumeStorage::first_pool`), and not the installation gate.
    Request,
    /// `pool_or_gate`'s `one_usable` without the installation gate, as a List's
    /// (`ployzd_volplugin::volume_plugin::storage::VolumeStorage::pool_or_gate`). A Pool it returns is used and no Pool is created.
    Probe,
    /// `creation_gate`'s `try_mutation` for the installation gate's shared guard, once
    /// (`ployzd_volplugin::volume_plugin::storage::VolumeStorage::creation_gate`). The request then runs `one_usable`, `recover` and `create` under it.
    Gate,
    /// `ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable`.
    OneUsable,
    /// `PoolStorage::recover(UnlabeledBacking::Remove)` (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`).
    Recover,
    /// `PoolStorage::create`: the marker check, the backing file, `fallocate`,
    /// `zpool create ployz`, and its `one_usable` (`ployzd_volplugin::volume_plugin::pool::PoolStorage::create`).
    CreateRoot,
    /// `local_storage` runs `zpool list` (ployzd host_facts.rs), in an installed
    /// ployzd.
    Observe,
    /// Docker lists Volumes (`VolumeStorage::list`, `ployzd_volplugin::volume_plugin::removal::VolumeStorage::list`) or
    /// inspects one (`ployzd_volplugin::volume_plugin::removal::VolumeStorage::inspect`). Each takes the Pool mutation lock but not the
    /// installation gate, then runs `ployzd_volplugin::volume_plugin::pool::PoolStorage::admit`. This step is its
    /// `one_usable`; when that finds nothing, `ListRecover` follows. Neither creates a Pool.
    List,
    /// A List's or Inspect's `recover` (`ployzd_volplugin::volume_plugin::pool::PoolStorage::admit`, `ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`). The installer can step
    /// between it and the List's `one_usable`, since neither holds the other out.
    ListRecover,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct State {
    disk: Disk,
    /// The disk went missing once; it goes missing at most once.
    went_missing: bool,
    /// ZFS's cache file lists `ployz-device`. Neither `zpool create` sets a cachefile, so
    /// both Pools use the default one (`ployzd_core::installer::storage::create_device_pool`, `ployzd_volplugin::volume_plugin::pool::PoolStorage::create`), and a
    /// Pool change rewrites it from the imported Pools (OpenZFS module/zfs/spa_config.c
    /// `spa_write_cachefile`).
    cache_lists_device: bool,
    host: Host,
    installer: Installer,
    plugin: Plugin,
    /// Volume creates the plugin admitted.
    requests: u8,
    /// What `local_storage` answered, on the step that ran it.
    observed: Option<Observed>,
    took: Option<Branch>,
    last: Option<Action>,
}

/// A guard of the code as it is taken out, to show the check catches what it prevents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag removes one independent guard"
)]
struct Broken {
    /// The installation gate admits a Volume create while `install_at` runs, and lets
    /// `install_at` start while a Volume create holds the shared guard (`install_at` in installer/mod.rs,
    /// `ployzd_volplugin::volume_plugin::storage::VolumeStorage::creation_gate`).
    gate_admits_during_install: bool,
    /// `ployzd_volplugin::volume_plugin::pool::PoolStorage::recover` ignores the marker.
    recover_ignores_marker: bool,
    /// `ployzd_volplugin::volume_plugin::pool::PoolStorage::create` ignores the marker.
    create_ignores_marker: bool,
    /// `remember_device_pool` runs before `zpool create`, as 0d1e04b143 had it before
    /// cc647240a5 moved it after `existing_device_pool` (`ployzd_core::installer::storage::create_device_pool`). It
    /// takes the fix's intent's place.
    records_before_create: bool,
    /// `ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable` returns an imported `ployz-device`
    /// without writing CONFIRMED.
    one_usable_never_confirms: bool,
    /// `prepare_storage` goes on beside a root-backed Pool: no backing check
    /// (`ployzd_core::installer::storage::prepare_storage`) and no `ployz` refusal in `existing_device_pool`.
    installer_ignores_root: bool,
    /// `local_storage` reads Ready with no Pool listed whatever the Machine has held, as
    /// before e2420abca2 (`ployzd_core::host_facts::local_storage_at`, its `has_held_a_pool` check).
    observation_ignores_marker: bool,
}

/// A part of the fix taken out, to show the check catches what it prevents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag removes one independent part of the fix"
)]
struct Fix {
    /// The fix's installer writes no intent.
    no_intent: bool,
    /// The fix's `recover` ignores the intent.
    recover_ignores_intent: bool,
    /// The fix's `recover` refuses on any intent, never clearing one whose disk is present
    /// with no label.
    intent_never_clears: bool,
    /// The fix's `recover` clears a stale intent for List and Inspect too, which hold no
    /// installation guard (`ployzd_volplugin::volume_plugin::removal::VolumeStorage::list`, `ployzd_volplugin::volume_plugin::removal::VolumeStorage::inspect`).
    ungated_clears_intent: bool,
    /// The fix's `local_storage` ignores the intent.
    observation_ignores_intent: bool,
}

/// One `sometimes`: a branch the code handles, read from the state that took it.
type Coverage = harness::Coverage<PoolOwnership>;

/// Each branch the bounds reach on both the code and the fix, and each branch the fix
/// adds. `current_code_breaks_only_the_findings` and `an_intent_keeps_one_owner` expect
/// every row reached.
const COVERAGE: &[Coverage] = &[
    Coverage {
        name: "the gate refuses a Volume create while the installer runs",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::InstallationActive) && state.installer.running()
        },
    },
    Coverage {
        name: "the gate refuses the installer while a Volume create runs",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::InstallerBusy) && state.plugin.holds_gate(),
    },
    Coverage {
        name: "the installer refuses beside a root-backed Pool",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::InstallerRefusesRoot) && state.host.root,
    },
    Coverage {
        name: "the installer records CONFIRMED after its check",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::Records) && state.disk.label,
    },
    Coverage {
        name: "one_usable confirms a device Pool the installer stopped before recording",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::Confirms) && state.installer == Installer::Stopped
        },
    },
    Coverage {
        name: "one_usable returns the recorded device Pool",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::UsesDevice) && state.host.marker,
    },
    Coverage {
        name: "recover imports the device Pool once its disk returns",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::RecoverImports) && state.went_missing,
    },
    Coverage {
        name: "recover refuses a root-backed Pool while the recorded device is missing",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::RefusesOwned) && state.host.marker && !state.disk.present
        },
    },
    Coverage {
        name: "a List across the install refuses on the marker while ployz-device is imported",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::RefusesOwned)
                && state.disk.imported
                && state.last == Some(Action::ListRecover)
        },
    },
    Coverage {
        name: "the plugin creates a root-backed Pool on a host whose disk carries no label",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::CreatesRoot) && state.host.root && !state.disk.label
        },
    },
    Coverage {
        name: "recover refuses while the unrecorded device Pool's disk is missing",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::RefusesIntent)
                && state.host.intent
                && !state.host.marker
                && state.disk.label
                && !state.disk.present
        },
    },
    Coverage {
        name: "recover refuses while the disk of an intent left before zpool create is missing",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::RefusesIntent)
                && state.host.intent
                && !state.disk.label
                && !state.disk.present
        },
    },
    Coverage {
        name: "a List across zpool create refuses on the intent while ployz-device is imported",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::RefusesIntent)
                && state.host.intent
                && state.disk.imported
                && state.last == Some(Action::ListRecover)
        },
    },
    Coverage {
        name: "recover clears an intent the installer left before zpool create",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::ClearsStale)
                && !state.host.intent
                && state.disk.present
                && !state.disk.label
        },
    },
    Coverage {
        name: "List leaves the intent of an installer still before zpool create",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::KeepsIntent)
                && state.host.intent
                && state.installer == Installer::Intended
        },
    },
    Coverage {
        name: "local_storage reads None while the owned disk is missing",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::ObservesUnresolved)
                && state.observed == Some(Observed::Unresolved)
                && state.disk.label
                && !state.disk.present
        },
    },
];

#[derive(Clone, Copy, Debug)]
struct PoolOwnership {
    /// The fix: the installer writes an intent before `zpool create`; `recover` refuses on
    /// an intent that stands, and clears a stale one only for a caller that holds the
    /// installation gate; `local_storage` reads None where `recover` would refuse.
    fix: Variant<Fix>,
    broken: Broken,
    /// How many Volume creates the plugin admits.
    requests: u8,
    /// Start only from the fresh host, with no earlier release. The checker keeps only the
    /// first path to each state, so a filter on the start cannot select the fresh host's
    /// paths in a model with both starts.
    fresh_only: bool,
}

impl PoolOwnership {
    /// The proposal's parts taken out, none on the shipped code.
    fn proposal(&self) -> Fix {
        self.fix.proposal().unwrap_or_default()
    }

    /// The installer's next step from `installer`, if it has one.
    fn installer_step(&self, installer: Installer) -> Option<Action> {
        let broken = self.broken;
        match installer {
            Installer::Start => Some(Action::Assess),
            Installer::Assessed if broken.records_before_create => Some(Action::Record),
            Installer::Assessed if self.fix.is_proposed() && !self.proposal().no_intent => {
                Some(Action::WriteIntent)
            }
            Installer::Assessed | Installer::Intended | Installer::RecordedEarly => {
                Some(Action::ZpoolCreate)
            }
            Installer::Created => Some(Action::Verify),
            Installer::Verified => Some(Action::Record),
            Installer::Done | Installer::Stopped => None,
        }
    }

    /// The installation gate refuses `install_at` while a Volume create holds the shared
    /// guard, and a Volume create while `install_at` holds the exclusive one, each at once
    /// (`ployzd_volplugin::mutation::MutationGate::try_mutation`).
    fn gated(&self) -> bool {
        !self.broken.gate_admits_during_install
    }

    /// The fix's intent no longer stands: its disk is present and carries no label, so
    /// `zpool create` never landed.
    fn intent_is_stale(&self, disk: Disk) -> bool {
        disk.present && !disk.label && !self.proposal().intent_never_clears
    }

    fn step(&self, state: &mut State, action: Action) {
        let broken = self.broken;
        state.took = None;
        state.observed = None;
        match action {
            Action::DiskMissing => {
                state.disk.present = false;
                state.disk.imported = false;
                state.went_missing = true;
            }
            Action::DiskReturns => state.disk.present = true,
            Action::AutoImport => state.disk.imported = true,
            Action::InstallerStops => state.installer = Installer::Stopped,
            Action::Assess => {
                if state.plugin.holds_gate() && self.gated() {
                    state.installer = Installer::Done;
                    state.took = Some(Branch::InstallerBusy);
                } else if state.host.root && !broken.installer_ignores_root {
                    state.installer = Installer::Done;
                    state.took = Some(Branch::InstallerRefusesRoot);
                } else {
                    state.installer = Installer::Assessed;
                }
            }
            Action::WriteIntent => {
                state.host.intent = true;
                state.installer = Installer::Intended;
            }
            Action::ZpoolCreate => {
                state.disk.label = true;
                state.disk.imported = true;
                state.cache_lists_device = true;
                state.installer = Installer::Created;
            }
            Action::Verify => {
                state.installer = if !state.disk.imported || state.host.root {
                    state.took = Some(Branch::VerifyRefuses);
                    Installer::Done
                } else if broken.records_before_create {
                    Installer::Done
                } else {
                    Installer::Verified
                };
            }
            Action::Record => {
                state.host.marker = true;
                state.installer = if state.installer == Installer::Assessed {
                    Installer::RecordedEarly
                } else {
                    state.took = Some(Branch::Records);
                    state.host.release = true;
                    Installer::Done
                };
            }
            Action::Request => {
                state.requests += 1;
                state.plugin = Plugin::Probing;
            }
            Action::Probe => {
                self.one_usable(state);
                if state.plugin == Plugin::Recovering {
                    state.plugin = Plugin::Gating;
                }
            }
            Action::Gate => {
                if state.installer.running() && self.gated() {
                    state.took = Some(Branch::InstallationActive);
                    state.plugin = Plugin::Idle;
                } else {
                    state.plugin = Plugin::Admitting;
                }
            }
            Action::OneUsable => self.one_usable(state),
            Action::Recover => self.recover(state, true),
            Action::CreateRoot => {
                state.plugin = Plugin::Idle;
                if state.host.marker && !broken.create_ignores_marker {
                    state.took = Some(Branch::CreateRefusesOwned);
                } else {
                    state.host.root = true;
                    // The cache file is rewritten from the imported Pools.
                    state.cache_lists_device = state.disk.imported;
                    state.took = Some(Branch::CreatesRoot);
                }
            }
            Action::Observe => self.observe(state),
            Action::List => {
                self.one_usable(state);
                if state.plugin == Plugin::Recovering {
                    state.plugin = Plugin::Listing;
                }
            }
            Action::ListRecover => {
                self.recover(state, false);
                state.plugin = Plugin::Idle;
            }
        }
    }

    /// `ployzd_volplugin::volume_plugin::pool::PoolStorage::one_usable`: `machine_pool::writable`
    /// over the records and one `zpool list` with no scan (`PoolStorage::inventory`), then
    /// CONFIRMED for an imported `ployz-device`. `machine_pool::choose` reads the records as
    /// the backing file (`root`, which only the plugin creates and keeps imported) and the
    /// marker. Both records, or both Pools imported, leave it unproven, which refuses
    /// (`Ambiguous`, `Conflict`). The marker alone takes the one imported `ployz-device`, and
    /// reads none imported as `Missing`, so `recover` runs. With no record, the sole usable
    /// Pool is its own. Both Pools carry the line comment that `choose` requires, since
    /// `create_device_pool` and `PoolStorage::create` set it.
    fn one_usable(&self, state: &mut State) {
        let host = &mut state.host;
        let branch = match (state.disk.imported, host.root) {
            (true, true) => Some(Branch::Ambiguous),
            (true, false) if host.marker || self.broken.one_usable_never_confirms => {
                Some(Branch::UsesDevice)
            }
            (true, false) => {
                host.marker = true;
                Some(Branch::Confirms)
            }
            (false, true) if host.marker => Some(Branch::Conflict),
            (false, true) => Some(Branch::UsesRoot),
            (false, false) => None,
        };
        state.plugin = if branch.is_some() {
            Plugin::Idle
        } else {
            Plugin::Recovering
        };
        state.took = branch;
    }

    /// `ployzd_volplugin::volume_plugin::pool::PoolStorage::recover` with no backing file, so
    /// its marker-and-backing refusal never applies, and a scanned `ployz-device` always
    /// carries the line comment its import requires (`scanned_on_this_line`): only
    /// this plugin creates the root-backed Pool, under its lock, so `one_usable` would have
    /// returned it. With one disk the `zpool import` scan lists at most one `ployz-device`.
    /// The fix's intent check comes after the marker's. `gated` says the caller holds the
    /// installation gate's shared guard, as a Volume create does and List and Inspect do
    /// not; only such a caller clears a stale intent, since no installer can be running.
    fn recover(&self, state: &mut State, gated: bool) {
        let broken = self.broken;
        debug_assert!(
            !state.host.root,
            "recover runs only when no Pool is imported"
        );
        state.plugin = Plugin::Idle;
        state.took = Some(
            if state.disk.present && state.disk.label && !state.disk.imported {
                state.disk.imported = true;
                state.cache_lists_device = true;
                if !broken.one_usable_never_confirms {
                    state.host.marker = true;
                }
                Branch::RecoverImports
            } else if state.host.marker && !broken.recover_ignores_marker {
                Branch::RefusesOwned
            } else if self.fix.is_proposed()
                && state.host.intent
                && !self.proposal().recover_ignores_intent
            {
                if !self.intent_is_stale(state.disk) {
                    Branch::RefusesIntent
                } else if gated || self.proposal().ungated_clears_intent {
                    state.host.intent = false;
                    state.plugin = Plugin::Creating;
                    Branch::ClearsStale
                } else {
                    Branch::KeepsIntent
                }
            } else {
                state.plugin = Plugin::Creating;
                Branch::RecoverNone
            },
        );
    }

    /// `local_storage` (`ployzd_core::host_facts::local_storage_at`) over `zpool list`. With
    /// no Pool listed it reads None once the Machine has held a Pool
    /// (`DevicePoolFiles::has_held_a_pool`: the marker, the backing file or the Volume mount
    /// root), which in the model is the marker. The fix also reads None for an intent that
    /// is not stale, where no `ployz-device` is importable.
    fn observe(&self, state: &mut State) {
        let observed = match (state.disk.imported, state.host.root) {
            (true, true) => Observed::Ambiguous,
            (true, false) | (false, true) => Observed::Pool,
            (false, false) => {
                let importable = state.disk.present && state.disk.label;
                let held = state.host.marker && !self.broken.observation_ignores_marker;
                let intent = self.fix.is_proposed()
                    && !importable
                    && state.host.intent
                    && !self.intent_is_stale(state.disk)
                    && !self.proposal().observation_ignores_intent;
                if held || intent {
                    state.took = Some(Branch::ObservesUnresolved);
                    Observed::Unresolved
                } else {
                    Observed::Ready
                }
            }
        };
        state.observed = Some(observed);
    }
}

impl Model for PoolOwnership {
    type State = State;
    type Action = Action;

    /// A fresh host, and a host where an earlier `ployzd install` left a release and ZFS
    /// but no Pool, such as one run with `--storage zfs` and no device
    /// (`ployzd_core::installer::storage::prepare_storage`). The fix adds a Machine the code as it is recorded:
    /// `ployz-device` imported and CONFIRMED, with no intent.
    fn init_states(&self) -> Vec<State> {
        let fresh = State {
            disk: Disk {
                present: true,
                label: false,
                imported: false,
            },
            went_missing: false,
            cache_lists_device: false,
            host: Host {
                release: false,
                root: false,
                marker: false,
                intent: false,
            },
            installer: Installer::Start,
            plugin: Plugin::Idle,
            requests: 0,
            observed: None,
            took: None,
            last: None,
        };
        let rerun = State {
            host: Host {
                release: true,
                ..fresh.host
            },
            ..fresh
        };
        if self.fresh_only {
            return vec![fresh];
        }
        let mut states = vec![fresh, rerun];
        if self.fix.is_proposed() {
            states.push(State {
                disk: Disk {
                    present: true,
                    label: true,
                    imported: true,
                },
                cache_lists_device: true,
                host: Host {
                    release: true,
                    marker: true,
                    ..fresh.host
                },
                installer: Installer::Done,
                ..fresh
            });
        }
        states
    }

    /// The world's steps first, then the installer's, the plugin's and `local_storage`.
    /// The order decides only which of the shortest breaking paths a story shows.
    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        // A boot ends the installer's run and any request in flight, so the model boots
        // only between them.
        let boots = !state.installer.running() && state.plugin == Plugin::Idle;
        let installed = matches!(state.installer, Installer::Done | Installer::Stopped);
        if state.disk.present && !state.went_missing && installed && boots {
            actions.push(Action::DiskMissing);
        }
        if !state.disk.present {
            actions.push(Action::DiskReturns);
        }
        if state.disk.present
            && state.disk.label
            && !state.disk.imported
            && state.cache_lists_device
            && boots
        {
            actions.push(Action::AutoImport);
        }
        if state.installer.running() {
            actions.push(Action::InstallerStops);
        }
        if let Some(step) = self.installer_step(state.installer) {
            actions.push(step);
        }
        match state.plugin {
            Plugin::Idle if state.host.release && state.requests < self.requests => {
                actions.push(Action::Request);
            }
            Plugin::Idle => {}
            Plugin::Probing => actions.push(Action::Probe),
            Plugin::Gating => actions.push(Action::Gate),
            Plugin::Admitting => actions.push(Action::OneUsable),
            Plugin::Recovering => actions.push(Action::Recover),
            Plugin::Creating => actions.push(Action::CreateRoot),
            Plugin::Listing => actions.push(Action::ListRecover),
        }
        if state.host.release && state.plugin == Plugin::Idle {
            actions.push(Action::List);
        }
        if state.host.release {
            actions.push(Action::Observe);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = *last;
        self.step(&mut state, action);
        state.last = Some(action);
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(NO_ROOT_BESIDE_DEVICE, |_, state: &State| {
                !(state.host.root && state.disk.label)
            }),
            Property::always(NOTHING_STRANDED, |_, state: &State| {
                let refused = matches!(
                    state.took,
                    Some(Branch::RefusesOwned | Branch::RefusesIntent | Branch::CreateRefusesOwned)
                );
                !(refused && state.disk.present && !state.disk.label)
            }),
            Property::always(READY_ONLY_WITH_THE_DISK, |_, state: &State| {
                !(state.observed == Some(Observed::Ready)
                    && state.disk.label
                    && !state.disk.present)
            }),
        ];
        properties.extend(harness::sometimes(COVERAGE, self));
        properties
    }
}

const NO_ROOT_BESIDE_DEVICE: &str =
    "no root-backed ployz Pool exists while a disk carries a ployz-device label";
const NOTHING_STRANDED: &str = "the plugin never refuses a root-backed Pool for device ownership while the disk is present and carries no ployz-device label";
const READY_ONLY_WITH_THE_DISK: &str =
    "local_storage never reads Ready while the disk that carries the ployz-device label is missing";

/// `path` in the code's words: each step, then the disk, the cache file, the host's files,
/// the installer and the plugin.
fn story(model: &PoolOwnership, path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    // Stateright pairs each state with the action taken from it; the row lists the
    // action that led to the state instead, so the last row shows the broken state.
    let mut led_by: Option<(State, Action)> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(
            || start(state),
            |(before, action)| reads_as(model, &before, action, state),
        );
        // A row that skips a guard is reached by a flag or by a direct edit to the model;
        // it names Broken only when a flag is set.
        let what = if model.broken == Broken::default() {
            what.replace(" (under Broken)", "")
                .replace("under Broken, ", "")
        } else {
            what
        };
        led_by = action.map(|action| (*state, action));
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    disk: present={} label={} imported={} cached={} | host: release={} marker={} root={}{} | installer: {:?} | plugin: {:?}",
            state.disk.present,
            state.disk.label,
            state.disk.imported,
            state.cache_lists_device,
            state.host.release,
            state.host.marker,
            state.host.root,
            if model.fix.is_proposed() {
                format!(" intent={}", state.host.intent)
            } else {
                String::new()
            },
            state.installer,
            state.plugin,
        );
    }
    story
}

/// The host a path starts from (`init_states`).
fn start(state: &State) -> String {
    if state.host.marker {
        "start: a Machine the installer recorded before the fix: ployz-device imported and CONFIRMED, no intent".to_owned()
    } else if state.host.release {
        "start: an earlier ployzd install left a release, its volume plugin and ZFS, and no Pool; the disk is present and empty".to_owned()
    } else {
        "start: a fresh host with no release; the disk is present and empty".to_owned()
    }
}

/// `action` from `before` under `model`, read with `after` for the branch it took.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per statement of the code the model copies"
)]
fn reads_as(model: &PoolOwnership, before: &State, action: Action, after: &State) -> String {
    let broken = model.broken;
    match action {
        Action::DiskMissing if before.cache_lists_device => {
            "World: the host boots without the disk; ZFS's cache-file import of ployz-device fails and leaves the cache file as it is".to_owned()
        }
        Action::DiskMissing => {
            "World: the host boots without the disk; the cache file does not list ployz-device".to_owned()
        }
        Action::DiskReturns => {
            "World: the disk is attached again; nothing imports ployz-device".to_owned()
        }
        Action::AutoImport => {
            "World: at boot, zfs-import-cache imports ployz-device, which the cache file lists".to_owned()
        }
        Action::InstallerStops if before.installer == Installer::Created => {
            "Installer: stops after zpool create, by a crash or by existing_device_pool's backing check refusing with ployz-device still imported; the installation gate is released (installer/storage.rs existing_device_pool; installer/mod.rs install_at)".to_owned()
        }
        Action::InstallerStops => format!(
            "Installer: crashes in {:?}; the installation gate is released (installer/storage.rs prepare_storage, create_device_pool; installer/mod.rs install_at)",
            before.installer
        ),
        Action::Assess => match after.took {
            Some(Branch::InstallerBusy) => {
                "Installer: install_at's try_installation finds a Volume create holding the gate and returns \"another Ployz installation is active\" at once (installer/mod.rs install_at, mutation.rs try_installation)".to_owned()
            }
            Some(Branch::InstallerRefusesRoot) => {
                "Installer: install_at takes the installation gate; a file-backed Machine Pool already exists; refuses (installer/storage.rs prepare_storage)".to_owned()
            }
            _ if before.host.root => {
                "Installer: install_at takes the installation gate; the root-backed Pool is ignored (under Broken); goes on to create (installer/storage.rs prepare_storage)".to_owned()
            }
            _ if before.plugin.holds_gate() => {
                "Installer: install_at takes the installation gate while a Volume create holds it (under Broken); no backing file, no ployz-device, the device is empty; goes on to create (installer/storage.rs prepare_storage)".to_owned()
            }
            _ => "Installer: install_at takes the installation gate; no backing file, no ployz-device, the device is empty; goes on to create (installer/mod.rs install_at, installer/storage.rs prepare_storage)".to_owned(),
        },
        Action::WriteIntent => {
            "Installer: writes the intent naming the device, atomically (the fix)".to_owned()
        }
        Action::ZpoolCreate => {
            "Installer: zpool create ployz-device on the device; the disk is labelled and imported, and the cache file lists it (installer/storage.rs create_device_pool)".to_owned()
        }
        Action::Verify => match after.took {
            Some(Branch::VerifyRefuses) => {
                "Installer: existing_device_pool finds two usable Pools and refuses; remember_device_pool never runs (installer/storage.rs create_device_pool, machine_pool.rs one_usable)".to_owned()
            }
            _ if broken.records_before_create => {
                "Installer: existing_device_pool finds ployz-device the sole usable Pool; ownership was recorded before (under Broken)".to_owned()
            }
            _ => "Installer: existing_device_pool finds ployz-device the sole usable Pool (installer/storage.rs create_device_pool)".to_owned(),
        },
        Action::Record if after.installer == Installer::RecordedEarly => {
            "Installer: remember_device_pool writes CONFIRMED before zpool create (under Broken, 0d1e04b143's order)".to_owned()
        }
        Action::Record if before.host.release => {
            "Installer: remember_device_pool writes CONFIRMED atomically (installer/storage.rs `ployzd_core::installer::storage::remember_device_pool`)".to_owned()
        }
        Action::Record => {
            "Installer: remember_device_pool writes CONFIRMED atomically, then install_locked installs the release and enables the volume plugin's socket (installer/storage.rs `ployzd_core::installer::storage::remember_device_pool`; installer/mod.rs install_locked)".to_owned()
        }
        Action::Request => {
            "Plugin: a Volume create takes the plugin's mutation and the Pool mutation lock, not the installation gate (pool.rs VolumeStorage::create, volume_plugin/storage.rs admit_mutation, pool.rs lock_mutation)".to_owned()
        }
        Action::Probe if after.plugin == Plugin::Gating => {
            "Plugin: pool_or_gate's one_usable reads zpool list without the installation gate; nothing is imported, so the gate is next (volume_plugin/storage.rs pool_or_gate)".to_owned()
        }
        Action::Probe => format!(
            "Plugin: pool_or_gate, without the installation gate: {}; no Pool is created",
            reads_as(model, before, Action::OneUsable, after).trim_start_matches("Plugin: ")
        ),
        Action::Gate => match after.took {
            Some(Branch::InstallationActive) => {
                "Plugin: creation_gate is refused, \"a Ployz installation or upgrade is active\"; no Pool command runs (volume_plugin/storage.rs creation_gate)".to_owned()
            }
            _ if before.installer.running() => {
                "Plugin: creation_gate admits while the installer runs (under Broken)".to_owned()
            }
            _ => "Plugin: creation_gate takes the installation gate's shared guard; one_usable runs again under it (volume_plugin/storage.rs creation_gate)".to_owned(),
        },
        Action::OneUsable => {
            let then = match after.took {
                Some(Branch::Ambiguous) => "two usable Pools: refuses as ambiguous",
                Some(Branch::Conflict) => "ployz beside the device marker: refuses as conflicting",
                Some(Branch::Confirms) => "returns ployz-device and writes CONFIRMED",
                Some(Branch::UsesDevice) if !after.host.marker => {
                    "returns ployz-device and writes nothing (under Broken)"
                }
                Some(Branch::UsesDevice) => "returns ployz-device",
                Some(Branch::UsesRoot) => "returns ployz",
                _ => "nothing is imported: returns None, so admit calls recover",
            };
            format!("Plugin: one_usable reads zpool list; {then} (pool.rs one_usable)")
        }
        Action::Recover => {
            let then = match after.took {
                Some(Branch::RecoverImports) => {
                    "zpool import lists ployz-device: imports it, and one_usable returns it"
                }
                Some(Branch::RefusesOwned) => {
                    "no importable ployz-device and the marker exists: refuses \"device Machine Pool is unavailable\""
                }
                Some(Branch::RefusesIntent) if after.disk.present && !after.disk.label => {
                    "no importable ployz-device, no marker, and an intent whose disk is present with no label: refuses on any intent (under Broken)"
                }
                Some(Branch::RefusesIntent) => {
                    "no importable ployz-device, no marker, and the intent's disk is missing or labelled: refuses (the fix)"
                }
                Some(Branch::ClearsStale) => {
                    "no importable ployz-device, no marker, and the intent's disk is present with no label: removes the intent and returns Ok(None) (the fix)"
                }
                Some(Branch::KeepsIntent) => {
                    "no importable ployz-device, no marker, and the intent's disk is present with no label, but the caller holds no installation guard, so an installer may still be before zpool create: leaves the intent and returns Ok(None) (the fix)"
                }
                _ if before.host.marker => {
                    "the marker refusal is skipped (under Broken): returns Ok(None) (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`)"
                }
                _ if before.host.intent => {
                    "the intent is ignored (under Broken): returns Ok(None) (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`)"
                }
                _ => "no backing file, no importable ployz-device, no marker: returns Ok(None) (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`)",
            };
            format!("Plugin: recover; {then} (pool.rs recover)")
        }
        Action::CreateRoot => match after.took {
            Some(Branch::CreateRefusesOwned) => {
                "Plugin: create finds the marker and refuses (pool.rs create `ployzd_core::installer::storage::build_zfs_module`)".to_owned()
            }
            _ => format!(
                "Plugin: create {}, creates the backing file, runs zpool create ployz on it{}, and its one_usable returns ployz (pool.rs create `ployzd_volplugin::volume_plugin::pool::PoolStorage::create`); the Volume is created on it (pool.rs VolumeStorage::create `ployzd_volplugin::volume_plugin::pool::VolumeStorage::create`)",
                if before.host.marker {
                    "skips the marker refusal (under Broken)"
                } else {
                    "finds no marker"
                },
                if before.cache_lists_device && !after.cache_lists_device {
                    ", which rewrites the cache file without ployz-device"
                } else {
                    ""
                },
            ),
        },
        Action::List if after.plugin == Plugin::Listing => {
            "Plugin: Docker lists or inspects Volumes, under the Pool mutation lock and without the installation gate (volume_plugin/removal.rs list `ployzd_volplugin::volume_plugin::removal::VolumeStorage::list`, inspect `ployzd_volplugin::volume_plugin::removal::VolumeStorage::inspect`); observe's one_usable reads zpool list; nothing is imported, so recover is next (pool.rs one_usable)".to_owned()
        }
        Action::List => format!(
            "Plugin: Docker lists or inspects Volumes, under the Pool mutation lock and without the installation gate (volume_plugin/removal.rs list `ployzd_volplugin::volume_plugin::removal::VolumeStorage::list`, inspect `ployzd_volplugin::volume_plugin::removal::VolumeStorage::inspect`); observe: {}; no Pool is created",
            reads_as(model, before, Action::OneUsable, after).trim_start_matches("Plugin: ")
        ),
        Action::ListRecover if after.took == Some(Branch::ClearsStale) => {
            "Plugin: List's recover; no importable ployz-device, no marker, and the intent's disk is present with no label: removes the intent without the installation guard, which the fix does not allow; no Pool is created (pool.rs recover)".to_owned()
        }
        Action::ListRecover => format!(
            "Plugin: List's {}; no Pool is created",
            reads_as(model, before, Action::Recover, after).trim_start_matches("Plugin: ")
        ),
        Action::Observe => {
            let what = match after.observed {
                Some(Observed::Ready) if after.host.marker => "no Pool listed: Ready though the marker says this Machine has held one (under Broken)",
                Some(Observed::Ready) => "no Pool listed and none held: Ready, which ployz server show and Cloud print \"Managed volumes available\"",
                Some(Observed::Pool) => "one usable Pool: Pool",
                Some(Observed::Unresolved) if after.host.marker => "no Pool listed, and the marker says this Machine has held one: None",
                Some(Observed::Unresolved) => "no Pool listed, and an intent stands: None (the fix)",
                _ => "two usable Pools: one_usable refuses, so None",
            };
            format!("Machine: local_storage reads zpool list; {what} (host_facts.rs local_storage)")
        }
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{
        self, Narrated, breaks, breaks_where, check, first_break, first_path, follow_from, last,
        reaches, took_action,
    };

    type Path = harness::Path<PoolOwnership>;

    impl Narrated for PoolOwnership {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(self, path)
        }
    }

    /// The code as it is, with two Volume creates.
    fn as_is() -> PoolOwnership {
        PoolOwnership {
            fix: Variant::Shipped,
            broken: Broken::default(),
            requests: 2,
            fresh_only: false,
        }
    }

    /// The fix: the installer's intent, `recover`'s intent check, and `local_storage`'s
    /// None.
    fn proposed() -> PoolOwnership {
        proposed_without(Fix::default())
    }

    fn as_is_without(broken: Broken) -> PoolOwnership {
        PoolOwnership { broken, ..as_is() }
    }

    fn proposed_without(fix: Fix) -> PoolOwnership {
        PoolOwnership {
            fix: Variant::Proposed(fix),
            ..as_is()
        }
    }

    fn first(path: &Path) -> State {
        path.first().expect("a path has a state").0
    }

    fn position(path: &Path, action: Action) -> Option<usize> {
        path.iter().position(|(_, taken)| *taken == Some(action))
    }

    fn steps(path: &Path) -> Vec<Action> {
        path.iter().filter_map(|(_, action)| *action).collect()
    }

    /// Steps `actions` from the rerun start under `model`, each one offered where it is
    /// taken, and prints the path as a story under the test's name.
    fn replay(model: PoolOwnership, actions: &[Action]) -> Path {
        let start = model
            .init_states()
            .into_iter()
            .find(|state| state.host.release && !state.host.marker)
            .expect("the rerun start");
        follow_from(model, start, actions)
    }

    /// The plugin built `ployz` after the disk went missing.
    fn built_root_while_missing(path: &Path) -> bool {
        matches!(
            (position(path, Action::DiskMissing), position(path, Action::CreateRoot)),
            (Some(missing), Some(created)) if missing < created
        )
    }

    /// `one_usable` returned `ployz-device` before the disk went missing.
    fn used_the_device_before_it_went_missing(path: &Path) -> bool {
        let used = path.iter().position(|(state, _)| {
            matches!(state.took, Some(Branch::Confirms | Branch::UsesDevice))
        });
        matches!(
            (used, position(path, Action::DiskMissing)),
            (Some(used), Some(missing)) if used <= missing
        )
    }

    /// The finding. The installer runs `zpool create ployz-device` and stops before
    /// `remember_device_pool`. The host boots without the disk. A Volume create finds
    /// nothing in `one_usable`, `recover` returns `Ok(None)` with no marker, and `create`
    /// builds a root-backed `ployz` beside the labelled disk, which drops `ployz-device`
    /// from the cache file. This test passes by finding that path, the shortest that
    /// breaks the property.
    #[test]
    fn current_code_builds_a_root_pool_beside_an_unrecorded_device_pool() {
        let path = breaks(as_is(), NO_ROOT_BESIDE_DEVICE);
        assert!(
            first(&path).host.release,
            "an earlier install left a plugin"
        );
        let broken = last(&path);
        assert!(broken.host.root && broken.disk.label && !broken.disk.present);
        assert!(!broken.host.marker, "remember_device_pool never ran");
        assert!(
            !broken.cache_lists_device,
            "zpool create ployz rewrote the cache file"
        );
        assert_eq!(broken.installer, Installer::Stopped);
        assert_eq!(
            steps(&path),
            [
                Action::Assess,
                Action::ZpoolCreate,
                Action::InstallerStops,
                Action::DiskMissing,
                Action::Request,
                Action::Probe,
                Action::Gate,
                Action::OneUsable,
                Action::Recover,
                Action::CreateRoot,
            ]
        );
        let recovered = position(&path, Action::Recover)
            .and_then(|at| path.get(at + 1))
            .expect("recover ran")
            .0;
        assert_eq!(recovered.took, Some(Branch::RecoverNone));
    }

    /// A List straddles the install. Its `one_usable` finds nothing imported; the installer
    /// then creates, checks and records `ployz-device`; the List's `recover` finds no
    /// importable Pool, since `zpool import` lists only Pools not imported, and refuses on
    /// the marker (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`) while `ployz-device` is imported.
    #[test]
    fn a_list_across_the_install_refuses_beside_the_imported_device() {
        let path = replay(
            as_is(),
            &[
                Action::Assess,
                Action::List,
                Action::ZpoolCreate,
                Action::Verify,
                Action::Record,
                Action::ListRecover,
            ],
        );
        let refused = last(&path);
        assert_eq!(refused.took, Some(Branch::RefusesOwned));
        assert!(refused.disk.imported && refused.host.marker);
    }

    /// The fix's straddle. A List's `one_usable` finds nothing imported while the installer
    /// holds an intent; `zpool create` lands; the List's `recover` finds the intent's disk
    /// labelled and refuses, where the code as it is returns `Ok(None)` and lists nothing.
    #[test]
    fn the_fix_refuses_a_list_across_zpool_create() {
        let path = replay(
            proposed(),
            &[
                Action::Assess,
                Action::WriteIntent,
                Action::List,
                Action::ZpoolCreate,
                Action::ListRecover,
            ],
        );
        let refused = last(&path);
        assert_eq!(refused.took, Some(Branch::RefusesIntent));
        assert!(refused.disk.imported && refused.disk.label && refused.host.intent);
    }

    #[test]
    fn a_fresh_host_never_builds_a_root_pool_beside_the_disk() {
        let fresh = PoolOwnership {
            fresh_only: true,
            ..as_is()
        };
        let checker = check(fresh);
        println!("fresh host: {} states", checker.unique_state_count());
        assert!(checker.discovery(NO_ROOT_BESIDE_DEVICE).is_none());
        let created = first_path(
            fresh,
            "a Volume create's pool_or_gate returns the recorded device Pool",
            |_, state| took(state.took, Branch::UsesDevice) && state.last == Some(Action::Probe),
            true,
            |_| true,
            false,
        );
        assert!(created.is_some(), "a Volume create ran");
    }

    /// After the finding the disk returns: the first path to a state where the disk was just
    /// attached beside `ployz`. The root create dropped `ployz-device` from the cache file,
    /// and an attach imports nothing, so `ployz-device` stays unimported. On the code as it
    /// is, no path imports `ployz-device` beside `ployz`, so `one_usable` keeps returning
    /// `ployz` (its `(false, true)` arm) and nothing refuses the two as ambiguous.
    #[test]
    fn current_code_keeps_the_root_pool_once_the_disk_returns() {
        let path = first_path(
            as_is(),
            "the disk returns beside ployz",
            |_, state| {
                state.last == Some(Action::DiskReturns) && state.host.root && state.disk.label
            },
            true,
            |_| true,
            false,
        )
        .expect("a path reaches it");
        let returned = last(&path);
        assert!(!returned.disk.imported && !returned.cache_lists_device);
        assert!(built_root_while_missing(&path));
        assert!(
            first_path(
                as_is(),
                "ployz-device is imported beside ployz",
                |_, state| state.host.root && state.disk.imported,
                true,
                |_| true,
                false,
            )
            .is_none()
        );
    }

    /// The second finding, closed by e2420abca2. The installer recorded the device Pool, and
    /// the host then boots without the disk. Without `local_storage`'s `has_held_a_pool`
    /// check, it reads Ready, though `recover` refuses a root-backed Pool. The code as it is
    /// reads None there, and still reads Ready only for a device Pool no one recorded.
    #[test]
    fn local_storage_needs_to_read_the_marker() {
        let recorded = |path: &Path| took_action(path, Action::Record);
        assert!(first_break(as_is(), READY_ONLY_WITH_THE_DISK, recorded, false).is_none());
        let path = breaks_where(
            as_is_without(Broken {
                observation_ignores_marker: true,
                ..Broken::default()
            }),
            READY_ONLY_WITH_THE_DISK,
            recorded,
        );
        let broken = last(&path);
        assert!(broken.host.marker && !broken.disk.present);
        assert_eq!(broken.observed, Some(Observed::Ready));
        let path = breaks(
            PoolOwnership {
                broken: Broken {
                    observation_ignores_marker: true,
                    ..Broken::default()
                },
                ..proposed()
            },
            READY_ONLY_WITH_THE_DISK,
        );
        let broken = last(&path);
        assert!(broken.host.marker && !broken.host.intent);
        assert_eq!(
            first(&path).installer,
            Installer::Done,
            "recorded before the fix"
        );
    }

    /// What is left of the second finding: the installer stopped between `zpool create`
    /// and `remember_device_pool`, so no marker records the labelled disk, and once the
    /// host boots without it `local_storage` reads Ready.
    #[test]
    fn current_code_reads_ready_while_an_unrecorded_device_is_missing() {
        let path = breaks(as_is(), READY_ONLY_WITH_THE_DISK);
        let broken = last(&path);
        assert!(!broken.host.marker && broken.disk.label && !broken.disk.present);
        assert_eq!(broken.observed, Some(Observed::Ready));
    }

    /// The code as it is breaks only the properties the findings name, and reaches every
    /// `sometimes` the fix does not add.
    #[test]
    fn current_code_breaks_only_the_findings() {
        let model = as_is();
        let checker = check(model);
        println!("as is: {} states", checker.unique_state_count());
        assert!(checker.discovery(NOTHING_STRANDED).is_none());
        for property in [NO_ROOT_BESIDE_DEVICE, READY_ONLY_WITH_THE_DISK] {
            assert!(checker.discovery(property).is_some(), "{property} holds");
        }
        harness::assert_reached(COVERAGE, &model, &checker);
    }

    /// The fix holds, and every `sometimes` is reached.
    #[test]
    fn an_intent_keeps_one_owner() {
        let checker = check(proposed());
        println!("fixed: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// Four branches the code handles are reached on neither the code as it is nor the fix,
    /// which is why `COVERAGE` has no row for them. Each is reached on the code as it is
    /// once a guard is taken out.
    #[test]
    fn some_branches_need_a_broken_guard() {
        let gate = Broken {
            gate_admits_during_install: true,
            ..Broken::default()
        };
        let markers = Broken {
            recover_ignores_marker: true,
            create_ignores_marker: true,
            ..Broken::default()
        };
        let root = Broken {
            installer_ignores_root: true,
            ..Broken::default()
        };
        for (branch, needs) in [
            (Branch::VerifyRefuses, root),
            (Branch::Ambiguous, root),
            (Branch::Conflict, markers),
            (Branch::CreateRefusesOwned, gate),
        ] {
            for model in [as_is(), proposed()] {
                assert!(
                    !reaches(model, move |state| state.took == Some(branch)),
                    "{branch:?} under {model:?}"
                );
            }
            assert!(
                reaches(as_is_without(needs), move |state| state.took
                    == Some(branch)),
                "{branch:?} under {needs:?}"
            );
        }
    }

    /// Without the installation gate, a Volume create builds `ployz` after the installer's
    /// checks, and the installer's `zpool create` then labels the disk beside it, with no
    /// disk missing. The model does not run `create`'s cleanup (`ployzd_volplugin::volume_plugin::pool::PoolStorage::create`), so the
    /// test keeps to paths where `ployz` was built before the label, which no cleanup
    /// undoes.
    #[test]
    fn the_installation_gate_keeps_volume_creates_out_of_the_install() {
        let present = |path: &Path| !took_action(path, Action::DiskMissing);
        assert!(first_break(as_is(), NO_ROOT_BESIDE_DEVICE, present, false).is_none());
        let path = breaks_where(
            as_is_without(Broken {
                gate_admits_during_install: true,
                ..Broken::default()
            }),
            NO_ROOT_BESIDE_DEVICE,
            |path| {
                !took_action(path, Action::DiskMissing)
                    && last(path).last == Some(Action::ZpoolCreate)
            },
        );
        let assessed = position(&path, Action::Assess).expect("the installer checked the host");
        let created = position(&path, Action::CreateRoot).expect("the plugin created ployz");
        assert!(assessed < created, "the checks ran before ployz existed");
    }

    /// Without the marker refusals in `recover` and `create`, a recorded device Pool whose
    /// disk is missing gets a root-backed Pool beside it. The code as it is breaks the
    /// property only on paths where `remember_device_pool` never ran, so this test keeps to
    /// paths where it ran.
    #[test]
    fn recovery_needs_the_marker_refusals() {
        let recorded = |path: &Path| took_action(path, Action::Record);
        assert!(first_break(as_is(), NO_ROOT_BESIDE_DEVICE, recorded, false).is_none());
        let path = breaks_where(
            as_is_without(Broken {
                recover_ignores_marker: true,
                create_ignores_marker: true,
                ..Broken::default()
            }),
            NO_ROOT_BESIDE_DEVICE,
            recorded,
        );
        let broken = last(&path);
        assert!(broken.host.marker && !broken.disk.present);
    }

    /// Without `recover`'s marker refusal, `create`'s refusal still keeps a recorded device
    /// Pool's host free of `ployz`.
    #[test]
    fn create_refuses_when_recover_ignores_the_marker() {
        let model = as_is_without(Broken {
            recover_ignores_marker: true,
            ..Broken::default()
        });
        let recorded = |path: &Path| took_action(path, Action::Record);
        assert!(first_break(model, NO_ROOT_BESIDE_DEVICE, recorded, false).is_none());
        let path = first_path(
            model,
            "create refuses on the marker",
            |_, state| state.took == Some(Branch::CreateRefusesOwned),
            true,
            recorded,
            false,
        )
        .expect("a path reaches it");
        assert!(!last(&path).host.root);
    }

    /// With `remember_device_pool` before `zpool create`, an installer that stops between
    /// them leaves a marker for a disk with no label. The story ends on List's `recover`
    /// refusing on that marker; a Volume create there takes the same refusal
    /// (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`). A List while that installer still runs refuses too,
    /// so the test keeps to paths where the installer stopped.
    #[test]
    fn ownership_is_recorded_only_after_zpool_create() {
        let path = breaks_where(
            as_is_without(Broken {
                records_before_create: true,
                ..Broken::default()
            }),
            NOTHING_STRANDED,
            |path| last(path).installer == Installer::Stopped,
        );
        let broken = last(&path);
        assert_eq!(broken.took, Some(Branch::RefusesOwned));
        assert_eq!(broken.installer, Installer::Stopped);
    }

    /// Without `one_usable`'s CONFIRMED write, a device Pool the plugin already used is
    /// unrecorded once its disk is missing. The code as it is keeps it, on paths where the
    /// plugin used the device Pool before the disk went missing.
    #[test]
    fn one_usable_needs_to_confirm_an_unrecorded_device_pool() {
        let used = used_the_device_before_it_went_missing;
        assert!(first_break(as_is(), NO_ROOT_BESIDE_DEVICE, used, false).is_none());
        let path = breaks_where(
            as_is_without(Broken {
                one_usable_never_confirms: true,
                ..Broken::default()
            }),
            NO_ROOT_BESIDE_DEVICE,
            used,
        );
        assert!(!last(&path).host.marker);
    }

    /// Without the installer's root-backed Pool refusals, it labels the disk beside a
    /// `ployz` the plugin built first, with no disk missing.
    #[test]
    fn the_installer_needs_its_root_pool_refusal() {
        let path = breaks_where(
            as_is_without(Broken {
                installer_ignores_root: true,
                ..Broken::default()
            }),
            NO_ROOT_BESIDE_DEVICE,
            |path| !took_action(path, Action::DiskMissing),
        );
        let broken = last(&path);
        assert_eq!(broken.last, Some(Action::ZpoolCreate));
        let created = position(&path, Action::CreateRoot).expect("the plugin created ployz");
        let assessed = position(&path, Action::Assess).expect("the installer checked the host");
        assert!(
            created < assessed,
            "ployz existed when the installer checked"
        );
    }

    /// Without the intent, the fix is the code as it is, and the finding comes back.
    #[test]
    fn the_fix_needs_the_intent() {
        let path = breaks(
            proposed_without(Fix {
                no_intent: true,
                ..Fix::default()
            }),
            NO_ROOT_BESIDE_DEVICE,
        );
        let broken = last(&path);
        assert!(broken.went_missing && !broken.host.intent && !broken.host.marker);
    }

    /// Without `recover`'s intent check, the intent is written and nothing reads it.
    #[test]
    fn the_fix_needs_recover_to_heed_the_intent() {
        let path = breaks(
            proposed_without(Fix {
                recover_ignores_intent: true,
                ..Fix::default()
            }),
            NO_ROOT_BESIDE_DEVICE,
        );
        let broken = last(&path);
        assert!(broken.went_missing && broken.host.intent && !broken.host.marker);
    }

    /// Without clearing a stale intent, an installer that stops before `zpool create`
    /// leaves an intent on a disk that never got a label. The story ends on List's
    /// `recover` refusing on that intent; a Volume create there takes the same refusal,
    /// which the fix adds beside the marker's (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`). A List while
    /// that installer still runs refuses too, so the test keeps to paths where the
    /// installer stopped.
    #[test]
    fn the_fix_needs_a_stale_intent_to_clear() {
        let path = breaks_where(
            proposed_without(Fix {
                intent_never_clears: true,
                ..Fix::default()
            }),
            NOTHING_STRANDED,
            |path| last(path).installer == Installer::Stopped,
        );
        let broken = last(&path);
        assert_eq!(broken.took, Some(Branch::RefusesIntent));
        assert_eq!(broken.installer, Installer::Stopped);
        assert!(broken.host.intent && !broken.disk.label);
    }

    /// Without List and Inspect leaving a stale-looking intent, a List while the installer
    /// is before `zpool create` removes the intent. The installer then labels the disk and
    /// stops, the host boots without it, and nothing refuses the root-backed Pool.
    #[test]
    fn the_fix_needs_list_to_leave_a_live_intent() {
        let path = breaks(
            proposed_without(Fix {
                ungated_clears_intent: true,
                ..Fix::default()
            }),
            NO_ROOT_BESIDE_DEVICE,
        );
        let cleared = position(&path, Action::ListRecover)
            .and_then(|at| path.get(at + 1))
            .expect("List's recover ran")
            .0;
        assert_eq!(cleared.took, Some(Branch::ClearsStale));
        assert_eq!(cleared.installer, Installer::Intended);
        assert!(!cleared.host.intent);
        let broken = last(&path);
        assert!(broken.host.root && broken.disk.label && !broken.host.marker);
    }

    /// Without `local_storage` reading the intent, an unrecorded device Pool reads Ready
    /// once its disk is missing.
    #[test]
    fn the_fix_needs_local_storage_to_read_the_intent() {
        let path = breaks(
            proposed_without(Fix {
                observation_ignores_intent: true,
                ..Fix::default()
            }),
            READY_ONLY_WITH_THE_DISK,
        );
        let broken = last(&path);
        assert!(broken.host.intent && !broken.host.marker);
    }
}
