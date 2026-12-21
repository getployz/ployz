---
name: verify-upgrade-attempt
description: Model-check one Machine upgrade attempt (request_locked's Accepted receipt, .upgrade-active marker, worker launch and work, settling readers settle/reconcile_locked/reconcile_for_install) and MutationGate::try_mutation for daemon RPCs and volume plugin, against daemon/worker/ployzd install kills, lock holds while daemon start settles, and clear_active Io before/after removing the marker, via core/crates/ployz-verify. Use when a change touches core/crates/ployzd-core/src/installer/upgrade.rs (request, request_locked, replay, latest, settle, work, reconcile, reconcile_for_install, reconcile_locked, launch_worker, worker_state), core/crates/ployzd-volplugin/src/mutation.rs (MutationGate, try_mutation, try_installation, lock_installation, active, mark_active, clear_active), local_machine.rs (inspect, update_machine), turns.rs (admit_installation, finish_mutation, finish_installed, try_exclusive_installation), departure.rs (depart), local_machine/upgrade.rs (request_machine_upgrade, settle_upgrade), record_services_down, docker/refused.rs (start_refused), core/crates/ployzd-api/src/daemon.rs (start-up reconcile), core/crates/ployzd-core/src/installer/mod.rs (install_at), core/crates/ployzd-core/src/installer/host.rs (daemon and volume plugin units), core/crates/ployzd-volplugin/src/volume_plugin/storage.rs (creation_gate), or MachineUpgradeOutcome::is_terminal (MachineUpgradeAttempt::is_terminal) in core/crates/ployz-core/src/rpc/upgrade.rs.
covers:
  - core/crates/ployz-core/src/rpc/upgrade.rs: MachineUpgradeOutcome::is_terminal, MachineUpgradeAttempt::is_terminal
  - core/crates/ployz/src/handlers/server/upgrade.rs: POLL_INTERVAL, poll_upgrade, run_one, run_all
  - core/crates/ployzd-api/src/daemon.rs: Daemon::start
  - core/crates/ployzd-api/src/machine_api/local.rs: ensure_container, inspect
  - core/crates/ployzd-core/src/docker/refused.rs: start_refused
  - core/crates/ployzd-core/src/installer/host.rs: machine_daemon_service_unit, write_units, activate_units, volume_plugin_socket_unit, volume_plugin_service_unit
  - core/crates/ployzd-core/src/installer/mod.rs: install_at, install_locked
  - core/crates/ployzd-core/src/installer/upgrade.rs: request, request_locked, replay, latest, settle, work, record_services_down, reconcile, reconcile_for_install, reconcile_locked, launch_worker, worker_state
  - core/crates/ployzd-core/src/machine/local_machine.rs: inspect, update_machine
  - core/crates/ployzd-core/src/machine/local_machine/departure.rs: depart
  - core/crates/ployzd-core/src/machine/local_machine/turns.rs: admit_installation, finish_mutation, finish_shared, finish_admitted, finish_installed, try_exclusive_installation
  - core/crates/ployzd-core/src/machine/local_machine/upgrade.rs: request_machine_upgrade, settle_upgrade
  - core/crates/ployzd-volplugin/src/mutation.rs: MutationGate, try_mutation, try_installation, lock_installation, active, mark_active, clear_active
  - core/crates/ployzd-volplugin/src/volume_plugin/capacity.rs: prepare
  - core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs: first_pool
  - core/crates/ployzd-volplugin/src/volume_plugin/pool.rs: create
  - core/crates/ployzd-volplugin/src/volume_plugin/storage.rs: creation_gate, pool_or_gate
  - core/crates/ployzd-volplugin/src/volume_plugin/trash.rs: release_when_empty
removed:
  - core/crates/ployz-client/src/sdk/github_build.rs
  - dashboard/src/modules/machines/server-policy.inngest.ts
  - dashboard/src/modules/server-upgrade/server-upgrade.server.ts
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify the Machine upgrade attempt

The model in `core/crates/ployz-verify/src/upgrade_attempt.rs` explores every interleaving of one upgrade attempt on one Machine. Four processes take part: the daemon, the worker unit, `ployzd install` and the volume plugin.

Around the attempt run settling readers: one the daemon hosts at a time, with `ployzd install` beside it. Any number of `try_mutation` calls run too, from daemon RPCs and from the volume plugin. The daemon, the worker and `ployzd install` can each be killed between any two of their steps. The lock holder's `clear_active` can return Io before it removes the marker or after.

The model has two start states: a Machine with no receipt and no marker, and one with `.upgrade-active` and no receipt. The fix variant changes what `try_mutation` reads. It also adds a release from before the fix that still reads the marker alone.

Paths below are under `core/crates/ployzd-core/src/` unless they say otherwise. `mutation.rs` and `volume_plugin/` are in `core/crates/ployzd-volplugin/src/`; `daemon.rs`, `machine_api/` and `build_tests.rs` are in `core/crates/ployzd-api/src/`. A bare `:n` is in the file last named.

## What the model copies

**The processes.**
- **The daemon** runs `request_locked` in a task that holds the lock (`installer/upgrade.rs:213-215`). It also hosts every RPC: Inspect, a resend, Leave, a new upgrade request, and the mutations that admit through `admit_installation`.
  - One `DaemonDies` ends the task and every reader the daemon hosts, and releases their locks.
  - systemd starts it again (`Restart=always`, `RestartSec=2`, `machine_daemon_service_unit` in `installer/host.rs`).
  - Daemon start runs `reconcile` before it serves anything (in `Daemon::start`). So after a kill, daemon start is the only daemon caller the model offers (`Daemon::Down`, then `Daemon::Starting`).
  - `reconcile` drops what `settle` returns (`installer/upgrade.rs:448-450`), so a daemon start whose `settle` lost `try_installation` serves anyway (in `Daemon::start`, after `reconcile`).
  - A daemon start whose `clear_active` returns Io fails, and the daemon exits again (in `Daemon::start`).
- **The worker** is its own transient unit (`installer/upgrade.rs:520-588`).
- **`ployzd install`** is its own process, with its own reader slot (`State::install`). It runs beside the daemon's reader, including daemon start.
- **The volume plugin** is its own unit (`write_units`, `activate_units`, `volume_plugin_socket_unit` and `volume_plugin_service_unit` in `installer/host.rs`). Its `creation_gate` runs `try_mutation` (`volume_plugin/storage.rs`) whether or not the daemon is up, and only before it creates the first Machine Pool.

The lock is an `flock` on an open file, so a kill releases it (`mutation.rs:37`).

**The request.** `request_machine_upgrade` replays the attempt's id, then takes the installation lock with `try_exclusive_installation` (`machine/local_machine/upgrade.rs:32-40`, which calls `try_installation` in `LocalMachine::try_exclusive_installation` in `machine/local_machine/turns.rs`). Under the lock, `request_locked` (`installer/upgrade.rs:227-304`) does the following:
- reads the receipt `upgrade-attempt.json` (`:238`);
- runs `reconcile_locked` on it (`:246`);
- refuses a live receipt (`:247-248`) and an existing marker (`:252-253`);
- writes Accepted (`:292`), then `.upgrade-active` with `mark_active` (`:293`, `mutation.rs:107-111`), then launches the worker (`:295`);
- if the launch fails, writes Failed{Launching} (`:296-300`), then clears the marker (`:301`).

Only `:293` writes the marker, and it follows the Accepted write. A marker with no receipt therefore comes from outside the attempt, as ployzd's `machine_api/local_tests.rs:145` and `build_tests.rs:548-549` write it. The model starts from that state too.

**The worker.** `work` (`installer/upgrade.rs:364-418`) does the following:
- waits for the lock with `lock_installation` (`:371`) and reads the receipt (`:373`);
- returns `NotActive` for a receipt that is not its own or is already terminal (`:374-376`). Its `guard` holds the lock from `:371` until that return. The model takes these as two steps, `WorkerLocks` and `WorkerRefuses`;
- otherwise writes Running (`:387`), installs, writes the terminal receipt (`:408-415`) and clears the marker (`:416`).

The unit has `RuntimeMaxSec=15min` (`:22`, `:543`).

**`clear_active`** (`mutation.rs:113-123`) has three outcomes:
- **The marker names the attempt.** It removes it (`:116`), then syncs the directory (`:121`).
- **No marker.** It returns Ok and removes nothing (`:118`). The story prints that as "finds no .upgrade-active and removes nothing".
- **Io.** An Io from reading or removing the marker (`:116`, `:119`) leaves the marker: `ClearFails { removed: false }`. An Io from the sync (`:121`) comes after the removal: `ClearFails { removed: true }`.

The caller returns the Io with `?`.

**Admission.** `try_mutation` (`mutation.rs:55-69`) takes the lock shared (`:57`), then reads the marker (`:58-62`). It answers Busy, "a Ployz installation or upgrade is active" (`:26`), when another process holds the lock or the marker exists. Every receipt and marker write holds the lock exclusively, so neither changes while `try_mutation` holds it shared.

The model has three askers:
- **`Asker::Daemon`**, for a daemon RPC. It runs only while the daemon serves.
  - `admit_installation` (`LocalMachine::admit_installation` in `machine/local_machine.rs`), and through it:
    - `finish_mutation` and `finish_admitted`, which calls `admit_installation`, for enroll, register, update, forget and Leave;
    - `finish_installed`, for a Deploy's container step (the `EnsureContainer` handler `ensure_container` in `machine_api/local.rs`, `ensure_container` and `converge_now` in `machine/local_machine/container.rs`), and Private Access and the Ingress doors (`set_private_access` and `restore_private_access` in `machine/local_machine/private_access.rs`, `set_ingress_doors` and `restore_doors` in `machine/local_machine/ingress_doors.rs`), whose restores also run from daemon start, after `reconcile` (`LocalMachine::restore_held_at_boot`);
    - image ingest (`ensure_image_ingest` in `machine/local_machine/container.rs`);
    - a Build's admission (`build.rs:288-290`).
  - The Update policy path (`LocalMachine::update_machine` in `machine/local_machine.rs`, through `finish_shared`, which admits through `admit_installation` too). It takes every update that leaves the name, the public IP and the advertised endpoints unchanged. That includes labels and the policy fields: `accepts_builds`, `accepts_services`, `accepts_ingress` and build concurrency (`MachineUpdate::is_policy_edit` in `core/crates/ployz-model/src/domain/machine.rs`). Other updates go through `finish_mutation`.
- **`Asker::Plugin`**, for the volume plugin, at any time. Its `creation_gate` gates the first Machine Pool's creation: a Volume create (`pool_or_gate` in `VolumeStorage::create`, `volume_plugin/pool.rs`), a mirror's or backup restore's `first_pool` (`volume_plugin/mirror.rs`) and capacity's prepare (`volume_plugin/capacity.rs`). The hourly release of an empty Pool's disk (`release_when_empty` in `volume_plugin/trash.rs`) takes `creation_gate` too, and skips the release when it is refused. Every other plugin route takes only the plugin's own mutation lock (`admit_mutation`), so an upgrade never waits on storage; the upgrade restarts the plugin, and each of those routes is crash-ordered.
- **`Asker::Older`**, under the fix only. It stands for a release before the fix.

**The settling readers.** `settle` (`installer/upgrade.rs:316-341`) repairs what a stopped writer left:
- **A terminal receipt:** `try_installation` (`:323`), then `clear_active` (`:324`). On Busy it returns the receipt as Ok and clears nothing (`:325`, `:328`).
- **A receipt that is not terminal:** `worker_state` (`:330`). A running unit returns the receipt as it stands (`:330-331`). Otherwise `try_installation` (`:333`), which returns on Busy (`:335`), then a re-read under the lock (`:338`) and `reconcile_locked` (`:339`).

`worker_state` reads `systemctl show`, and a unit that is not found reads Stopped (`:596-651`).

`reconcile_locked` (`:472-495`) clears the marker of a terminal receipt (`:477-478`). It returns while the unit runs (`:481-482`). Otherwise it writes Interrupted (`:484-492`), then clears the marker (`:493`).

| Caller | Process | Route | When it runs |
|---|---|---|---|
| Inspect | daemon | `LocalMachine::inspect` in `machine/local_machine.rs`, through `latest` (`installer/upgrade.rs:119-127`). A `settle` error is logged as "could not read the latest upgrade attempt", and Inspect answers without the attempt (the `Err` arm of `latest` in `LocalMachine::inspect`). | Whenever a client sends Inspect (`inspect` in `machine_api/local.rs`). The daemon has no timer for it. Senders include `ployz server ls` (lane 3, below); a Deploy's and `ployz server show`'s storage reads (`observe_machine_storage` in `core/crates/ployz-connect/src/cluster.rs`, called from `core/crates/ployz-client/src/deploy/pipeline.rs` and `sdk/prepare.rs`); the SDK's `inspect` (`core/crates/ployz-client/src/sdk.rs`); a GitHub build (`core/crates/ployz-client/src/sdk/github_build.rs:303`, under `removed:`); the browser dashboard opening its Servers (`openFleet` in `dashboard/src/modules/live-cluster/live-cluster.ts`); and Cloud's enrollment (`readCluster` in `dashboard/src/modules/machines/enrollment.server.ts`), forget (`reachServers` in `dashboard/src/modules/machines/forget-servers.server.ts`) and pairing removal (`removeEndpointPairing` in `dashboard/src/modules/machines/pairing-removal.server.ts`). |
| A resend of the same attempt | daemon | `machine/local_machine/upgrade.rs:32-36`, through `replay` (`installer/upgrade.rs:99-115`), which returns `settle`'s error | The CLI polls every second (`POLL_INTERVAL` and `poll_upgrade` in `core/crates/ployz/src/handlers/server/upgrade.rs`) and stops at the first terminal reply (the `is_terminal` check in `run_one`'s poll loop) or error. Cloud resends while it watches the attempt (`dashboard/src/modules/server-upgrade/server-upgrade.server.ts:288-292`). |
| Leave | daemon | `LocalMachine::depart` in `machine/local_machine/departure.rs`, through `latest`. A `settle` error fails Leave (the `Err` arm of `latest` in `depart`). | When a user leaves the Machine. `depart` refuses a live attempt (the `Ok(Some(attempt))` arm) and otherwise runs `finish_mutation`. |
| Daemon start | daemon | `Daemon::start`, through `reconcile` (`installer/upgrade.rs:448-450`) and `latest` | Once per start, before the daemon serves |
| A new upgrade request | daemon | `replay` returns None for another id (`installer/upgrade.rs:108-109`); `try_installation` (`machine/local_machine/upgrade.rs:40`, through `try_exclusive_installation`); `request_locked`'s `reconcile_locked` (`:246`) | On the next upgrade |
| `ployzd install` | its own | `install_at`: `try_installation`, then `reconcile_for_install` (`installer/upgrade.rs:453-470`), both in `installer::install_at`, holding the lock through `installer::install_locked` | When an operator runs it |

