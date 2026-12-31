---
name: verify-pool-ownership
description: Model-check who owns a Machine's Pool, the installer's --storage device or the volume plugin's first Pool, across crashes and a missing disk. Use when a change touches ployzd-core's installer/, Docker volume rescan or local_storage, or ployzd-volplugin's Pool, mutation gate, mirror or removal code.
covers:
  - core/crates/ployz-core/src/machine_layout.rs: machine_pool_file, device_pool_marker
  - core/crates/ployzd-core/src/docker/observe.rs: RESCAN_INTERVAL, observing, watch_docker_events, sync_volume_observations
  - core/crates/ployzd-core/src/host_facts.rs: local_storage_at
  - core/crates/ployzd-core/src/installer/assess.rs: empty_device
  - core/crates/ployzd-core/src/installer/compensation.rs: install_or_compensate
  - core/crates/ployzd-core/src/installer/host.rs: install_units, activate_units
  - core/crates/ployzd-core/src/installer/mod.rs: install_at, install_locked, map_admission_error
  - core/crates/ployzd-core/src/installer/release.rs: install_binaries
  - core/crates/ployzd-core/src/installer/storage.rs: prepare_storage, create_device_pool, existing_device_pool, remember_device_pool
  - core/crates/ployzd-volplugin/src/machine_pool.rs: CONFIRMED_DEVICE_POOL_MARKER, DevicePoolFiles, choose, writable, one_usable, importable_names, scanned_on_this_line
  - core/crates/ployzd-volplugin/src/mutation.rs: MutationGate, try_mutation, try_installation
  - core/crates/ployzd-volplugin/src/volume_plugin/capacity.rs: prepare
  - core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs: admit, first_pool
  - core/crates/ployzd-volplugin/src/volume_plugin/pool.rs: create, lock_mutation, one_usable, writable, inventory, admit, observe, recover, has_device_pool, has_held_a_pool, release
  - core/crates/ployzd-volplugin/src/volume_plugin/removal.rs: list, inspect, observed_pool, held_imported
  - core/crates/ployzd-volplugin/src/volume_plugin/storage.rs: admit_mutation, pool_or_gate, creation_gate
  - core/crates/ployzd-volplugin/src/volume_plugin/trash.rs: release_when_empty
  - core/crates/ployzd/src/main.rs: InstallArgs
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify Machine Pool ownership

The model in `core/crates/ployz-verify/src/pool_ownership.rs` explores every interleaving of one installer attempt, up to two Volume creates, and any number of List or Inspect calls on one Machine with one selected disk. The attempt either runs or is refused at once by the installation gate. The model starts from a fresh host and from a host where an earlier `ployzd install` left a release. The fix variant also starts from a Machine the code as it is recorded.

## What the model copies

**The installation gate.** `install_at` tries the `MutationGate`'s exclusive guard once, with `try_installation`, before anything else (`installer::install_at` in `core/crates/ployzd-core/src/installer/mod.rs`, `core/crates/ployzd-volplugin/src/mutation.rs:77-81`). It holds the guard through `install_locked`, which calls `prepare_storage` (`install_at` calls `install_locked`, which calls `prepare_storage`, all in `installer/mod.rs`). `install_locked` takes the guard as a parameter (`_lock`), so its other caller, the upgrade's compensation, holds it too (`install_or_compensate` in `installer/compensation.rs`). The plugin's `creation_gate` takes the same gate's shared guard with `try_mutation` (`core/crates/ployzd-volplugin/src/volume_plugin/storage.rs`, `mutation.rs:55-69`), only once `pool_or_gate`'s ungated `one_usable` found no usable Pool; `PoolStorage::create` takes that guard as a parameter, so no Pool is created without it. Both try once and never wait (`try_lock_shared` at `mutation.rs:57`, `try_lock` at `:79`).
- While the installer holds the gate, a Volume create fails with "a Ployz installation or upgrade is active" (`mutation.rs:26-27`) and runs no Pool command.
- While a Volume create holds it, `install_at` returns at once, and the installer prints "another Ployz installation is active" (`Error::Busy`, from `installer::map_admission_error`). The model ends the attempt there (`InstallerBusy`).
- A crash or a stop releases the guard, since each guard is a lock held on an open file (`mutation.rs:34`, `:37`). `installation_and_active_handoff_exclude_mutations_across_instances` (`mutation.rs:167`) pins the exclusion.
- Not every plugin caller of `admit` or `observe` holds the gate. List (`volume_plugin/removal.rs:98-103`) takes the plugin's in-process mutation lock (`:99`) and then the Pool mutation lock (`:100`), and Inspect (`:70-71`) takes only the Pool mutation lock, in `observed_pool` (`:39`). Both read through `PoolStorage::observe` (`pool.rs:292-307`), which runs `one_usable` and then `recover`. On a Machine that has held no Pool, `observe` skips `recover` for 600 s after one found nothing (`:299-303`). A skipped `recover` answers as one that found nothing, so the model leaves the cache out. Neither takes the installation gate, so they run while the installer does. No other route takes it either, except where it may create the first Pool: Create and copy's `first_pool` through `pool_or_gate`, and capacity's prepare through `creation_gate` and a `one_usable` recheck under it (`volume_plugin/capacity.rs:233`). The trash sweep's `release_when_empty` also takes it, to give an empty root-backed Pool back to the host (`volume_plugin/trash.rs:1714`, since 7b7d218bf2). The installer takes no Pool mutation lock. A scratch `ployzd` test from PR #3842's round-2 review held the exclusive installation guard through a List over the plugin socket: List answered `{"Err":"","Volumes":[]}`, and `zpool import` ran, so `recover` did.

**Where the plugin comes from.** `install_locked` runs `prepare_storage` (`installer::install_locked`) before `install_binaries`, `install_units` and `activate_units` (all in `install_locked`). `activate_units` enables the volume plugin's socket whatever the storage (`installer::host::activate_units`, its `enable volume plugin socket` call). So on a fresh host no plugin exists until an install gets past `prepare_storage`.
- Cloud's enroll prepares ZFS "without starting Ployz" (`core/crates/ployzd/src/main.rs:137`), so it is a fresh host too.
- `ployzd install`'s `--storage` defaults to `none` (`main.rs:115-116`), and `prepare_storage` does nothing for it (`installer/storage.rs:39`). With `--storage zfs` and no device it prepares ZFS and creates no Pool (`:40-45`). Either run installs the release and its plugin.
- A later `ployzd install --storage zfs:<device>` on that host runs `prepare_storage` again (`installer::install_locked`'s `PrepareHost` arm), with the earlier release's plugin socket still enabled. `docs/user/servers/add-a-server.md` names that command. Its backing-file check refuses only once a Volume has built `ployz` (`installer/storage.rs:54-59`).

The model's `release` bit is that plugin. A fresh host gets it only when the installer records the device Pool. The second starting host has it, with ZFS prepared and no Pool, as after `--storage zfs` with no device. `Request`, `List` and `Observe` are offered only once `release` holds.

**What closes the route.** Two things record ownership while the disk is present and `ployz-device` imported:
- **The daemon's Docker volume rescan.** On an enrolled Machine it runs every 30 s (`core/crates/ployzd-core/src/docker/observe.rs:24`). It is attached by `ContainerRuntime::observing` (`:123-135`). It calls the plugin's List (`volume_plugin/removal.rs:98-103`), which runs `observe` and so `one_usable`, and that writes CONFIRMED (`pool.rs:267-274`). The model has List as a step it may take or not, so it has paths where List confirms the Pool and paths where it never runs. It has no clock, so it cannot force the rescan within 30 s. `docs/user/servers/add-a-server.md` documents it: "Ployz records device ownership before serving volumes, including when the operating system already imported the pool." Boat lane F1's run 1 enrolled first and saw the plugin write the marker 2.3 seconds after the installer was killed, at a rescan tick (PR #3842's Live lanes).
- **A rerun of the failed install.** It finds the imported `ployz-device` and records it (`installer/storage.rs:63-64`). A rerun is out of the model's bounds.

