---
name: verify-baton-mesh
description: Model-check a stateful Service's Baton across three Servers (a move from A to B with its pass, Mirror pull, take, land, start and In, a failed health check going back, Deploy again or Discard and Deploy after a dead run, a second runner beside the first, late and resent requests, a Server away and back or rebooted, its boot pass and the peer check before its supervisor restarts, a Data Loss Confirmation past it from a Mirror's stamped Baton or a Start anyway, where the Store plans the next Deploy, and Retire of the Server it skipped) with the Stateright model in core/crates/ployz-verify/src/baton_mesh.rs. Use when a change touches begin_pass, end_pass, take or admit_start in core/crates/ployz-decide/src/baton.rs, receipts, Confirmations or skipped holders in core/crates/ployz-model/src/baton.rs, or the order a Deploy's executor follows to hand a stateful Service from one Server to another.
covers:
  - core/crates/ployz-decide/src/baton.rs
  - core/crates/ployz-model/src/baton.rs
sync:
---

# Verify the Baton across Servers

The model in `core/crates/ployz-verify/src/baton_mesh.rs` explores one Service birth's Baton on Servers A, B and C. Each Server decides alone with the real `ployz_decide::baton` decisions. The runs follow the hand-over order the module doc spells out, re-reading every record before each step. They take a number they don't own by passing it to themselves, adopt a copy already running at their target, never go back once the new copy was In, and fall back to the old copy when the target's slot already became a Volume. Writes are bits of a Volume's data, and a write to an In copy is a client's acknowledged write.

Four scenarios check four slices, which share no state:

- `Move`: R1 moves to B and may die at any step or leave one request to land late. Afterwards R2 runs Deploy again, which first brings home a Baton the dead run passed on unless its copy was In, or Discard and Deploy. Any run hands on a stopped copy's number and passes back a started one, naming the point A's pass named. Writes happen, and a health check fails before In.
- `TwoRunners`: R1 moves to B, and a second runner moves to C beside it. Either run may leave one request to land late.
- `Away`: A or B goes away and comes back with its copy still running. A person's Confirmation goes past it while no answering Server holds the Baton. Past A, it targets B or C and reads the number from the target's slot stamp, which the last Pull set from A's record and which may be older than A's real number. While R1's move from A to another Server still runs, it also names that Server as `handing_to`. Past B, it targets A and reads the number from A's pass to B. R3 takes on the target, lands, starts and later Deploys again, and the Confirmation is replayed at the third Server. A Server a branch holder lists as skipped, or one reached from it along Passed successors on another branch, can be retired, and a Server's supervisor restarts a copy its Held record names. A Server away may instead reboot: its copy stops, its boot pass sets it Out when another copy takes traffic, and its supervisor restarts only after that pass, and only while no answering branch holder lists it as skipped (`held_back` once one does). The Store records where each Confirmation started the Service, and R3's starts after the take go where the Store plans them.
- `LateGenesis`: the first Deploy's genesis take and start land after the move.

The properties, in one sentence each:

- M1: each number is Held on at most one Server per branch.
- M2: two copies run only on two branches a Confirmation made, and the newer holder names the other.
- M3: a number's first start holds every write before the previous stop, unless a signed version or a Confirmation names its data.
- M4: no start loses a client's acknowledged write, short of a Confirmation.
- M5: with every Server answering, the runs end with one copy running.
- M6: no other Service's Container makes the first start on Volumes a move or a Confirmation brought.
- M7: a Server a Confirmation skipped runs no copy once Retire reached it.
- M8: a Server back from a reboot that reaches a holder listing it as skipped never runs its copy.
- M9: a Server back from a reboot never restarts a copy that takes traffic beside another branch's copy that took traffic at its boot pass, or whose holder answered.
- M10: a Deploy after a Confirmation never starts the Service on a Server the Confirmation went past.

Each scenario's `sometimes` is reached. In `Move`, a move lands on B and goes In, and a failed health check ends back on A. In `TwoRunners`, the second runner moves to C. In `Away`, two copies run on two branches, and a returning skipped Server is retired while the new branch runs. In `LateGenesis`, the late genesis is refused.

## Run it

```
cd core && cargo test -p ployz-verify baton_mesh -- --nocapture
```

Run it with `--release` for speed. Green means every scenario keeps M1 to M10 (`Move` about 8,600 states, `TwoRunners` about 4,800, `Away` about 6,350, `LateGenesis` 96) and reaches its `sometimes`, and each mutation test breaks its property:

- `a_take_needs_a_receipt_naming_its_server` (M1, `TwoRunners`): C takes with a receipt for B.
- `a_number_has_one_successor` (M1, `TwoRunners`): a second pass of a passed number names a second successor.
- `a_confirmation_binds_its_target` (M1, `Away`): a Confirmation for A or B is taken at C.
- `nothing_goes_back_once_in` (M4, `Move`): the run goes back after the new copy was In, and the Server takes the pass.
- `a_server_passes_nothing_back_once_in` (M4, `Move`): the Server takes a back pass from a copy that went In, as a dead run's late go-back after Deploy again set it In.
- `every_pass_carries_the_skipped_holders` (M2, `Away`): a pass drops the Servers the Confirmation went past.
- `no_genesis_where_the_service_was_held` (M2, `LateGenesis`): a genesis take is admitted on a Server whose Volume a record names.
- `no_genesis_on_data_that_arrived_outside_a_hand_over` (M2, `LateGenesis`): a genesis take is admitted on a Volume an old move promoted.
- `a_moved_baton_starts_only_its_own_service` (M6, `Move`): another Service's Container starts first on moved Volumes.
- `a_confirmation_starts_only_its_own_service` (M6, `Away`): a Confirmation's take names no Service.
- `retire_keeps_a_returning_skipped_server_down` (M7, `Away`): Retire only stops the copy and leaves the record Held.
- `a_confirmation_begins_its_own_branch_past_a_stale_mirror_number` (M1, `Away`): the take stays on the old line, found on a path where the stamp's number is below A's held number.
- `a_confirmation_names_where_a_running_move_was_handing_the_copy` (M2, `Away`): the Confirmation leaves out `handing_to`, so R1's move finishes on the old line at B and nothing names B.
- `a_rebooted_server_restarts_only_after_its_boot_pass` (M9, `Away`): the supervisor restarts before the boot pass, so the old copy goes In beside the new branch's.
- `a_rebooted_server_keeps_its_copy_stopped_when_a_holder_lists_it` (M8, `Away`): the supervisor ignores a holder's answer that lists it as skipped.
- `a_deploy_after_start_anyway_starts_the_service_where_it_was_taken_back` (M10, `Away`): the Store doesn't record a Start anyway, so the next Deploy plans the Service on the silent Server again and starts it there once it returns.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against `ployz_decide::baton` and the hand-over order in the module doc. A step no runner or Server can take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

M9 has a residual the model found and the property's wording admits: when the newer copy goes In after a rebooted Server's boot pass and no peer answers its ask, the old copy restarts In beside it.


`MAX_PASSES` 8, `MAX_WRITES` 2, one late request, one Confirmation, one Server away. A pass is one step, because "all stopped" is a local fact that `verify-baton-local` checks. The Store always knows R1's move is running, so no path needs the Retire offer that follows Passed successors. Out of scope: a second Store (another Service birth has its own record), the stamp's MAC (a unit test in ployzd), more than one pull into each slot, stops that never end, and a Restore of a root this Server's own departure parked, which `departed_here` promotes without `ployz:arrived` so genesis starts it.