**The finding.** Every terminal write comes before its `clear_active`:
- the request's Failed{Launching} at `:300`, before `:301`;
- the worker's terminal write at `:415`, before `:416`;
- `reconcile_locked`'s Interrupted at `:492`, before `:493`.

Each window can open in two ways: the writer's process is killed between the two, or `clear_active` returns Io before it removes the marker (`mutation.rs:116`, `:119`). An Io at the sync (`:121`) opens no window, because the marker is already gone. Either way the lock is released while the marker still names a finished attempt. `try_mutation` then answers Busy on the marker alone, until a settling reader wins `try_installation` and clears it.

The property that breaks is `BUSY_ONLY_WHILE_LIVE`: "try_mutation answers Busy only while a process holds the installation lock or the receipt is not terminal". It is checked for the current release's askers, Daemon and Plugin. A missing receipt counts as not terminal, so a bare marker's Busy does not break it.

**The resend's readiness record.** Since 3de80ea226, a resend whose `replay` returns Succeeded goes on to `settle_upgrade` (`machine/local_machine/upgrade.rs:57-116`):
- `start_refused` (`docker/refused.rs`) takes `try_mutation` as a daemon asker. On Busy the resend answers Running{Readiness} and writes nothing. Otherwise it starts the Containers storage refused, then drops its guard.
- `failed_starts` reads each Container. If one did not start, `record_services_down` (`installer/upgrade.rs`) takes `try_installation`. On Busy the resend answers Running{Readiness} and writes nothing. Otherwise, holding the lock, it reads the receipt and, if it still holds the attempt the resend settled, writes Failed{Readiness} over Succeeded.

