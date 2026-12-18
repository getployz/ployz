---
name: verify-baton-local
description: Model-check one Server's Baton for a stateful Service (the start gate, a pass to itself or to another Server, the bounded stop, the point a pass fixes, the supervisor, the daemon-start reconcile, Docker's restart policy for governed Containers) against Docker's own starts, a crash or reboot between any two steps, and a stale run, with the Stateright model in core/crates/ployz-verify/src/baton_local.rs. Use when a change touches core/crates/ployz-decide/src/baton.rs (admit_start, begin_pass, end_pass, kept_point, point_written_before_start, leaving, fixes_point, strays, docker_restarts), the Baton record in core/crates/ployz-model/src/baton.rs, or the daemon code that starts, stops or restarts a Container mounting a governed Volume.
covers:
  - core/crates/ployz-decide/src/baton.rs
  - core/crates/ployz-model/src/baton.rs
sync:
---

# Verify one Server's Baton

The model in `core/crates/ployz-verify/src/baton_local.rs` explores one Server, one stateful Service and one governed Volume. Two runs, one of them stale, send any start or pass under any number. The gate and the pass call the real `ployz_decide::baton` decisions. Around them are Docker, which may stop, kill and (only with its restart policy on) restart a Container, the supervisor's restarts, writes to the Volume, a write after the crash while nothing runs (a reset's replay or metadata), a restore that re-creates C1 or C2 under a new ID (and starts it if it ran), on the same Volume, an extra one or another one, possibly after a peer took a newer line past this Server, with its adoption mark landing before or after the stray check and the daemon-start reconcile, its judge's ask of the peers answered or not, and the start check's judgment overlapping a reconcile's between its read and its write, and one crash or reboot that daemon start reconciles, its start of the named Container possibly refused by storage and retried by the supervisor once storage is back. The module doc lists every step and the order it copies.

The properties, in one sentence each:

- L1: at most one Container of the Service runs on the Volume.
- L2: Docker starts no Container that a Held record doesn't name first.
- L3: every write before a pass's stop is in the point the pass fixes. A write while nothing runs is exempt only until the next pass ends.
- L4: Passing always ends, even when a Container won't stop.
- L5: a stale run starts no copy another run owns.
- L6: a restore that brings back the copy the Held record names never has it stopped as a stray or once the record names it.
- L7: a record names a restored copy only in place of the Container it named before the restore.
- L8: a restored copy keeps running only on exactly the Volumes its record holds.
- L9: a restored copy keeps running only while no peer says a newer line went past this Server.

Each `sometimes` is reached. A pass to itself ends Held with its point, a pass to B ends Passed with a receipt, and a resent pass is answered from disk. A stale run's start is refused, and so is a pass to B after a start under its number. The supervisor's restart of an unnamed Container is refused, while it does restart the named one. Daemon start finishes a Passing. On data written while nothing ran, the run that holds the number passes again before it starts. A restored copy of the named Container runs, named, one a peer says a newer line went past is held back, one no peer answered for keeps running, named, one on other Volumes than its record's is stopped, and a restored copy the record didn't name is stopped.

## Run it

```
cd core && cargo test -p ployz-verify baton_local -- --nocapture
```

Green means the shipped model keeps L1 to L9 twice, once with C1 stopping (about 39,800,000 states) and once with C1 stuck (about 30,100,000), under an 8 GB cap, reaches every `sometimes`, and each mutation test breaks its property:

- `the_supervisor_restarts_only_the_named_container` (L2): the supervisor restarts whatever died, so the old copy starts after a pass to itself.
- `the_gate_names_the_container_before_docker_starts_it` (L2): the record names the Container after Docker starts it.
- `the_pass_fixes_its_point_after_the_list` (L3): the point is fixed before the list shows nothing running, so it misses a stopping Container's last writes.
- `a_pass_to_another_server_reuses_a_point_only_if_nothing_started` (L3): a pass to B reuses the last point after a start.
- `the_pass_bounds_its_stops` (L4, C1 stuck): the pass waits on a stop forever.
- `docker_starts_no_governed_container` (L2): Docker's restart policy stays on for a governed Container.
- `the_gate_starts_nothing_beside_a_running_container` (L1): the gate skips the check for a Container running beside.
- `the_gate_checks_the_run_that_owns_the_number` (L5): the gate admits any run's start under the held number.
- `a_pass_fixes_a_new_point_on_data_written_while_nothing_ran` (L3): a pass keeps the last point although the Volume was written since, so every later start is refused.
- `the_run_holding_the_number_starts_on_data_written_while_nothing_ran`: without the pass before its start, the run that holds the number is refused for good.
- `a_restore_carries_the_record_to_the_restored_copy` (L6): adoption moves the restored copy's other records but marks no restored copy, so the stray check stops the copy the record holds.
- `a_second_judgment_keeps_a_restored_copy_the_first_named` (L6): a judgment that finds the record changed since its read stops the copy though the change named it.
- `the_stray_check_adopts_a_restored_copy_before_it_judges` (L6): the stray check judges a restored copy before its adoption lands.
- `the_boot_reconcile_adopts_a_restored_copy_before_it_judges` (L6): daemon start judges a restored copy while another listing holds its slot mid-adoption.
- `a_restored_copy_asks_its_peers_before_it_keeps_running` (L9): a restored copy keeps running without the peer check a restart makes.
- `a_restored_copy_is_judged_before_its_start_check_lets_it_run` (L9): the stray check lets a marked copy run and leaves its judge to later.
- `a_restored_copy_is_judged_against_the_record_naming_the_copy_it_replaced` (L8): the judge looks for the record by the Volumes the copy mounts, so a copy on another Volume finds none and keeps running.
- `a_restored_copy_keeps_running_only_on_its_records_volumes` (L8): a restored copy keeps the record's standing on a wider set of Volumes.
- `a_restore_names_only_the_copy_the_record_named` (L7): the judge names the restored copy in place of whatever Service Container the record named.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against `ployz_decide::baton` and the order in the module doc. A step the daemon can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

`MAX_NUMBER` 3, `MAX_PASSES` 2, `MAX_STARTS` 2, `MAX_WRITES` 2, one crash or reboot. Out of scope: other Servers (`verify-baton-mesh` covers them), Shared Writes, a second Volume, Docker's real timing, and ZFS (a point is the count of writes it holds).