A Volume create or copy records it the same way. The model has that step: `one_usable` confirms an unrecorded device Pool (a `COVERAGE` row). So on a real host, finding 1 needs the disk missing before any of these runs. Two routes stay open:
- **(a) An operator's `ployzd install` before `ployz server add`.** No rescan runs before enrolment. Lane F1's run 2 reproduced finding 1 end to end this way on trunk.
- **(b) An enrolled Machine whose disk goes missing before the next rescan.** For example, the host crashes or loses power right after `zpool create` and boots without the disk. This was not run.

**The installer's named-device path.** It is `prepare_storage` (`installer/storage.rs:46-79`). It resolves the device (the `fs::canonicalize` call), refuses when the backing file exists (`:54-59`), runs `existing_device_pool` (`:63`, `:68`) and `empty_device` (`:66`, `:69`), and calls `create_device_pool` (`:70`). That function runs `zpool create ployz-device` (`:101-113`), checks the Pool with `existing_device_pool` (`:114-119`), and only then calls `remember_device_pool` (`:120`). `remember_device_pool` writes `CONFIRMED_DEVICE_POOL_MARKER` (`core/crates/ployzd-volplugin/src/machine_pool.rs:10`) to `/var/lib/ployz-machine-pool.device`, which `MachineLayout::device_pool_marker` spells (`core/crates/ployz-core/src/machine_layout.rs:94-98`), through `DevicePoolFiles::confirm` (`core/crates/ployzd-volplugin/src/machine_pool.rs`), an atomic write. The volume plugin's `one_usable` records the same bytes with `DevicePoolFiles::confirm_in_place`.

**The plugin's first Pool.** `VolumeStorage::create` (`core/crates/ployzd-volplugin/src/volume_plugin/pool.rs:123-146`) takes the plugin's in-process mutation lock (`admit_mutation`, `:132`), then the Pool mutation lock (`:133`, `lock_mutation` at `:208-248`), and calls `pool_or_gate` (`:134`, `core/crates/ployzd-volplugin/src/volume_plugin/storage.rs:215-227`). `pool_or_gate` runs `one_usable` (`pool.rs:258-276`) without the gate. When that finds nothing, it takes the gate with `creation_gate` (`storage.rs:219`, `:229-233`), runs `one_usable` again, then `recover` (`pool.rs:446-548`). When both find nothing, `create` builds the root-backed `ployz` (`:143`, `:569-656`), and the Volume is created on it (`:144-145`). A mirror's or backup restore's `first_pool` (`core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs:189-207`) takes the lock, then the same `pool_or_gate` path. The model copies these pieces:

- `one_usable` reads its records and one `zpool list` into an inventory (`pool.rs:347-357`) and takes `machine_pool::writable`'s answer (`machine_pool.rs:658-671`), which is `choose`'s Pool (`:518-649`). `choose` refuses a backing file beside device ownership (`:554-560`). `one_usable` writes CONFIRMED for an imported `ployz-device` when the marker holds anything else (`pool.rs:267-274`). `choose` also refuses what the model has no state for, such as a Pool an earlier Ployz made or a Pool list that changed while it was read. On the model's one disk and one root-backed Pool it returns what the model's `one_usable` returns.
- `recover`, with no backing file, imports a `ployz-device` that `zpool import` lists (`:472-480`). It refuses when the marker exists (`:482-487`), and otherwise returns `Ok(None)` (`:488`).
- `has_device_pool` checks only that the marker exists (`:550-552`).
- List and Inspect run `observe`, which is `admit` apart from its scan cache, and create no Pool (`removal.rs:98-103`, `:70-71`). The model takes each as two steps, offered whenever no Volume create holds the Pool lock, including while the installer runs: `List` is `one_usable`, and `ListRecover` is `recover` when `one_usable` found nothing. The installer can step between them. A List whose `one_usable` read `zpool list` before the installer's `zpool create`, and whose `recover` runs after `remember_device_pool`, finds no importable Pool and the marker, and refuses while `ployz-device` is imported (`a_list_across_the_install_refuses_beside_the_imported_device`). One step could not reach that: a List that starts after the installer finds `ployz-device` in `one_usable`. A scratch `ployzd` test from PR #3842's round-1d review (`scratch_list_nonatomic_admission`, with a fake `zpool`) held the installation guard, let List's `zpool list` read empty, then wrote CONFIRMED and listed `ployz-device`. List answered `{"Err":"device Machine Pool is unavailable; refusing to create a root-backed Pool","Volumes":[]}`. The refusal is transient: the next List's `one_usable` finds `ployz-device` imported and returns it (the `COVERAGE` row "one_usable returns the recorded device Pool").
- `create` refuses on the marker (`:574-578`), creates the backing file (`:586-597`), runs `zpool create ployz` on it (`:607-631`), and its `one_usable` returns `ployz` (`:632-639`). The model takes that, and the Volume create after it, as one step.

**`local_storage`** (`local_storage_at` in `core/crates/ployzd-core/src/host_facts.rs`) reads `zpool list`. It answers Pool for one Pool, and `None` when `machine_pool::one_usable` refuses. With no Pool listed it answers Ready only while the Machine has held no Pool, and `None` once it has (`host_facts.rs:150-151`, since e2420abca2). `DevicePoolFiles::has_held_a_pool` reads that from the marker, the backing file or the Volume mount root; in the model it is the marker.

**ZFS at boot.** This is an outside fact, verified on one host only: a Boat on Ubuntu 24.04.4 with ZFS 2.2.2 (`zfs-2.2.2-0ubuntu9.5`), rebooted with sysrq. The table of what the cache file listed after each step is in PR #3842's Summary.

- Neither `zpool create` sets a cachefile (`installer/storage.rs:101-113`, `pool.rs:607-631`), so `zpool get cachefile` reads `default` for both Pools, which is `/etc/zfs/zpool.cache`.
- At a boot without the disk, `zfs-import-cache`'s import of `ployz-device` fails and leaves the file as it is.
- A Pool change rewrites the file from the Pools imported at that moment. On the run, the plugin's `zpool create ployz` while the disk was missing left the file listing only `ployz`. OpenZFS writes the file in `spa_write_cachefile` (https://github.com/openzfs/zfs/blob/zfs-2.3.4/module/zfs/spa_config.c#L228-L289).
- `zfs-import-cache` runs `zpool import -c /etc/zfs/zpool.cache -aN`, so it imports only what the file lists. `zfs-import-scan` is disabled by Ubuntu's preset, and its `ConditionFileNotEmpty=!/etc/zfs/zpool.cache` is false while the file lists any Pool.
- A disk attached while the host runs is not imported. On the run, `ployz-device` was still not imported 60 seconds after the attach.
- With no Pool change while the disk was missing, the next boot with the disk imports `ployz-device`.

The installer's RPM path's note says the RPMs enable `zfs-import-cache` (the comment in `installer::storage::prepare_amazon_zfs`). The run did not check the RPM or Debian presets. To check another distro, use Boat lane F1's disk (PR #3842's Live lanes):