The model runs it in its own slot (`State::readiness`), beside the daemon's next reader, as the daemon serves RPCs at once: `Readiness::Restart`, `Readiness::RecordRead`, `Readiness::RecordWrite`, and `NoneFailed` for a resend that finds every Container running. `RECEIPT_FINAL` changed on purpose with it: it was "once the receipt is terminal, nothing changes it" and is now "once the receipt is terminal, nothing changes it but a resend's readiness record, from Succeeded to Failed{Readiness}" (3de80ea226, `Outcome::ServicesDown`).

**The second finding (NIC-980), fixed.** `NEXT_RECEIPT_KEPT`, "a resend's readiness record never writes over the next attempt's receipt", broke before `record_services_down` took the installation lock, and breaks again under `records_without_lock`. `record_services_down` read this attempt's Succeeded; a new request then took the lock, reconciled the finished receipt, found no marker and wrote the next attempt's Accepted receipt and marker (`NewRequestGoesOn` sets `next_attempt_marked`); the resend wrote Failed{Readiness} over it. The next attempt's worker then found another attempt's receipt and returned NotActive, and no `clear_active` named its marker again (`mutation.rs:117`), so every `try_mutation` and every new request answered Busy until the marker was removed by hand. `a_readiness_record_overwrites_the_next_attempt` prints the path. With the lock, the new request's `try_installation` answers Busy between the read and the write, and a resend whose `try_installation` loses answers Running{Readiness} (`RecordBusy`). The model follows only this attempt's processes after `next_attempt_marked`, so it reads the readiness record's own `try_mutation` as Busy once the next attempt's marker exists and records no answer for it.

**Which callers see which route.** Lane 3 is the live run in PR #3845's Live lanes section: one Boat Machine at the sync commit, with a real upgrade.

| Route | Who sees Busy | Until |
|---|---|---|
| The daemon killed between `installer/upgrade.rs:300` and `:301`, or while a reader it hosts is between a write and its `clear_active` | The volume plugin while the daemon is down (`current_code_leaves_a_finished_upgrade_refusing_mutations`). Daemon RPCs too, once daemon start's `settle` loses `try_installation` and the daemon serves. Two processes can hold the lock then: `ployzd install` (`daemon_start_loses_the_lock_to_ployzd_install`) and a late worker that holds it until it returns NotActive (`daemon_start_loses_the_lock_to_a_late_worker`). `DAEMON_START_SETTLES_FIRST` says that is the only way: "a daemon RPC answers Busy on the marker a killed daemon left only after daemon start's settle lost try_installation". | Daemon start's `settle` when it wins the lock. After lane 3's `systemctl kill -s KILL ployz`, the marker was gone about 2.1 s after the kill. After a start that lost the lock, as the next row. A daemon start whose `clear_active` returns Io once exits (in `Daemon::start`), and systemd starts it again (`RestartSec=2`, `machine_daemon_service_unit` in `installer/host.rs`). |
| The worker killed between `:415` and `:416`, or a one-off `clear_active` Io before removal while the daemon serves | Every daemon RPC and the volume plugin (`the_worker_leaves_a_finished_upgrade_refusing_mutations`, `the_poller_can_stop_before_the_worker_clears`) | The first settling reader that wins `try_installation`: an Inspect from any sender above, a resend, Leave, a new upgrade, a daemon restart, or `ployzd install`. A reader that gets Busy returns the terminal receipt and leaves the marker to the next (`installer/upgrade.rs:322-328`). With the marker removable again, lane 3 saw an Inspect clear it (`ployz server ls` at 18:39:55, the marker gone at 18:39:56.138), a new upgrade go on, and a `systemctl restart ployz` clear it 77 ms after the new start. |
| `ployzd install` killed between `:492` and `:493`, or a one-off Io from its `clear_active` | The plugin (`an_interrupting_reader_leaves_the_same_window`). Its story runs install while the daemon is down, so daemon start then clears the marker. Daemon RPCs see it only if the daemon served when install stopped, or daemon start lost `try_installation` to install. | As above |
| A persistent Io: every `clear_active` on the marker fails, as when it cannot be removed. Lane 3 made it immutable with `chattr +i`, and the worker's clear at `:416` returned EPERM. | Every daemon RPC and the volume plugin, as on the routes above | Until the cause is removed. No reader can clear the marker: each settling caller's own `clear_active` returns the Io. A daemon restart does not end it, because daemon start's `reconcile` returns the Io and the daemon exits before it serves (in `Daemon::start`). The model takes each `ClearFails` as one step, and it has no persistent Io. |

Each route needs a kill, or a filesystem error right after a successful write, inside a window of one statement. A reboot kills the worker and the daemon together, and daemon start then settles, unless another process holds the lock. Two kinds of route leave the daemon serving beside the marker, so daemon RPCs see them until a settling reader wins the lock or the daemon restarts:
- the worker-kill and one-off Io routes;
- a daemon start that lost the lock.

The model has no clock, so it says nothing about how long a window lasts. With the marker removable again, lane 3 saw no clearing in 60 s with no client, then an Inspect from `ployz server ls` clear it. Lane 3 also saw Inspect sent by a Cloud Servers-page load and a Cloud deploy, in the daemon's "could not read the latest upgrade attempt" warnings. A worker that dies mid-install has the same symptom and is likelier. It is outside the finding, and the fix keeps it (The fix).

A daemon start that loses the lock needs a second rare event after the daemon's kill:
- **`ployzd install`** must hold the lock when daemon start's `settle` tries it, and must then stop before its own clear: killed, or its `clear_active` returning Io. An install that reaches its clear removes the marker itself (`reconcile_for_install`, then `reconcile_locked`'s `installer/upgrade.rs:477-478`).
- **A late worker** needs `launch_worker` to time out after systemd started the unit (the 20 s timeout, `installer/upgrade.rs:23`, `:569-576`), so that Failed{Launching} is written, and the daemon killed between `:300` and `:301`. The worker must then hold the lock when daemon start's `settle` tries it. A worker already waiting in `lock_installation` takes the lock when the daemon dies, and returns NotActive after one receipt read (`:371-376`). Daemon start comes `RestartSec=2` later (`machine_daemon_service_unit` in `installer/host.rs`); lane 3 saw systemd schedule the restart 2.03 s after a SIGKILL. So the worker must reach `lock_installation` about then, not before.

**What a user sees while the daemon serves beside the marker.** Each item below answers "a Ployz installation or upgrade is active", unless it says otherwise.
- **`ployz server set` on this Machine.**
  - The CLI sends UpdateMachine (`apply_update` in `core/crates/ployz/src/handlers/server.rs`). A label or policy edit reaches the policy path's `try_mutation` (in `LocalMachine::update_machine`), and other edits reach `finish_mutation`.
  - The daemon maps Busy to Conflict (the `Admission(Busy)` arm of the error mapping in `machine_api/local.rs`).
  - The CLI returns the `RpcError` (`apply_update`) as `Failure::command` (`core/crates/ployz-client/src/failure.rs`, its `Display` impl prints the message, and `report` builds the `--json` error).
  - `ployz server set --accepts-ingress=true` sends Inspect first (`ingress_off` in `core/crates/ployz/src/handlers/server.rs`), and that clears the marker before the update.
- **Enroll, register, forget and Leave.** Leave runs its own `settle` first, which clears the marker unless its `try_installation` loses to another lock holder.
- **Builds and Deploys.** A Build on the Machine fails at its Admission stage (`build.rs:288-290`). A Deploy to this Machine fails its container step (`ensure_container` and `converge_now` in `machine/local_machine/container.rs`). Image ingest (`ensure_image_ingest`) fails too.
- **The volume plugin.** Every plugin path listed under Admission fails, such as `docker volume create`.
- **A Cloud policy change** gets Conflict, and the function retries 3 times (`dashboard/src/modules/machines/server-policy.inngest.ts:50`). Any settling reader between two attempts ends the window, and the next attempt applies. If every attempt gets Conflict, the Servers page reads the policy back unchanged from Runtime observation (`:21-31`), and shows no error.
- **Not refused, and no error shown:**
  - An Inspect-backed command such as `ployz server ls` answers normally, and clears the marker unless another process holds the lock.
  - Cloud's enrollment, forget and pairing-removal flows send Inspect to their session's Machine first, which clears the marker when that Machine is this one.
  - A new upgrade from the CLI or Cloud clears it in its `reconcile_locked` (`installer/upgrade.rs:246`, `:477-478`) and goes on.