1. Boot one Machine with the `verify-server` skill (lane F1 used `scripts/verify-cluster up --bare --machines 1 --daemon checkout`). Do not use a loop device. It is gone after a reboot, and the installer refuses it: `empty_device` keeps only devices that lsblk reports as TYPE `disk` (the `type == "disk"` filter in `disks_from_lsblk`, `core/crates/ployz-host/src/facts.rs:338`, and the `device_blocker` check in `empty_device`, `installer/assess.rs:84`), and a loop device reports `loop`.
2. Attach a sparse file as `/dev/nbd0` with `qemu-nbd`, from a unit that runs before ZFS imports. This is lane F1's unit, after `apt-get install qemu-utils`, `mkdir -p /var/lanef1 && truncate -s 4G /var/lanef1/disk.img` and `echo "options nbd nbds_max=1 max_part=0" > /etc/modprobe.d/lanef1-nbd.conf`:

   ```ini
   [Unit]
   Description=lane-f1 test disk: attach /var/lanef1/disk.img as /dev/nbd0 before ZFS import
   DefaultDependencies=no
   After=systemd-remount-fs.service
   Before=systemd-udev-settle.service zfs-import-cache.service zfs-import-scan.service zfs-import.target
   RequiresMountsFor=/var/lanef1

   [Service]
   Type=forking
   ExecStartPre=/usr/sbin/modprobe nbd
   ExecStart=/usr/bin/qemu-nbd --format=raw --cache=writethrough --connect=/dev/nbd0 /var/lanef1/disk.img
   ExecStartPost=/usr/bin/udevadm settle

   [Install]
   WantedBy=sysinit.target
   ```

   Lane F1 saved it as `/etc/systemd/system/lanef1-disk.service` and ran `systemctl daemon-reload`. For the first install, lane F1 ran `systemctl enable lanef1-disk.service` and `systemctl start lanef1-disk.service`, which attaches the disk with no reboot, and then passed it as `ployzd install --storage zfs:/dev/nbd0` (PR #3842's Live lanes, step 2). Run `systemctl enable lanef1-disk.service` before a boot with the disk present, and `systemctl disable lanef1-disk.service` before a boot with the disk missing. On lane F1's boots, `nbd0` attached at 2.0 to 3.8 seconds, before `zfs-import-cache` started at 3.83 seconds.
3. Reboot with `sync`, then sysrq `b` (`echo b > /proc/sysrq-trigger`), and poll `/proc/sys/kernel/random/boot_id` until it changes. Lane F1's reboots took about 10 seconds.
4. If the plugin must not run between steps, stop and mask `ployz.service`, `ployz.socket` and `ployz-volume-plugin.socket`. On an enrolled Machine, the rescan's List writes CONFIRMED (`pool.rs:267-274`) and changes what you measure. Lane F1 did not mask them. Its run 2 kept the Machine unenrolled until the step that needed the plugin.
5. After each step, record `zdb -C -U /etc/zfs/zpool.cache`, `zpool list` and `zpool import`, and `systemctl list-unit-files 'zfs*'` once.

**The world's steps.** The host boots without the disk (`DiskMissing`), the disk is attached again (`DiskReturns`), and `zfs-import-cache` imports `ployz-device` at boot (`AutoImport`). `AutoImport` is offered only while `cache_lists_device` holds. The installer's `zpool create` and every import of `ployz-device` set it. The plugin's `zpool create ployz` clears it when `ployz-device` is not imported. `DiskMissing`'s row says whether the cache file listed `ployz-device` to fail on.

Nothing calls the real installer or plugin. The model is a hand copy, and it drifts unless you keep it in step. `ployz-verify` depends on neither `ployzd-core` nor `ployzd-volplugin` (`core/crates/ployz-verify/Cargo.toml`). So a change to the installer or the plugin leaves the model green until you copy it in.

These are the model's steps:

- Installer: `Assess` tries the gate, then runs the checks from resolving the device to `empty_device`. While a Volume create holds the gate, the attempt ends there with `InstallerBusy`. Then `zpool create` (`:101`), `existing_device_pool` (`:114`) and `remember_device_pool` (`:120`). The `Record` step includes the binaries, units and plugin socket that `install_locked` installs after `prepare_storage` returns (`install_binaries`, `install_units` and `activate_units` in `install_locked`).
- The installer can stop between any two steps (`InstallerStops`). After `zpool create` the stop is a crash, or `existing_device_pool`'s backing check refusing with `ployz-device` still imported (`installer/storage.rs:234`). Elsewhere it is a crash. The refusal at `:240-243` also leaves `ployz-device` imported, but only when the Pools change between the `zpool list` at `:177` and the one at `:235`, so the model leaves it out.
- Plugin: a request (`Request`), which the gate refuses while the installer runs, then `one_usable`, `recover` and `create`. Each is one step, and the lock keeps a second request out until the first returns.
- Plugin: List or Inspect, which the gate does not refuse: `List` runs `one_usable`, then `ListRecover` runs `recover` when nothing is imported. Each is one step under the Pool lock, and the installer can step between them.
- `local_storage` is one step.

The properties, each one sentence:

- `NO_ROOT_BESIDE_DEVICE`: **no root-backed `ployz` Pool exists while a disk carries a `ployz-device` label.** This is finding 1.
- `NOTHING_STRANDED`: **the plugin never refuses a root-backed Pool for device ownership while the disk is present and carries no `ployz-device` label.** It holds on the code as it is, and it is what stops a fix from recording ownership before `zpool create`.
- `READY_ONLY_WITH_THE_DISK`: **`local_storage` never reads Ready while the disk that carries the `ployz-device` label is missing.** This is finding 2. Since e2420abca2 it holds for a recorded device Pool, and breaks only for one the installer stopped before recording.

## Run it

```
cd core && cargo nextest run -p ployz-verify pool_ownership --no-capture
```

`cd core && cargo test -p ployz-verify pool_ownership -- --nocapture` runs the same tests. On a warm build, nextest's Summary line puts the twenty-one tests under a second; the whole command, with cargo's build check, took 0.8 to 3.6 seconds of wall time over three runs; the slowest was the first after an edit, which relinks the test binary. The code as it is has 735 states and the fix 966 (`current_code_breaks_only_the_findings` and `an_intent_keeps_one_owner` print them). Each story prints under its test's name, in brackets above it (`first_path`). PR CI leaves `ployz-verify` out (`--exclude ployz-verify` in the `rust-tests` job of `.github/workflows/ci.yml`). The `models` job in `.github/workflows/main.yml` runs it nightly and on a manual run, within a 30-minute limit, so a red model shows there, not on the PR.

The run is green when all twenty-one tests pass. Read them as five groups.

- **The findings.** Four tests run on the code as it is.
  - `current_code_builds_a_root_pool_beside_an_unrecorded_device_pool` is finding 1, the shortest path that breaks `NO_ROOT_BESIDE_DEVICE`. It starts from the host with an earlier release.
  - `a_fresh_host_never_builds_a_root_pool_beside_the_disk` checks a model that starts only from the fresh host (`fresh_only`, 116 states). There, no path breaks the property, and a Volume create still runs: the test asks for a state that `OneUsable` reached, and only `Request` leads to `OneUsable`, since a List runs its own `one_usable`. With `requests: 0` the test goes red at 28 states. To check that, copy the test into a scratch test (Breaking a guard yourself) and add `requests: 0` to its `fresh` model, rather than editing the test. A filter on the start would not do: the checker keeps only the first path to each state. Starting the fresh-only model from a host with an earlier release turns the test red (383 states).
  - `current_code_keeps_the_root_pool_once_the_disk_returns` prints finding 1's path on to the disk being attached again. It also asserts that no path on the code as it is imports `ployz-device` beside `ployz`.
  - `current_code_reads_ready_while_an_unrecorded_device_is_missing` is what is left of finding 2: the installer stopped between `zpool create` and `remember_device_pool`, and the host booted without the disk, so no file tells `local_storage` the Machine has held a Pool.

  `current_code_breaks_only_the_findings` checks the code as it is. It expects `NO_ROOT_BESIDE_DEVICE` and `READY_ONLY_WITH_THE_DISK` to break, `NOTHING_STRANDED` to hold, and every `COVERAGE` row that `on` keeps for the code as it is to be reached. When the product fix lands, model it as the code writes it and make it the default. Then turn each finding test into a `Broken` flag that restores the old code. `local_storage_needs_to_read_the_marker` is the recorded half of finding 2, turned that way for e2420abca2.
- **The List straddle.** Two replays step a List across the install by hand (`replay`). `a_list_across_the_install_refuses_beside_the_imported_device` is the schedule above, on the code as it is. `the_fix_refuses_a_list_across_zpool_create` is the same straddle under the fix: the List's `one_usable` runs after the intent and before `zpool create`, and its `recover`, before `remember_device_pool`, refuses on the intent with `ployz-device` imported, where the code as it is returns `Ok(None)` and lists nothing.
- **The fix variant and coverage.** `an_intent_keeps_one_owner` runs `proposed()`: every property holds and every `sometimes` is reached. Each `sometimes` is one `COVERAGE` row naming a branch the code handles, and `current_code_breaks_only_the_findings` expects each row that `on` keeps for `as_is()` reached. Making the "installer records CONFIRMED" row unreachable, by adding `&& false` to its predicate, turned both tests red. Each row's predicate requires the branch it names (`took`), so a check that cut that branch from the model and expected the row unreached could not fail; the model has no such check. `some_branches_need_a_broken_guard` shows that `VerifyRefuses`, `Ambiguous`, `Conflict` and `CreateRefusesOwned` are reached on neither variant, which is why they have no row, and that a `Broken` flag reaches each on the code as it is.
- **The code's guards.** Seven tests take guards out with `Broken` flags, all on the code as it is, `as_is_without(..)`. Five drop one guard each and expect a property to fail. One drops the two marker refusals together and expects a property to fail. One drops `recover`'s marker refusal alone and expects the property to hold, since `create`'s refusal backs it up. Their characterization tests run in the command under Bounds.
  - `the_installation_gate_keeps_volume_creates_out_of_the_install` sets `gate_admits_during_install`, which admits a Volume create while the installer runs and lets the installer start beside one (`installer::install_at`'s `try_installation`, `volume_plugin/storage.rs:229-233`). A Volume create then builds `ployz` after the installer's checks, and the installer's `zpool create` labels the disk beside it, with no disk missing. The test first asserts that the code as it is breaks `NO_ROOT_BESIDE_DEVICE` only on paths where the disk went missing. The characterization test is `installation_and_active_handoff_exclude_mutations_across_instances` (`mutation.rs:167`).
  - `ownership_is_recorded_only_after_zpool_create` sets `records_before_create`, which puts `remember_device_pool` before `zpool create`, as 0d1e04b143 had it before cc647240a5 moved it after `existing_device_pool` (`installer/storage.rs:114-120`). It breaks `NOTHING_STRANDED` on a path where the installer stopped. A List while that installer still runs refuses too, so the test filters to the stop. The characterization test is `device_creation_commits_ownership_only_after_confirmation` (`core/crates/ployzd-core/src/installer/storage/tests.rs:1319`).
  - `one_usable_needs_to_confirm_an_unrecorded_device_pool` sets `one_usable_never_confirms`, dropping `one_usable`'s CONFIRMED write (`pool.rs:267-274`). It breaks `NO_ROOT_BESIDE_DEVICE` on a path where the plugin used the device Pool before the disk went missing. The characterization test is `imported_device_admission_preserves_ownership_when_device_later_disappears` (`pool.rs:1142`).
  - `the_installer_needs_its_root_pool_refusal` sets `installer_ignores_root`, dropping the backing check (`installer/storage.rs:54-59`) and `existing_device_pool`'s `ployz` refusal (`:184-193`). It breaks `NO_ROOT_BESIDE_DEVICE` on a path with no disk missing.
  - `recovery_needs_the_marker_refusals` sets `recover_ignores_marker` and `create_ignores_marker`, dropping the marker refusals in `recover` and `create` (`pool.rs:482-487`, `:574-578`). It breaks `NO_ROOT_BESIDE_DEVICE` on a path where `remember_device_pool` ran. The characterization tests are `imported_device_admission_preserves_ownership_when_device_later_disappears` (`pool.rs:1142`) and `a_missing_device_pool_never_becomes_a_file_backed_pool` (`pool.rs:1474`).
  - `create_refuses_when_recover_ignores_the_marker` sets `recover_ignores_marker` alone. The property holds on paths where `remember_device_pool` ran, and the test prints the path where `create` refuses.
  - `local_storage_needs_to_read_the_marker` sets `observation_ignores_marker`, dropping `local_storage`'s `has_held_a_pool` read (`host_facts.rs:150-151`). It first asserts that the code as it is never breaks `READY_ONLY_WITH_THE_DISK` on a path where `remember_device_pool` ran. With the flag it breaks there, after the host boots without the disk, and on `proposed()` from the Machine recorded before the fix. That was finding 2 before e2420abca2. The characterization test is `no_imported_pool_is_unknown_if_the_machine_has_held_one` (`core/crates/ployzd-core/src/host_facts.rs:370`).
- **The fix's parts.** Five tests each drop one part of the fix on `proposed_without(..)` and expect the property it keeps to fail. They are below, under The fix.

If a test that drops a guard goes from green to red, the guard no longer earns its keep, or the model lost the path that shows it. If `create_refuses_when_recover_ignores_the_marker` goes red, `create`'s refusal no longer backs up `recover`'s.

### Breaking a guard yourself

Set its `Broken` flag through `as_is_without`, or its `Fix` field through `proposed_without`. That changes one model, so only the tests that set the flag see it. Add `--no-fail-fast` to the nextest command, so every test that goes red is listed.

An edit to the model's code changes every model at once, so other tests go red as a side effect:
- **An edit to fix code** changes every `proposed()` model. Deleting the `WriteIntent` arm of `installer_step` turned `an_intent_keeps_one_owner` red, as expected. It also turned `the_fix_needs_recover_to_heed_the_intent`, `the_fix_needs_a_stale_intent_to_clear`, `the_fix_needs_list_to_leave_a_live_intent`, `the_fix_needs_local_storage_to_read_the_intent` and `the_fix_refuses_a_list_across_zpool_create` red, since they need an intent to act on.
- **An edit to a code guard** changes `as_is()` as well. It moves the code-as-is baseline, so the finding tests, which pin exact steps, and `current_code_breaks_only_the_findings` go red too. Making `gated()` return `false` turned 12 of the 21 tests red. No `Broken` flag drops one half of the gate: `gate_admits_during_install` drops both, so either half alone can be broken only by a direct edit. Editing the `Assess` arm's Busy check to `if false`, or the `Request` arm's refusal to `if false`, turned the same 12 red. Under any of these edits the gate test's first assertion fails: it asserts that the code as it is never breaks `NO_ROOT_BESIDE_DEVICE` with the disk present, and it prints the edited `as_is()` path that does.
- **An edit to a guard the fix builds on** can also add a shorter path that a fix part's test pins. Making `observe`'s `held` false (`let held = false && ...`) turned `current_code_breaks_only_the_findings` ("local_storage reads None while the owned disk is missing is never reached"), `an_intent_keeps_one_owner` and `local_storage_needs_to_read_the_marker` red, as expected. It also turned `the_fix_needs_local_storage_to_read_the_intent` red, at its assertion that the break ends with an intent and no marker, since the shortest `READY_ONLY_WITH_THE_DISK` break now starts at the Machine recorded before the fix, which has a marker and no intent.

A side-effect failure is a test whose own flag drops a part that your edit already took out or starved, or a test whose pinned path your edit moved: a finding test, or a fix-part test that asserts its path's shape. A guard that no longer earns its keep fails with its flag alone, on a model with no other edit.

A scratch test inside `pool_ownership::tests` can call the module's private helpers. Run it with `cd core && cargo nextest run -p ployz-verify pool_ownership::tests::scratch --no-capture`. It also adds to the twenty-one tests the full run counts.

```rust
#[test]
fn scratch() {
    let model = proposed_without(Fix { intent_never_clears: true, ..Fix::default() });
    let checker = check(model);
    println!("{} states", checker.unique_state_count());
    for name in [NO_ROOT_BESIDE_DEVICE, NOTHING_STRANDED, READY_ONLY_WITH_THE_DISK] {
        let broke = checker.discovery(name).is_some();
        println!("{name}: {}", if broke { "breaks" } else { "holds" });
    }
    // A COVERAGE row's name is the name of its `sometimes` property.
    breaks(proposed(), COVERAGE[0].name);
}
```

## The fix

The fix keeps the marker's bytes and adds three parts. They are a design for a later PR. No product code has them yet.

1. Before `zpool create`, the installer atomically writes an intent: a sibling file of the marker, naming the device.
2. With no importable `ployz-device` and no marker, `recover` reads the intent. It refuses while the intent's disk is missing or labelled. It removes an intent whose disk is present with no label, since `zpool create` never landed there, and goes on as the code does, but only for a caller that holds the installation gate's shared guard. List and Inspect hold none (`removal.rs:98-103`, `:70-71`), so for them `recover` leaves the intent and returns `Ok(None)`: their installer may still be before `zpool create`. `recover` imports a present labelled disk first (`pool.rs:472-480`) unless the `zpool import` scan does not list it. Within the bounds that is a List across `zpool create`: its `one_usable` ran before, its `recover` after it and before `remember_device_pool`, and the scan does not list an imported Pool (`the_fix_refuses_a_list_across_zpool_create`). A label the scan skips for another reason has no state in the model.
3. With no Pool listed and no importable `ployz-device`, `local_storage` also reports `None` for an intent that still stands. For the marker it already does (e2420abca2).

The fix needs no lock of its own, but it needs `recover` to know whether its caller holds the gate. A Volume create or copy holds the shared guard from before `recover` to after `create` (`pool.rs:134-143`, `mirror.rs:196-201`), so no installer runs while it reads an intent (`mutation.rs:77-81`). List and Inspect run while the installer does. If List cleared a stale-looking intent, it could do so while the installer is between the intent and `zpool create`; the installer would then label the disk and could stop before CONFIRMED, and a boot without the disk would bring finding 1 back (`the_fix_needs_list_to_leave_a_live_intent`). So in the product, `recover` (`pool.rs:446`) would take whether its caller holds the shared guard, and its clear would need it. `pool_or_gate` calls `recover` under that guard (`storage.rs:223`) and passes yes, for `create` and for `first_pool` (`mirror.rs:195`). `observe`, which List and Inspect read through, holds none and passes no (`pool.rs:297`, `:304`).

The model takes this rule rather than having List and Inspect take the shared guard. That other rule would let the rescan clear a stale intent. But a List holding the shared guard makes the installer's `try_installation` fail at once (`mutation.rs:79`), so an install (`installer::install_at`'s `try_installation`) or a new upgrade (`machine/local_machine/upgrade.rs:41`, through `try_exclusive_installation` in `machine/local_machine/turns.rs:512`, after the replay of an existing attempt at `upgrade.rs:32-36`) that starts during any rescan's List would fail. Settling an existing attempt still succeeds: `settle` ignores Busy (`installer/upgrade.rs:325`, `:335`). Also, List and Inspect would fail with "a Ployz installation or upgrade is active" during an install (`mutation.rs:26-27`).

The clear needs a gated caller to run while the disk is present. If an install dies before `zpool create` and its disk goes missing before any gated caller runs, every Volume create refuses on the intent (`RefusesIntent`; the `COVERAGE` row "recover refuses while the disk of an intent left before zpool create is missing"), `local_storage` reads `None`, and `server show` and Cloud print "Volume support unknown" (`show.rs:278`, `server-status.ts:8`), until the disk returns. Once it returns, the next gated caller clears the intent, and `create` builds the same root-backed `ployz` the code as it is would have built at once (`ClearsStale` goes on to `CreateRoot`, the `COVERAGE` row "recover clears an intent the installer left before zpool create"). In both, a later `ployzd install --storage zfs:<device>` refuses on the backing file (`installer/storage.rs:54-59`). So the fix's cost is the refusal window, not a different end state.

The fix never removes an intent after `remember_device_pool`. Once the marker exists, `recover` refuses on the marker first, so nothing in the bounds needs the intent gone.

`proposed()` also starts from a Machine the code as it is recorded: `ployz-device` imported and CONFIRMED, with no intent. Machines the current installer recorded have a marker and no intent. This start is the one among them with the disk present and imported, and from it the model explores the disk going missing, which was finding 2 before e2420abca2 (`local_storage_needs_to_read_the_marker` prints that path with the marker read dropped). It is the only start with a marker and no intent, so it is what tests that `local_storage`'s intent read does not stand in for its marker read.

Each part has a `Fix` field and a test that breaks the property it keeps on `proposed_without(..)`:

| Part of the fix | `Fix` field | Test | Property it keeps |
|---|---|---|---|
| The intent before `zpool create` | `no_intent` | `the_fix_needs_the_intent` | `NO_ROOT_BESIDE_DEVICE` |
| `recover` refuses on an intent that stands | `recover_ignores_intent` | `the_fix_needs_recover_to_heed_the_intent` | `NO_ROOT_BESIDE_DEVICE` |
| `recover` clears an intent whose disk is present with no label | `intent_never_clears` | `the_fix_needs_a_stale_intent_to_clear` | `NOTHING_STRANDED` |
| `recover` clears it only for a caller holding the gate | `ungated_clears_intent` | `the_fix_needs_list_to_leave_a_live_intent` | `NO_ROOT_BESIDE_DEVICE`, and `READY_ONLY_WITH_THE_DISK` on the same path |
| `local_storage` reads `None` for an intent that stands | `observation_ignores_intent` | `the_fix_needs_local_storage_to_read_the_intent` | `READY_ONLY_WITH_THE_DISK` |

To take a part out by a direct edit instead of its flag, edit these lines in `pool_ownership.rs`. Read Breaking a guard yourself first, since a direct edit changes every `proposed()` model.
- The intent: the `Installer::Assessed if self.fix.is_proposed() && !self.proposal().no_intent => Some(Action::WriteIntent)` arm of `installer_step`.
- `recover`'s refusal: `} else if self.fix.is_proposed() && state.host.intent && !self.proposal().recover_ignores_intent {` in `recover`.
- The stale-intent clear: `if !self.intent_is_stale(state.disk) {` in `recover`. `observe` calls `intent_is_stale` too, so leave that call as it is. Making it `if true {` turned `an_intent_keeps_one_owner` red, and `the_fix_needs_list_to_leave_a_live_intent` as a side effect, since its flag's clear never runs.
- The clear only for a gated caller: `} else if gated || self.proposal().ungated_clears_intent {` in `recover`. Making it `true || gated || ...` turned `an_intent_keeps_one_owner` red on `NO_ROOT_BESIDE_DEVICE`, and no other test. With the `Fix` field, a scratch check found `READY_ONLY_WITH_THE_DISK` broken too: after the boot without the disk, `local_storage` reads Ready, since the List removed the intent.
- `local_storage`'s intent read: `intent` in `observe`'s `held || intent`.

`the_fix_needs_a_stale_intent_to_clear` is the model's installer that fails before `zpool create`. It writes the intent, stops, and leaves the disk with no label. A `recover` that refuses on any intent then refuses on that host. The story ends on a List's refusal; a Volume create there takes the same branch. A List while that installer still runs refuses too, so the test filters to the stop.

`the_fix_needs_list_to_leave_a_live_intent` pins this race. The installer writes the intent, a List's `recover` clears it while the disk is still blank, `zpool create` labels the disk, the installer stops, and a boot without the disk leaves `recover` with nothing to refuse on.

Every `always` holds on `proposed()`, so passing it to `breaks` with an `always` panics with "a path breaks the property". To see a fix part's break, pass the fix with that part dropped: `breaks(proposed_without(Fix { intent_never_clears: true, ..Fix::default() }), NOTHING_STRANDED)`. To print the first path that reaches a `sometimes`, pass its `COVERAGE` row's name to `breaks`, which looks for a state where a `sometimes` holds (`first_break`): `breaks(proposed(), "recover clears an intent the installer left before zpool create")`. To print every row's first path, loop over `COVERAGE` and call `breaks(model, row.name)` for `proposed()`, and for `as_is()` on the rows that `on` keeps for it.

Notes for the PR that ships the fix:

- `local_storage` gets heavier. Today it runs `zpool list` and checks the files `has_held_a_pool` reads (`local_storage_at` in `host_facts.rs`). To read `None` for an intent that stands, it also needs an import scan and the intent. It reads them under neither the gate nor the lock, as it reads `zpool list` today.
- Check every reader of `observe_storage` (`inspect` in `machine/local_machine.rs`, `prepare_volumes` and `create_container_admitted` in `machine/local_machine/container.rs`), as for the marker. `None` makes the Machine's own container create refuse through `require_eligible` with `StorageUnobservable` (`prepare_volumes` in `container.rs`, `require_eligible` and `unknown_error` in `docker/lifecycle.rs`), where Ready let it through.
- The stale-intent clear trusts the device the intent names. Name it by a stable ID, such as a `/dev/disk/by-id` path, so a renamed device is not read as present with no label.
- Machines already in finding 1's state, with `ployz` beside an unimported `ployz-device`, have no intent and no marker, so the fix does not repair them.
- `recover` gains a parameter saying whether the caller holds the installation gate's shared guard (`pool.rs:446`). `pool_or_gate`, which calls it only under `creation_gate`'s guard, passes yes (`storage.rs:223`), and `create` and `first_pool` (`mirror.rs:195`) go through it. `observe` passes no (`pool.rs:297`, `:304`), for List and Inspect (`removal.rs:98-103`, `:70-71`). `PoolStorage::admit` (`pool.rs:282-287`) passes no too, since its callers hold no such guard. A new caller has to choose.
- Under the fix, a `docker volume ls` or a rescan whose List runs `one_usable` before `zpool create` and `recover` before `remember_device_pool` answers with the intent's refusal, where the code as it is answers with no Volumes (`the_fix_refuses_a_list_across_zpool_create`). A List whose `recover` runs after `remember_device_pool` refuses on the marker under both: `a_list_across_the_install_refuses_beside_the_imported_device` shows it for the code as it is, and the same replay under `proposed()`, with `WriteIntent` added, took `RefusesOwned` in a round-1e scratch run, since the fix checks the marker before the intent. Either refusal ends at the next List while `ployz-device` stays imported, since that List's `one_usable` returns it.
- While the intent's disk is missing, nothing on the Machine can tell an intent left before `zpool create` from one left after it, which is the case the fix refuses on. A rerun of `ployzd install --storage zfs:<device>` fails first, resolving the missing device (the `fs::canonicalize` call in `prepare_storage`). The ways out are to reattach the disk, after which the next gated caller clears the intent, or for the operator to delete the intent, accepting a root-backed Pool beside a label if `zpool create` had landed. An installer rerun that finds an intent from an earlier attempt with its disk present needs a rule too. The model runs one attempt, so it says nothing about that rerun.
- Bet 3 says "A removal mark is the one persisted intent, finished by later admissions, never by a timer" (`core/DESIGN.md`). The intent file is a second one, finished the same way, by a later gated admission. The PR that ships the fix must amend bet 3 or argue why the file is not a persisted intent.

## Read a counterexample

A failure prints the test name, the property, the model's flags, and a numbered story cut at the first state in BFS order that breaks the property, so the last row is the broken state. For a `sometimes`, the story is cut at the first state that reaches it. `breaks` keeps that first path with a visitor and stops at the first discovery (`finish_when(HasDiscoveries::AllOf(..))`). `breaks_where` keeps the first path that also passes a filter on the path, and explores the whole model. The checker visits each state once, so the filter sees only the first path to each state. Each row is one step in the code's words, then the disk, the cache file, the host's release and files, the installer and the plugin, for example:

```
 9. Plugin: recover; no backing file, no importable ployz-device, no marker: returns Ok(None) (`ployzd_volplugin::volume_plugin::pool::PoolStorage::recover`) (pool.rs recover)
    disk: present=false label=true imported=false cached=true | host: release=true marker=false root=false | installer: Stopped | plugin: Creating
```

`present` is whether the host sees the disk, `label` whether it carries a `ployz-device` label, and `imported` whether `ployz-device` is imported. `cached` is whether the cache file lists `ployz-device`. `release` is whether a release with its volume plugin is installed. `marker` is whether `/var/lib/ployz-machine-pool.device` holds CONFIRMED. `root` is whether the root-backed `ployz` exists on `/var/lib/ployz-machine-pool`. Under the fix, `intent` is whether the intent file exists. `installer` and `plugin` are where each is: the next step of `prepare_storage` and `create_device_pool`, and of `VolumeStorage::create` or a List. Row 0 names the starting host. A row says `(under Broken)` where a guard was skipped and the model has a `Broken` flag set; under a direct edit with no flag set, the row drops the label (`story`). A row says `(the fix)` where the fix acted.

Write the story out in the code's words before deciding anything: what the installer wrote, where it stopped, what the disk and the cache file did, and what each plugin step read.

A test that fails inside `assert_properties` (`an_intent_keeps_one_owner`) reports only the first property it finds broken (stateright 0.31.0's `checker.rs:479-493`), and prints the raw path of actions instead of the rows. To see whether other properties broke too, read `checker.discovery(name)` for each property on `check(model)`, as the scratch test above does. To see the rows, call `breaks` with that model and property in a scratch test.

## Real bug or model error

A counterexample is a **lead**, not a verdict. Confirm each step of the story against the function it names before calling it a bug. Each `Action` and `Branch` variant's doc comment names its file and function, or, for the world's steps, the boot behaviour under What the model copies. `reads_as` prints the statement each step copies.

- If a step does something the code cannot, fix the model and say so. Three places are the usual suspects. `actions` decides which steps are offered in each state, including the boot steps and what needs a release. `PoolOwnership::step` holds the installer's steps, the gate's refusals and the plugin's `create`. `one_usable`, `recover` and `observe` copy the plugin's and `local_storage`'s reads.
- If every step matches the code, it is a finding. Report it in plain words with the path. Keep the property and the model as they are, because weakening either to go green hides the bug.

Finding 1 has a path of 11 rows (`current_code_builds_a_root_pool_beside_an_unrecorded_device_pool`), filed as NIC-982. It needs the plugin installed before the installer runs, as under Where the plugin comes from. It also needs the disk missing before anything records ownership, as under What closes the route. It also happens on the real `create_device_pool` and a Volume create over the plugin socket, with a fake `zpool`, and end to end on a real Machine by route (a), in the live run this skill calls lane F1.

1. An earlier `ployzd install` left a release, its plugin and ZFS, and no Pool.
2. `ployzd install --storage zfs:<device>` takes the gate, its checks pass on an empty disk (`prepare_storage`'s checks, from the `fs::canonicalize` call to `empty_device`), and `zpool create ployz-device` labels and imports the disk (`:101-113`).
3. The installer stops before `remember_device_pool` (`:120`) and releases the gate. It crashed or was killed, or `existing_device_pool`'s backing check refused with `ployz-device` still imported (`:234`). In lane F1's run 2, a kill right after `zpool create` printed nothing, and the installer exited 137.
4. The host boots without the disk. The cache file still lists `ployz-device`.
5. A Volume create takes the Pool lock (`pool.rs:133`). `pool_or_gate`'s `one_usable` finds nothing imported (`:354-357`), so it takes the gate, finds nothing again and calls `recover` (`volume_plugin/storage.rs:219-223`). With no backing file, `recover`'s `zpool import` scan lists no `ployz-device` (`pool.rs:456-471`), and `has_device_pool` finds no marker (`:482`, `:550-552`). It returns `Ok(None)` (`:488`).
6. `create` passes its marker-only refusal (`:574-578`), creates the backing file (`:586-597`), runs `zpool create ployz` on it (`:607-631`), and its `one_usable` returns `ployz` (`:632-639`). The Volume is created on it (`:144-145`), on the host root filesystem. That `zpool create` rewrites the cache file without `ployz-device`.

The installer has a third way to stop there that the model has no step for. `existing_device_pool` can return `Ok(false)`, when `ployz-device` is neither listed as usable nor importable (`installer/storage.rs:205-221`), and `create_device_pool` refuses with "the device Machine Pool was not imported after creation" (`:114-119`). That leaves the label and no marker with `ployz-device` not imported. One of the scratch repros took this refusal into the plugin's root create.

What a user sees on this path:

- First, the device install fails. Killed, it prints nothing and exits 137 (lane F1). Otherwise it crashes, or it prints its refusal, such as "Machine Pool ployz-device is not backed solely by <device>" (`installer/storage.rs:258-264`), or "the device Machine Pool was not imported after creation" (`:117`) for the refusal the model has no step for.
- While the disk is missing and before the create, `local_storage` reads Ready (its no-Pool arm). `ployz server show` prints it as "Managed volumes available" (`format_storage`, `core/crates/ployz/src/handlers/server/show.rs:280`), and so does Cloud (`volumeSupportText`, `dashboard/src/modules/machines/server-status.ts:9`). Placement treats Ready as eligible (`core/crates/ployz-core/src/service/eligibility.rs:207-209`).
- The Volume create succeeds on `ployz`. `local_storage` then reads Pool (its one-Pool arm): `server show` prints "Managed volumes available" with the root-backed Pool's size (`show.rs:281-290`), and Cloud prints "Managed volumes available" (`server-status.ts:9`).
- When the disk is attached again, `ployz-device` is not imported: the cache file stopped listing it at the root create, and an attach imports nothing. `current_code_keeps_the_root_pool_once_the_disk_returns` prints that path, with `cached=false` at the attach. With `ployz` imported, `admit` returns it from `one_usable` and never reaches `recover` (`pool.rs:282-287`). Volumes stay on the root-backed Pool, and the disk sits unused with an importable `ployz-device` label.
- A rerun of the installer with that disk refuses at `installer/storage.rs:54-59`, since the backing file exists. A rerun is out of the model's bounds.
- If an operator imports the disk by hand (`zpool import ployz-device`), `one_usable` refuses both Pools: `choose` finds a usable Pool other than the one the backing file holds (`machine_pool.rs:636-637`), and `writable` answers "This Server won't write to a Pool, since it can't tell which of these is its own: ..." (`:550`, `:667-668`). Volume create and Path both fail with it. A scratch test at 48582970f9 reproduced the refusal over the plugin socket, with a fake `zpool`, under the message `machine_pool::one_usable` gave then. An operator's import is out of the model's bounds.

Finding 2 is closed for a recorded device Pool. Before e2420abca2, `local_storage` read only `zpool list`. Once the installer had recorded the device Pool and the host booted without the disk, it answered Ready, while `recover` refuses a root-backed Pool on that host (`pool.rs:482-487`). It now reads `None` there, since the marker says the Machine has held a Pool (`host_facts.rs:150-151`). `ployz server show` and Cloud print "Volume support unknown" (`show.rs:278`, `server-status.ts:8`), and placement reads `Unknown(MissingStorageEvidence)` (`eligibility.rs:213-215`). `local_storage_needs_to_read_the_marker` prints the old path with that read dropped.

What is left has 6 rows (`current_code_reads_ready_while_an_unrecorded_device_is_missing`): the installer stops between `zpool create` and `remember_device_pool`, and the host boots without the disk. No file says the Machine has held a Pool, so `local_storage` reads Ready while the labelled disk is missing.

- `ployz server show` and Cloud print "Managed volumes available" (`show.rs:280`, `server-status.ts:9`), and placement treats the Machine as eligible (`eligibility.rs:207-209`).
- A Volume create there builds the root-backed `ployz`, which is finding 1.
- Under the fix, `local_storage` reads `None` for the intent (`the_fix_needs_local_storage_to_read_the_intent` breaks without it).

## A break that stays green

Guards overlap, so removing one can leave all three `always` properties holding. Before calling a guard dead, rerun with a neighbouring `Broken` flag set too, or with the other `Variant` of `fix`.

- Under the fix, the intent never goes away after `remember_device_pool`. So on `proposed()`, `recover_ignores_marker` alone, `create_ignores_marker` alone and `one_usable_never_confirms` each leave all three `always` properties holding, because the intent check still refuses. Removing a guard's branch can still make that branch's `COVERAGE` `sometimes` fail, since each row is registered as a `sometimes` property (`properties`). In a round-2 scratch check on `proposed()`, `recover_ignores_marker` left "recover refuses a root-backed Pool while the recorded device is missing" and "a List across the install refuses on the marker while ployz-device is imported" unreached, `one_usable_never_confirms` left "one_usable confirms a device Pool the installer stopped before recording" unreached, and `create_ignores_marker` left every row reached. Both marker flags together do break `NO_ROOT_BESIDE_DEVICE` on `proposed()`, through the Machine recorded before the fix, which has no intent. That is one reason the code-guard tests run on the code as it is.
- On the code as it is, `NO_ROOT_BESIDE_DEVICE` already breaks through finding 1, so dropping a guard there adds nothing without a filter. `recovery_needs_the_marker_refusals`, `one_usable_needs_to_confirm_an_unrecorded_device_pool`, `the_installation_gate_keeps_volume_creates_out_of_the_install` and `the_installer_needs_its_root_pool_refusal` each keep to paths where their guard matters, and the first three first assert that the code as it is breaks nothing on those paths.
- The installer's two root-backed Pool refusals overlap. With a `ployz` imported, `prepare_storage`'s backing check (`installer/storage.rs:54`) and `existing_device_pool`'s (`:184-193`) each refuse, so `installer_ignores_root` drops both.
- The marker refusals overlap too. `create`'s (`pool.rs:574`) acts only when `recover` skipped the marker, or when `remember_device_pool` lands between a request's `recover` and its `create`, which the gate keeps out. So `create_ignores_marker` alone leaves the code as it is unchanged, and `recovery_needs_the_marker_refusals` sets both.

## Keep the model in step

When a change intentionally alters how the installer records a device Pool, when it installs the plugin, how the gate admits either side, or how the plugin decides to build `ployz`, change the model in the same PR. Examples: a new check, a reordered write, a new lock, a new reader of the marker, a new `zpool` command or cachefile option, or a `local_storage` that reads more than `zpool list`.

1. Update the model function that copies the product function you changed, citing the file and function it copies, and the `reads_as` line that prints it:
   - `install_at`, `install_locked` and the `MutationGate` (`installer/mod.rs`, `mutation.rs`): `PoolOwnership::gated`, the `Assess` and `Request` arms.
   - `install_binaries`, `install_units` and `activate_units` (`installer/release.rs`, `installer/host.rs`): the `release` bit, set in the `Record` arm and in `init_states`, and where `actions` offers `Request` and `Observe`.
   - `prepare_storage`'s named-device path and `create_device_pool` (`installer/storage.rs`): the `Assess`, `ZpoolCreate`, `Verify` and `Record` arms of `PoolOwnership::step`, and `installer_step`.
   - `existing_device_pool`: the `Assess` and `Verify` arms, and `InstallerStops` after `zpool create`.
   - `VolumeStorage::create`, `lock_mutation` and copy's `admit` and `first_pool`: the `Request` arm; `pool_or_gate`'s ungated `one_usable`: the `Probe` arm; `creation_gate`: the `Gate` arm, and when `actions` offers each.
   - `VolumeStorage::list` and `inspect` (`removal.rs`), through `PoolStorage::observe` (`pool.rs`): the `List` and `ListRecover` arms of `PoolOwnership::step`, and when `actions` offers them.
   - `one_usable` and `writable` (`pool.rs`), and `machine_pool::choose` and `writable`: `PoolOwnership::one_usable`.
   - `recover` and `has_device_pool`: `PoolOwnership::recover`.
   - `PoolStorage::create`: the `CreateRoot` arm.
   - `local_storage_at` (`host_facts.rs`), `machine_pool::one_usable` and `DevicePoolFiles::has_held_a_pool`: `PoolOwnership::observe`.
   - A `zpool create` or import that changes the cache file: every arm that sets or clears `cache_lists_device`.
2. If the change adds a guard, add a `Broken` flag that removes it and a `breaks` test naming the property it keeps. A guard with no failing variant is untested.
3. If the change ships the fix, model it as the code writes it and flip the finding tests as described under Run it. Do not delete them, since their printed paths are the record of what the fix keeps out.
4. If a property's meaning changes, change its text and say why in the PR body. Narrow a property only when the code is right and the property was wrong about the design.
5. If the change adds a branch, add a `COVERAGE` row naming it, or add it to `some_branches_need_a_broken_guard` if neither variant reaches it.
6. Move the header's `sync:` forward only after you confirmed each covered function still reads as the model says.

## Bounds and blind spots

These are the bounds. There is one disk and one installer attempt, which starts on that disk while it is empty. The attempt starts from a fresh host or from a host with an earlier release and no Pool; the fix also starts from a Machine recorded before it. The plugin takes at most two Volume creates, one at a time under its lock, and only once a release is installed. List and Inspect run any number of times, each as two steps under the lock, `List` and `ListRecover`, and the installer can step between them. A request refused by the gate does not count. The disk goes missing at most once, and only by a boot, when neither the installer, nor a request, nor a List is running. ZFS's boot import happens only then too. The disk can be attached again at any time. Each rescan is a List, which the model has. The model has no clock, so nothing forces a List within 30 s; see What closes the route.

The installer is another process (`ployzd install`), so it can step between any two of a List's reads, not only at an await. Each read, and why a model step placed after the installer's step lands in the same place:
- `one_usable` (the `List` step) reads the backing file and whether the marker exists (`pool.rs:349-350`), then `zpool list` (`:354`), then, only when `ployz-device` is chosen, the marker's bytes (`:269`). `ployz-device` is listed only after `zpool create`, and the backing file is never the installer's. A `Record` between the marker read and `zpool list` makes `choose` pick `ployz-device` as the sole usable Pool rather than by the record (`machine_pool.rs:614-617` instead of `:589-601`), and returns it all the same. A `Record` between `zpool list` and the marker's bytes leaves the same CONFIRMED marker the List would write. Only the branch differs, `UsesDevice` instead of `Confirms`.
- `recover` (the `ListRecover` step) reads the backing file and the marker (`:447-448`), which matter only with a backing file, then runs the `zpool import` scan (`:456-465`). While the installer runs, the scan never lists `ployz-device`: the disk is blank, or `zpool create` imported it. So no installer step changes the scan's answer, and the import branch (`:472-480`) is never taken.
- After the scan, `recover` reads the marker (`:482`). If `zpool create`, the check and `Record` land between the scan and that read, the List refuses with `ployz-device` imported. A `ListRecover` placed after `Record` reaches the same state, with the same files (`a_list_across_the_install_refuses_beside_the_imported_device`). Codex's round-1e review replayed this at the base with the real List handler and a fake `zpool` whose import scan waits for the install (`scratch_list_marker_changes_during_import_scan`): List answered "device Machine Pool is unavailable". With no `Record` yet, the List returns `Ok(None)`, as a `ListRecover` placed before `Record` does.
- Under the fix, `recover` then reads the intent and the intent's disk. The installer writes the intent, then the label (`zpool create`), then the marker; `recover` reads the marker, then the intent, then the disk. A later read never sees less of the install than an earlier one. If the marker read sees CONFIRMED, the List refuses, as one placed after `Record`. If not, and the intent read sees the intent and the disk read sees the label, it refuses on the intent, as one placed after `zpool create` and before `Record` (`the_fix_refuses_a_list_across_zpool_create`). If the intent read sees the intent and the disk read sees no label, it leaves the intent, as one placed after the intent and before `zpool create`. With no intent, it returns `Ok(None)`, as one placed before the intent. None of these writes a file, so the files are the installer's in each case.

A Volume create takes the Pool lock in `Request`, reads `one_usable` without the gate in `Probe`, and tries the gate once in `Gate` only when that found nothing. It never waits for the gate while holding it, and holds the Pool lock while it tries the gate; the installer takes no Pool mutation lock, so neither waits on the other.

These are out of scope:

- a re-run of the installer after this attempt, and its named-device path's branch for an existing device Pool (`installer/storage.rs:63-64`, `:71-72`)
- `existing_device_pool`'s `Ok(false)` refusal after `zpool create` (`:114-119`), which the model has no step for, as described under Real bug or model error
- an install that crashes after `remember_device_pool` and before `activate_units` (`installer::install_locked`, between `prepare_storage` and `activate_units`), since `Record` includes the release
- the plain `--storage zfs` path and `reconcile_device_pool_marker` (`installer/storage.rs:40-45`, `:134-171`)
- a legacy marker (`"ployz-device\n"`), and a partial write from `one_usable`'s `DevicePoolFiles::confirm_in_place`, a plain `fs::write` (`pool.rs:271-273`, `machine_pool.rs:113-115`)
- a second disk, a disk replaced by another, and `existing_device_pool`'s device-backing checks (`installer/storage.rs:227`, `:233-234`)
- a disk that vanishes under an imported Pool, which ZFS keeps listed but unusable, so `one_usable` refuses it (`machine_pool.rs:218-220`)
- a boot during an installation or a Volume create
- an operator's own `zpool` commands, such as importing `ployz-device` by hand
- `create`'s cleanup after its `one_usable` finds a Pool other than `ployz` (`pool.rs:640-654`). Between `recover` and `create`, the gate keeps the installer out, and only a boot or an operator imports `ployz-device`, so the bounds never reach it. Only `gate_admits_during_install` lets the installer's `zpool create` land there, and `the_installation_gate_keeps_volume_creates_out_of_the_install` keeps to paths where `ployz` came first.
- a backing file left with no label (`pool.rs:490-515`), a destroyed or ambiguous label (`:495-505`, `:517-524`), and an exported root-backed Pool (`:528-532`)
- `release_when_empty` exporting an empty root-backed `ployz` and deleting its backing file (`PoolStorage::release`, `pool.rs:658-675`). It needs every Volume on `ployz` gone, and the model has no step that removes one.
- `create` failing before `zpool create ployz`, such as the host root's reserve or `fallocate` (`:579-605`)
- Volume operations other than the first Pool's creation and List's and Inspect's `admit`, such as removal, which refuses once the Machine has held a Pool that is not imported (`held_imported`, `volume_plugin/removal.rs:44-49`). Inspect shares that refusal through `observed_pool`, and it changes no file or Pool, so the model leaves it out.
- how ZFS imports at boot on any host but Ubuntu 24.04 with ZFS 2.2.2

A green model says nothing about them. Cover the code ones with:

```
cd core && cargo nextest run -p ployzd-core -p ployzd-volplugin -E 'package(ployzd-volplugin) & test(/^(volume_plugin|machine_pool|mutation)::/) | package(ployzd-core) & test(/^(installer::storage|host_facts)::/)'
```

The filter names `ployzd-core` and `ployzd-volplugin`, which hold this code. The build takes minutes, the tests seconds.

## Coverage

Each model step is a copy of code at the sync commit. Reread these when a diff touches them:

- `core/crates/ployzd-core/src/installer/mod.rs`: `install_at`, `install_locked` and `map_admission_error`.
- `core/crates/ployzd-core/src/installer/compensation.rs`: `install_or_compensate`, the upgrade's caller of `install_locked`.
- `core/crates/ployzd-core/src/installer/assess.rs`: `empty_device`.
- `core/crates/ployzd-core/src/installer/host.rs`: `install_units` and `activate_units`, and `installer/release.rs`: `install_binaries`: the `release` bit.
- `core/crates/ployzd/src/main.rs`: `InstallArgs`, for `ployzd install`'s `--storage` default.
- `core/crates/ployzd-core/src/docker/observe.rs`: `RESCAN_INTERVAL`, `ContainerRuntime::observing`, `watch_docker_events` and `sync_volume_observations`: the rescan's period, which the model has no clock for, and the List each rescan runs.
- `core/crates/ployzd-volplugin/src/volume_plugin/removal.rs`: `list`, `inspect`, `observed_pool` and `held_imported`, which run `observe` without the installation gate.
- `core/crates/ployzd-volplugin/src/mutation.rs`: `MutationGate::try_installation` and `try_mutation`.
- `core/crates/ployzd-core/src/installer/storage.rs`: `prepare_storage`'s named-device path, `create_device_pool`, `existing_device_pool` and `remember_device_pool`.
- `core/crates/ployzd-volplugin/src/volume_plugin/pool.rs`: `VolumeStorage::create`, `lock_mutation`, `one_usable`, `writable`, `inventory`, `admit`, `observe`, `recover`'s no-backing branch, `has_device_pool`, `has_held_a_pool`, `create` and `release`.
- `core/crates/ployzd-volplugin/src/volume_plugin/storage.rs`: `admit_mutation`, `pool_or_gate`, `creation_gate`.
- `core/crates/ployzd-volplugin/src/volume_plugin/capacity.rs`: `prepare`, and `trash.rs`: `release_when_empty`, the other callers of `creation_gate`.
- `core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs`: `admit` and `first_pool`.
- `core/crates/ployzd-volplugin/src/machine_pool.rs`: `choose`, `writable`, `one_usable`, `importable_names`, `scanned_on_this_line`, `DevicePoolFiles` (with `has_held_a_pool`) and `CONFIRMED_DEVICE_POOL_MARKER`.
- `core/crates/ployz-core/src/machine_layout.rs`: `machine_pool_file` and `device_pool_marker`.
- `core/crates/ployzd-core/src/host_facts.rs`: `local_storage_at`.

The header's `sync:` commit is `main` when the model was last checked against the code, and every line cited above is at it. Code in the list above that changed after it has not been rechecked.