**What only a persistent Io adds.** Lane 3 saw the poll, Inspect and Cloud items while the marker was immutable (18:31:39 to 18:38:54 in its log):
- **The CLI's upgrade poll reports a failure for an upgrade that succeeded.** The poll is a resend, and its `replay` reaches `settle` (`installer/upgrade.rs:99-115`). `settle` wins `try_installation`, and `clear_active` returns the Io (`:323-324`), which comes back through `request_machine_upgrade` (`machine/local_machine/upgrade.rs:32-36`). The CLI prints "error: Machine mutation admission failed" (`mutation.rs:29`) with its cause, and exits 3. That is `PARTIAL_EXIT` (`core/crates/ployz-ui/src/error.rs:9-10`), which a run gets while a Server's result is unknown (`run_all`'s `definitive && !upgraded` rule in `core/crates/ployz/src/handlers/server/upgrade.rs`). It needs the poll's own `clear_active` (`installer/upgrade.rs:324`) to fail too. After a one-off Io at `:416`, the poll's next resend clears the marker and gets the terminal receipt.
- **Inspect answers without the attempt.** `ployz server ls` exits 0 with no error, and the daemon logs "could not read the latest upgrade attempt" for each Inspect (the `Err` arm of `latest` in `LocalMachine::inspect`). The marker stays.
- **Leave fails** with the Io (`latest` in `LocalMachine::depart`). Lane 3 did not run Leave.
- **A new upgrade fails** with the Io: `request_locked` runs `reconcile_locked` on the finished receipt (`installer/upgrade.rs:246`), whose `clear_active` returns it (`:478`). Lane 3 ran its new upgrade after it removed the pin.
- **A daemon restart never serves**, as in the route table. Lane 3's restart and kill ran after it removed the pin, so their timings are one-off numbers.
- **A Cloud policy change is lost.** Lane 3's toggle got Conflict on the first attempt and all 3 retries, and the page read the policy back unchanged with no error. A control click after the window closed took effect.

**The characterization tests behind each guard.**

| Guard | Flag, and the model test that sets it | Property that breaks without it | Pinned in ployzd by |
|---|---|---|---|
| `try_mutation`'s shared lock (`mutation.rs:57`) | `mutation_ignores_lock`: `the_lock_keeps_mutations_out_of_an_installation` | `NO_MUTATION_UNDER_THE_LOCK` | `installation_and_active_handoff_exclude_mutations_across_instances` (`mutation.rs:167`) |
| `try_mutation`'s marker read (`:58-62`) | `mutation_ignores_marker`: `the_marker_keeps_mutations_out_of_the_handoff` | `NO_MUTATION_BESIDE_A_LIVE_WORKER` | the same test; `retry-active`'s Busy after the request returned (`installer/upgrade/tests.rs:320-323`); `every_existing_marker_type_fails_closed` (`mutation.rs:185`); `marker_metadata_errors_are_not_absence` (`:195`) |
| `mark_active` before `launch_worker` (`installer/upgrade.rs:293`, `:295`) | `launches_before_marking`: `the_marker_is_written_before_the_launch` | `NO_MUTATION_BESIDE_A_LIVE_WORKER` | `cancelled-launch` asserts `active()` while the launch runs (`installer/upgrade/tests.rs:269`) |
| the worker's terminal check (`installer/upgrade.rs:374`) | `worker_ignores_terminal`: `the_worker_refuses_a_finished_attempt` | `RECEIPT_FINAL` | none |
| `settle`'s re-read under the lock (`installer/upgrade.rs:338`) | `settle_reuses_snapshot`: `settle_rereads_the_receipt_under_the_lock` | `RECEIPT_FINAL` | none |
| `settle`'s `worker_state` (`installer/upgrade.rs:330`) | `settle_skips_worker_state`: `settle_relies_on_the_worker_check_under_the_lock` | no `always` property beyond the finding's; only its own `COVERAGE` row goes unreached | `retry-active`'s replay returning Accepted unchanged (`installer/upgrade/tests.rs:316-319`), together with `installer/upgrade.rs:481` |
| `reconcile_locked`'s `worker_state` (`installer/upgrade.rs:481`) | `reconcile_skips_worker_state`: `reconcile_locked_needs_its_worker_check`, and the second half of `settle_relies_on_the_worker_check_under_the_lock` | `INTERRUPTED_ONLY_STOPPED` | `retry-active`'s other-attempt request answering Busy (`installer/upgrade/tests.rs:347-363`); `interrupted` (`:383-408`) for the stopped branch |
| daemon start's `reconcile` before serving (in `Daemon::start`) | `serves_before_reconcile`: `daemon_start_settles_before_serving` | `DAEMON_START_SETTLES_FIRST` | none |
| `record_services_down`'s `try_installation` (`installer/upgrade.rs`) | `records_without_lock`: `a_readiness_record_overwrites_the_next_attempt` | `NEXT_RECEIPT_KEPT` | `a_readiness_record_waits_for_the_installation_lock` (`installer/upgrade/tests.rs`) |

`launch-failed` (a case of `run_contract_case` in `installer/upgrade/tests.rs`) pins the clear after Failed{Launching}, and `upgrade_worker_contract` (the closing `active()` assertion of `run_worker_case`) pins the clear after work. Neither stops a process between the write and the clear, so neither sees the finding.

Codex's reviews of PR #3845 reproduced these on the real code at the sync commit, in scratch `ployzd` tests that are not in the tree:
- **The end state.** A terminal receipt, the naming marker and a free lock answer Busy. Inspect, `reconcile_locked`, `reconcile_for_install` and daemon start each clear the marker, after which mutation is admitted.
- **The poll.** The poller's `replay` returns the terminal reply under the worker's lock.
- **The Io split.** An Io before removal keeps the marker, and one after removal admits.
- **Daemon start losing the lock.** Daemon start's `reconcile` returns Ok while `ployzd install` holds the lock. Install then stops before its clear, and a daemon RPC answers Busy.

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features --locked -E 'test(/^upgrade_attempt::/)' --no-capture
```

The code as it is has 28576 states and the fix 37349. `current_code_breaks_only_the_finding` and `the_fix_answers_from_the_receipt` print them. Each story prints under its test's name. PR CI doesn't run it: `rust-tests` in `.github/workflows/ci.yml` excludes `ployz-verify`, and the nightly `models` job in `.github/workflows/main.yml` runs every model.

The run is green when all 26 tests pass, in under a second. Read them as six groups.

- **The first finding.** Six tests find a stale marker refusing on the code as it is:
  - `current_code_leaves_a_finished_upgrade_refusing_mutations` is the shortest path that breaks `BUSY_ONLY_WHILE_LIVE`. It pins its six steps: the daemon killed between `installer/upgrade.rs:300` and `:301`, then the volume plugin answering Busy while the daemon is down.
  - `the_worker_leaves_a_finished_upgrade_refusing_mutations` keeps to paths where the worker wrote its terminal receipt and a daemon RPC answers Busy.
  - `an_interrupting_reader_leaves_the_same_window` keeps to paths where `reconcile_locked` wrote Interrupted. Its first path is `ployzd install`, run while the daemon is down, whose `clear_active` after Interrupted returns Io.
  - `the_poller_can_stop_before_the_worker_clears` replays a fixed schedule (`follow`) rather than filtering paths. The checker keeps only the first path to each state, and the last state is the same with or without the poll.
  - `daemon_start_loses_the_lock_to_ployzd_install` and `daemon_start_loses_the_lock_to_a_late_worker` keep to paths where daemon start's `settle` found that process holding the lock (`start_lost_to`). A daemon RPC then answers Busy on the marker the killed daemon left.
- **The second finding.** `a_readiness_record_overwrites_the_next_attempt` sets `records_without_lock`, breaks `NEXT_RECEIPT_KEPT` and checks that `record_services_down`'s read came before the next attempt's Accepted.
- **The window and its rows.**
  - `a_settling_reader_ends_the_window` is the first path where Leave's own `settle` removes the marker a stopped writer left (`State::cleared`), and Leave is then admitted.
  - `each_clearing_row_is_its_callers` checks that each clearing row's witness names the caller in the row's name.
  - `current_code_breaks_only_the_finding` expects `BUSY_ONLY_WHILE_LIVE` to break and every other `always` property, `NEXT_RECEIPT_KEPT` included, to hold. It also expects every `COVERAGE` row that `on` keeps for the code as it is to be reached.
- **The code's guards.** These eight tests set one `Broken` flag each on `as_is_without(..)`. Every test but `settle_relies_on_the_worker_check_under_the_lock` expects the property in the table above to break.
  - `settle_relies_on_the_worker_check_under_the_lock` runs `settle_skips_worker_state`. It expects `INTERRUPTED_ONLY_STOPPED` and `RECEIPT_FINAL` to hold, and only "settle returns a running worker's receipt as it stands" to go unreached among the rows that `on` keeps for the code as it is. Then it runs `reconcile_skips_worker_state` and expects a `settle` caller to break `INTERRUPTED_ONLY_STOPPED` through its own check: `worker_state` read the unit stopped, and the unit started before `try_installation` (`installer/upgrade.rs:330-333`).
  - The guard table names the other seven beside their flags.
- **The fix.**
  - `the_fix_answers_from_the_receipt` runs `proposed()`: every property holds, and every row that `on` keeps for the fix is reached.
  - `the_fix_refuses_a_marker_with_no_receipt` prints the bare marker refusing under the fix.
  - `the_fix_leaves_older_readers_their_window` and `the_fix_keeps_the_dead_attempt_window` print the fix's two limits.
- **The fix's parts.** `the_fix_needs_the_receipt`, `the_fix_reads_the_receipt_only_beside_the_marker` and `the_fix_still_writes_the_marker` each drop one part on `proposed_without(..)`, under The fix.

Every clearing `COVERAGE` row requires `State::cleared` to name its caller. `cleared` is set only on the step where that caller's `clear_active` removed a marker that a stopped writer left (`stranded`). A `clear_active` on an absent marker sets `Branch::ClearsNothing` and no `cleared`.

### Breaking a guard yourself

Set its `Broken` flag through `as_is_without`, or its `Fix` field through `proposed_without`. That changes one model, so only the tests that set the flag see it. Add `--no-fail-fast` to the nextest command, so every red test is listed.

An edit to the model's code changes every model at once. For PR #3845, each edit below was made alone in `core/crates/ployz-verify/src/upgrade_attempt.rs`, run with `--no-fail-fast`, and reverted.
- **A flag made a no-op** means every read of it outside `mod tests` was replaced with `false`. `launches_before_marking` has two reads, in `actions` and in the `Launch` arm of `step`. `settle_reuses_snapshot` has two, in `reader_step` and in `reader_step_reads_as`.
- **A caller never offered** means a `Caller::Inspect => false,` arm (for that caller) put first in the `.filter(|caller| match caller {` of `actions`.
- **`settle_relies_..` goes red with every edit that leaves another non-Fix row unreached.** It pins the exact list of unreached rows under its flag. That is a side effect, not a broken settle guard.

| Edit | Tests that went red |
|---|---|
| R1. In `admission`, `let marker = state.marker && !broken.mutation_ignores_marker;` replaced with `let marker = false;` | 16: `current_code_leaves_..`, `the_worker_leaves_..`, `an_interrupting_reader_..`, `the_poller_..`, both `daemon_start_loses_..`, `current_code_breaks_only_the_finding`, `daemon_start_settles_before_serving`, `settle_relies_..`, `the_lock_keeps_mutations_out_of_an_installation`, `the_marker_is_written_before_the_launch`, and `the_fix_answers_..`, `the_fix_keeps_the_dead_attempt_window`, `the_fix_leaves_older_..`, `the_fix_needs_the_receipt`, `the_fix_refuses_a_marker_with_no_receipt` |
| R2. In `reader_step`'s `At::Clear` arm, `state.cleared = Some(reader.caller);` deleted | `a_settling_reader_ends_the_window`, `current_code_breaks_only_the_finding`, `each_clearing_row_is_its_callers`, `settle_relies_..`, `the_fix_answers_from_the_receipt` |
| R3. Inspect, Replay, Leave or NewRequest never offered | `current_code_breaks_only_the_finding`, `each_clearing_row_is_its_callers`, `settle_relies_..` and `the_fix_answers_from_the_receipt`, at that caller's clearing row. Also `the_poller_..` for Replay, and `a_settling_reader_..` for Leave |
| R4. DaemonStart never offered | as R3, and both `daemon_start_loses_..` |
| R4. Install never offered | as R3, and `daemon_start_loses_the_lock_to_ployzd_install` |
| R5. In `reader_step`'s `At::Clear` arm, `let repaired = false;` | `a_settling_reader_ends_the_window`, `current_code_breaks_only_the_finding`, `settle_relies_..`, `the_fix_answers_from_the_receipt` |
| R6. In `actions`, `Mutate(Asker::Daemon)` offered while the daemon is down (`if serving` made `if true`) | `current_code_breaks_only_the_finding` (`DAEMON_START_SETTLES_FIRST`), and `current_code_leaves_..`, whose pinned path now ends at a daemon RPC |
| R7. In `reader_step`'s `At::TryNonTerminal` arm, `if state.lock_free()` made `if state.lock_free() && !state.worker.active()`, so `settle` checks the worker again once it would hold the lock | `settle_relies_..` |
| R8. In `reconcile_locked`, the `Some(_) if state.worker.active() && ..` arm's guard made `if false` | `settle_relies_..`, `current_code_breaks_only_the_finding`, `the_fix_answers_..`, and, because their pinned paths moved, `current_code_leaves_..`, `daemon_start_loses_the_lock_to_a_late_worker` and `the_worker_refuses_a_finished_attempt` |
| R9. In `admission`, the fix's `marker && !state.receipt_terminal()` replaced with `marker`, dropping the receipt read alone | `the_fix_answers_from_the_receipt` (`BUSY_ONLY_WHILE_LIVE`) |
| R10. In `step`'s `Mark` arm, `if !self.proposal().writes_no_marker` made `if self.fix.is_shipped()`, so the fix writes no marker | `the_fix_answers_..`, `the_fix_keeps_the_dead_attempt_window`, `the_fix_leaves_older_..`, `the_fix_needs_the_receipt` |
| R11. Both reads of `launches_before_marking` made `true`, so every model launches first | `current_code_breaks_only_the_finding`, `current_code_leaves_..`, `daemon_start_loses_the_lock_to_a_late_worker`, `settle_relies_..`, `the_fix_answers_..`, `the_poller_..` (its `Mark` is no longer offered) |
| R12. The fix's `marker && !state.receipt_terminal()` replaced with round 1's `marker && state.receipt_live()` | `the_fix_answers_from_the_receipt`, `the_fix_refuses_a_marker_with_no_receipt` |
| R13. In `settle_busy`, `state.start_lost = true;` deleted | `current_code_breaks_only_the_finding` (`DAEMON_START_SETTLES_FIRST`), both `daemon_start_loses_..`, `settle_relies_..` |
| R14. The one-reader bound restored: in `actions`, `&& state.install.is_none()` added to the `Caller::DaemonStart` arm of the filter, and `&& state.reader.is_none()` to the `Caller::Install` arm | `daemon_start_loses_the_lock_to_ployzd_install` |
| R15. The worker's NotActive refusal made one step: in `step`'s `WorkerLocks` arm, `state.worker = Worker::Refusing;` replaced with `state.worker = Worker::Stopped; Self::release(state); state.took = Some(Branch::WorkerNotActive);` | `daemon_start_loses_the_lock_to_a_late_worker` |
| R16. `BUSY_ONLY_WHILE_LIVE` reads `state.receipt_live()`, so no receipt counts as finished | `current_code_leaves_..` (the bare marker is now its shortest path), `the_fix_answers_..`, `the_fix_needs_the_receipt` |
| R17. The start state with a bare `.upgrade-active` removed from `init_states` | `current_code_breaks_only_the_finding`, `settle_relies_..`, `the_fix_answers_..`, `the_fix_refuses_a_marker_with_no_receipt` |
| R18. In `step`'s `Accept` arm, `} else if state.marker {` made `} else if false {` | `current_code_breaks_only_the_finding`, `current_code_leaves_..`, `settle_relies_..`, `the_fix_answers_..` |
| R19. The Inspect clearing row's predicate reads `Some(Caller::Replay)` | `each_clearing_row_is_its_callers` |
| R20. The fix's marker gate dropped: in `admission`, `marker && !state.receipt_terminal()` replaced with `state.receipt_live()`, as `skips_marker_gate` does | `the_fix_answers_from_the_receipt` (`NO_NEW_REFUSAL`), `the_fix_refuses_a_marker_with_no_receipt`, and `the_fix_still_writes_the_marker`, whose pinned path no longer ends in an admission |
| R21. The fix's marker gate dropped: `marker && !state.receipt_terminal()` replaced with `!state.receipt_terminal()` | `the_fix_answers_from_the_receipt` (`NO_NEW_REFUSAL`), `the_fix_still_writes_the_marker` |
| Each flag made a no-op | that flag's own test. `reconcile_skips_worker_state` also reddens `settle_relies_..`. `settle_skips_worker_state`'s test is `settle_relies_..`, which goes red because the flag's `COVERAGE` row is reached again |

A side-effect failure is a test whose pinned path, flag or unreached-row list your edit already moved. A guard that no longer earns its keep fails with its flag alone, on a model with no other edit.

A scratch test inside `upgrade_attempt::tests` can call the module's private helpers. Put it at the end of `mod tests`, and run it alone with a nextest filter that matches only its name:

```
cd core && cargo nextest run -p ployz-verify -E 'test(=upgrade_attempt::tests::scratch)' --no-capture
```

It adds to the 26 tests that the full run counts. The snippet below prints 32492 states, then `BUSY_ONLY_WHILE_LIVE` and `RECEIPT_FINAL` breaking and `NO_MUTATION_BESIDE_A_LIVE_WORKER` holding, as the guard table says for `settle_reuses_snapshot`. Its `breaks` then prints an 8-step story that ends in daemon start's `clear_active`.

```rust
    #[test]
    fn scratch() {
        let model = as_is_without(Broken { settle_reuses_snapshot: true, ..Broken::default() });
        let checker = check(model);
        println!("{} states", checker.unique_state_count());
        for name in [BUSY_ONLY_WHILE_LIVE, NO_MUTATION_BESIDE_A_LIVE_WORKER, RECEIPT_FINAL] {
            let broke = checker.discovery(name).is_some();
            println!("{name}: {}", if broke { "breaks" } else { "holds" });
        }
        // A COVERAGE row's name is the name of its `sometimes` property.
        breaks(as_is(), "daemon start's settle removes the marker a stopped writer left");
    }
```

## The fix

The fix is a design for a later PR. No product code has it yet.

```text
try_mutation
  take the installation lock shared          Busy if another process holds it
  .upgrade-active exists?                    no: admit, reading nothing more (as today)
    read upgrade-attempt.json                Busy unless it is terminal; no receipt is Busy
```

In the model that is `marker && !receipt_terminal()`. A marker with no receipt still refuses, as `try_mutation` does today and `reconcile_for_install` does (`installer/upgrade.rs:457-462`). Two ployzd tests pin that refusal: Forget gets Conflict (`machine_api/local_tests.rs:145`), and a Build is refused (`build_tests.rs:548-549`). `the_fix_refuses_a_marker_with_no_receipt` pins it in the model. Dropping the refusal breaks no `always` property: only the `COVERAGE` row "try_mutation refuses on .upgrade-active with no receipt" goes unreached. So that test and `the_fix_answers_from_the_receipt`, which expects every row reached, are what catch it (R12).

The writes stay as they are: `request_locked` and the worker still write and clear `.upgrade-active`.

| Part | What it keeps | `Fix` field | Test, and the property that breaks without it |
|---|---|---|---|
| The receipt read beside the marker | A finished attempt's stale marker no longer refuses | `ignores_receipt` | `the_fix_needs_the_receipt`, `BUSY_ONLY_WHILE_LIVE` |
| The marker gate on that read | Admission reads nothing new while no marker exists. The code as it is admits on Accepted with no marker, which a daemon killed between `installer/upgrade.rs:292` and `:293` leaves, and so does the fix | `skips_marker_gate` | `the_fix_reads_the_receipt_only_beside_the_marker`, `NO_NEW_REFUSAL` ("try_mutation answers Busy only while a process holds the installation lock or .upgrade-active exists") |
| `.upgrade-active` still written | The handoff between the request dropping the lock and the worker taking it, for the fix's own admission and for a release before the fix | `writes_no_marker` | `the_fix_still_writes_the_marker`, `NO_MUTATION_BESIDE_A_LIVE_WORKER` |

A receipt-only shape, which reads the receipt on every `try_mutation`, was rejected:
- It reads and decodes JSON on every admission, including the hot callers above: Build admission, image ingest, a Deploy's container step, copy cuts and the plugin.
- A receipt it cannot decode would refuse every mutation on the Machine.
- It refuses Accepted with no marker, where the code as it is admits. `the_fix_reads_the_receipt_only_beside_the_marker` is that shape's counterexample.

What the fix keeps, and what the later PR must decide:
- **The dead-attempt window.** A receipt that is not terminal, beside the marker and a worker that stopped or never started, still refuses until a reader writes Interrupted, as on the code as it is (`the_fix_keeps_the_dead_attempt_window`). A worker killed mid-install leaves that state. So does a daemon killed between `installer/upgrade.rs:293` and `:295`, and a terminal write that fails at `:415`, which the model leaves out.
- **Older readers.** A release before the fix still refuses on the marker a stopped writer left, until a settling reader clears it (`the_fix_leaves_older_readers_their_window`). The model offers the older reader at every state, as the reader the Stable promise keeps. It does not show which mix of releases on one Machine produces it.
- **Read and decode failures.** With the marker present, a receipt that cannot be read or decoded must refuse, as `try_mutation` does on marker metadata errors today (`mutation.rs:64-67`). The model has no such error.
- **A marker naming another attempt.** Refuse, as today, because the receipt cannot say the marker's attempt ended. `request_locked` writes a new attempt's receipt only after `active` found no marker (`installer/upgrade.rs:252`, `:292`). `clear_active` leaves a marker naming another id in place (`mutation.rs:117`). So that state is permanent today: no reader clears it, and every new request refuses at `installer/upgrade.rs:252`. The fix PR may want an operator path out. The model has one attempt, so it has no such state.
- **A persistent Io.** With the fix, admission reads the terminal receipt beside the marker and admits, so mutations no longer refuse. But every settling caller still runs its own `clear_active`, and each still fails with the Io: Inspect's attempt read (the `Err` arm of `latest` in `LocalMachine::inspect`), Leave (`latest` in `LocalMachine::depart`), a new upgrade (`installer/upgrade.rs:246`, `:478`), the poll (`:324`), and daemon start, which exits before it serves (in `Daemon::start`).
- **Layering.** The fix makes `MutationGate` (`mutation.rs`) decode the installer's `StoredAttempt` (`installer/upgrade.rs`). That is a layering choice for the PR that ships it.
- **Asking systemd.** A shape that asked systemd for the worker's state at admission could end the dead-attempt window. That leans on systemd as bet 9 asks ("systemd for lifecycle", `core/DESIGN.md:312`), so it crosses none of the bet's red flags. Its cost is a `systemctl` spawn on every admission, on the hot path.

## Read a counterexample

A failure prints the test name, the property, the model's flags, and a numbered story cut at the first state in BFS order that breaks the property, so the last row is the broken state. For a `sometimes`, the story is cut at the first state that reaches it. `breaks` keeps that first path with a single-thread visitor and stops at the first discovery. `breaks_where` keeps the first path that also passes a filter on the path, and explores the whole model.

```
 5. Daemon: the daemon process is killed while request_locked holds the lock, after the Failed{Launching} write and before clear_active (:297-298); its locks are released, and systemd starts it again (Restart=always, RestartSec=2, `machine_daemon_service_unit` in installer/host.rs)
    receipt: Failed | marker: names it | lock: free | daemon: Down | request: Done | worker: Absent | reader: none | install: none
```

Each row is one step, named for who takes it: Daemon, Worker, Reader, Install, Daemon RPC, Volume plugin or Older release. The line under it is the state after the step:
- `receipt` is the outcome `upgrade-attempt.json` holds.
- `marker` says whether `.upgrade-active` names the attempt.
- `lock` is who holds the installation lock exclusively: `Reader` for a reader the daemon hosts, `Install` for `ployzd install`, `Readiness` for a resend's `record_services_down`.
- `daemon` is Serving, Down or Starting.
- `request` and `worker` are where the acceptance task and the worker are.
- `reader` is the settling reader the daemon hosts and its next step, and `install` is `ployzd install`'s next step.

A row that skips a guard says "(under Broken)" when a flag is set.

A test that fails inside `assert_properties` (`the_fix_answers_from_the_receipt`) reports only the first property it finds broken, and prints the raw actions instead of the rows. To see the rows, call `breaks` with that model and property in a scratch test.

## Real bug or model error

A counterexample is a **lead**, not a verdict. Before calling it a bug, confirm each step of the story against the line it cites. Each `Action` and `Branch` variant's doc comment names its lines, and `reads_as` prints the statement each step copies.

- If a step does something the code cannot, fix the model and say so. The usual suspects:
  - `actions`, which decides what is offered in each state, including what the daemon's state allows;
  - `UpgradeAttempt::step`, for the request's and the worker's steps and the kills;
  - `start`, `reader_step` and `reconcile_locked`, for the readers;
  - `admission`, for `try_mutation`.
- If every step matches the code, it is a finding. Keep the property and the model as they are, since weakening either to go green hides the bug.

`next_state` panics if any step other than a kill or a `clear_active` Io leaves the lock free beside a finished attempt's marker. A panic there is a model error.

## A break that stays green

Guards overlap, so removing one can leave every `always` property holding. Before calling a guard dead, rerun with a neighbouring flag set too.

- `settle`'s `worker_state` (`:330`) is backed by `reconcile_locked`'s (`:481`), which runs under the lock. With `settle_skips_worker_state` alone, `INTERRUPTED_ONLY_STOPPED` and `RECEIPT_FINAL` still hold. Only its own `COVERAGE` row, "settle returns a running worker's receipt as it stands", goes unreached. `settle_relies_on_the_worker_check_under_the_lock` pins both halves.
- On the code as it is, `BUSY_ONLY_WHILE_LIVE` already breaks through the finding. A flag that removes a guard adds nothing to that property, so each guard test names another property.

## Keep the model in step

When a change alters any of these, change the model in the same PR:
- how the attempt writes its receipt or marker;
- how `try_mutation` decides;
- which process runs what, or how long it holds the lock;
- how a settling reader repairs.

Examples:
- a reordered write, such as `clear_active` before the terminal write;
- a new reader of the marker or the receipt;
- a new caller of `settle`;
- a timer that settles;
- a daemon start that serves before it reconciles, or that retries a lost lock.

1. Update the function that copies the product function you changed, and the `reads_as` arm that prints it:
   - `request_locked`: the `Accept`, `Mark`, `Launch`, `LaunchFails`, `WriteLaunchFailure` and `ClearAfterLaunchFailure` arms of `step`, and the `Request` states.
   - `work`: `WorkerLocks`, `WorkerRefuses`, `WorkerFinishes`, `WorkerClears` and `WorkerDies`.
   - The daemon process and its start: `DaemonDies`, the `Daemon` states, `start_lost`, and what `actions` offers in each.
   - `clear_active`: `UpgradeAttempt::clear` and `ClearFails`.
   - `try_mutation`: `admission`, and the `Asker` that `actions` offers.
   - `settle`: `start`, `reader_step` and `settle_busy`.
   - `settle_upgrade` and `record_services_down`: `readiness_step`, `NoneFailed` and the `readiness` slot.
   - `reconcile_locked` and its callers' decisions: `UpgradeAttempt::reconcile_locked` and the `Decide` arm.
   - `install_at`: the `install` slot, `InstallStep` and `InstallDies`.
   - `depart`: `settled` and the `Depart` arms.
2. If the change adds a guard, add a `Broken` flag that removes it, and a test naming the property it keeps.
3. If the change ships the fix, model it as the code writes it and make it the default. Then turn the finding tests into a `Broken` flag that restores the old admission, and keep the tests, since their printed paths are the record of what the fix keeps out.
4. If the change adds a branch, add a `COVERAGE` row whose predicate requires the branch it names (`took`), and, for a clear, the caller that removed the marker (`cleared`). Add the pair to `each_clearing_row_is_its_callers`.
5. Move the header's `sync:` forward only after you confirmed each covered function still reads as the model says.

## Bounds and blind spots

The bounds:
- **One attempt and one worker.** The receipt and the marker always name it. A new request that goes on only sets `next_attempt_marked`, which the readiness record reads.
- **One settling reader the daemon hosts at a time**, beside `ployzd install`, the request task and the worker, with any number of readers over a path. A second daemon reader would add no step the model lacks:
  - Every reader takes the lock only through `try_installation`, so one holds it. The other's `settle` returns without clearing (`:325`, `:335`), which the model reaches against install and the worker.
  - The holder can clear or return Io, which the model reaches for every caller.
  - A daemon reader cannot die alone, since the daemon's kill ends all of them.
  - Codex's round 1c review of PR #3845 lifted this bound in a scratch copy, with two daemon reader slots beside `ployzd install`. The code as it is broke only `BUSY_ONLY_WHILE_LIVE`, at 155553 states, and the fix broke nothing and reached all 30 rows, at 184020 states. That copy kept `State::last`, which later rounds removed.
- **Any number of `try_mutation` calls.**
- **No second attempt's processes.** A new request that passes `:247` and `:252` writes its Accepted receipt and marker (`next_attempt_marked`) and the model follows it no further (`NewRequestGoesOn`).
- **A unit starts only at a step that holds the lock.**
  - The steps are `Launch`, `LaunchFails { started: true }` (the 20 s timeout, `:23`, `:569-576`) and `DaemonDies { started: true }` (the daemon killed during `launch_worker`).
  - `launch_worker` runs `systemd-run` for a transient `Type=exec` unit, without `--no-block` and with `kill_on_drop` (`:520-588`). A `systemd-run` that timed out or was killed may already have asked systemd to start the unit, which can then start later under no lock. A later start is out of the model.
  - Such a worker would find the receipt terminal and hold the lock until it returns `NotActive` (`:371-376`), as `daemon_start_loses_the_lock_to_a_late_worker` shows. But it could also start beside a reader inside `reconcile_locked`.
  - With both `started: true` actions removed, `the_worker_refuses_a_finished_attempt`, `daemon_start_loses_the_lock_to_a_late_worker` and the NotActive `COVERAGE` row lose their witness.

The other processes can step between any two reads, not only at an await. Each read in the model:
- **`try_mutation`'s two reads.** It holds the lock shared, and every write needs it exclusively, so they are one step.
- **`settle`'s caller's receipt read** (`latest`, `:123`; `replay`, `:105`). It runs without the lock and is its own step (`Start`). `settle` returns that read when it does not take the lock (`At::*::seen`).
- **`settle`'s `worker_state`** (`:330`). It runs without the lock and is its own step (`QueryWorker`). The worker and the request can step between it and `try_installation` (`:333`), and `settle_relies_on_the_worker_check_under_the_lock` shows a unit starting there.
- **`try_installation`, the re-read and `reconcile_locked`** (`:333-339`). These are one step. The lock keeps every writer out, and the model starts a unit only under the lock (above).
- **`reconcile_locked`'s reads and its Interrupted write.** These are one step, followed by a separate `clear_active` step. A waiting unit can die between `worker_state` and the return, and `reconcile_locked` then returns without a write, as it would have anyway.
- **The worker's lock and receipt read** (`:371-373`). These are one step, and its NotActive return (`:375`) is another.
- **`depart`'s check and its `try_mutation`** (in `LocalMachine::depart`). These are separate steps, and the check reads `settle`'s return, not the receipt again.
- **A new request's `replay`** (`installer/upgrade.rs:105-109`). It returns None for another id whatever the receipt holds, so the model starts at its `try_installation`.

An RPC cancelled while the daemon lives drops its future at an await. In `settle` those are `worker_state` (`:330`) and `reconcile_locked` (`:339`), whose only await is its own `worker_state` (`:481`). So a dropped `settle` stops before any write, like a reader that never takes its next step, and the model has no separate action for it. The request task is spawned (`:213-215`), so a cancelled request RPC does not stop it (`cancelled-launch`, `installer/upgrade/tests.rs:247-269`).

Out of scope:
- a second attempt, and the same-id request path (`:246-252`);
- the in-process admission lock that `finish_mutation` takes before `try_mutation` (`admission_lock` in `finish_mutation`, `machine/local_machine.rs`);
- `request_locked`'s already-installed path (`:281-293`) and release resolution;
- Io from the receipt writes (`installer/upgrade.rs:292`, `:387`, `:415`, `:492`) and from `mark_active` (`:293`). A terminal write that fails at `:415` leaves Running and the marker: the dead-attempt state;
- receipt read or decode errors, and `worker_state` errors (`WorkerEvidence`), which `inspection-unknown` pins (a case of `run_contract_case` in `installer/upgrade/tests.rs`);
- probes that do not hold the shared lock, and `lock_installation` waiting on shared holders;
- a reader's `try_installation` failing with Io;
- a reboot, which stops every process at once;
- systemd's restart limits on the daemon unit;
- how long any step takes, and how often Inspect is called. The model has no clock.

A green model says nothing about them. Cover the code ones with:

```
cd core && cargo nextest run -p ployzd mutation::tests installer::upgrade::tests
```

## Coverage

Each model step is a copy of code at the sync commit. Reread these when a diff touches them:

- `core/crates/ployzd-core/src/installer/upgrade.rs`: `request`, `request_locked`, `replay`, `latest`, `settle`, `work`, `reconcile`, `reconcile_for_install`, `reconcile_locked`, `launch_worker` and `worker_state`.
- `core/crates/ployzd-volplugin/src/mutation.rs`: `try_mutation`, `try_installation`, `lock_installation`, `active`, `mark_active` and `clear_active`.
- `core/crates/ployzd-core/src/machine/local_machine.rs`: `inspect` and `update_machine`'s policy path.
- `core/crates/ployzd-core/src/machine/local_machine/turns.rs`: `admit_installation`, `finish_mutation`, `finish_shared`, `finish_installed` and `try_exclusive_installation`.
- `core/crates/ployzd-core/src/machine/local_machine/departure.rs`: `depart`.
- `core/crates/ployzd-core/src/machine/local_machine/upgrade.rs`: `request_machine_upgrade` and `settle_upgrade`.
- `core/crates/ployzd-core/src/installer/upgrade.rs`'s `record_services_down`, and `start_refused` in `core/crates/ployzd-core/src/docker/refused.rs`.
- `core/crates/ployzd-api/src/daemon.rs`: the start-up `reconcile`, and serving after it.
- `core/crates/ployzd-core/src/installer/mod.rs`: `install_at`.
- `core/crates/ployzd-core/src/installer/host.rs`: `ployz.service`'s `Restart=always` and `RestartSec=2`, and the volume plugin's own unit.
- `core/crates/ployzd-volplugin/src/volume_plugin/storage.rs`: `creation_gate`.
- `core/crates/ployz-core/src/rpc/upgrade.rs`: `MachineUpgradeOutcome::is_terminal`, which the model calls on one outcome per variant.
- `core/crates/ployzd-volplugin/src/volume_plugin/trash.rs`: `release_when_empty`, which takes `creation_gate` (7b7d218bf2).

Every function in the list above was reread at the header's `sync:` commit, and every line cited in `ployzd-core`, `ployzd-volplugin`, `ployzd-api`, `ployz-core`, `core/DESIGN.md` and `ployz-verify` points at it. The Inspect senders, the CLI poll (`poll_upgrade`, `run_one`, `run_all`) and `PARTIAL_EXIT` were rechecked too. The header's `removed:` lists the Cloud and SDK code this skill cites that main deleted (3902661091, b045754529): Cloud's resend while it watches an attempt, its policy-change retries, and a GitHub build's Inspect. Their text stays for the bring-back. `work` now also checks the data directory, the requested release and the installed release after its terminal check and before Running (d7a2bbd453, 47416c0b8d); an error there returns like a kill before Running, which the model's `WorkerDies` covers. `request_locked` now reads the installed release before the receipt (d7a2bbd453), and `launch_worker` falls back to the installed daemon (d66ab92e6a); neither writes the receipt or the marker. Code in the list above that changed after it has not been rechecked.
