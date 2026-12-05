---
name: verify-baton-mesh
description: Model-check a stateful Service's Baton across three Servers (a move from A to B with its pass, Mirror pull, take, land, start and In, a failed health check going back, Deploy again or Discard and Deploy after a dead run, a second runner beside the first, late and resent requests, a Server away and back, and a Data Loss Confirmation past it) with the Stateright model in core/crates/ployz-verify/src/baton_mesh.rs. Use when a change touches begin_pass, end_pass, take or admit_start in core/crates/ployz-decide/src/baton.rs, receipts, Confirmations or skipped holders in core/crates/ployz-core/src/domain/baton.rs, or the order a Deploy's executor follows to hand a stateful Service from one Server to another.
---

# Verify the Baton across Servers

The model in `core/crates/ployz-verify/src/baton_mesh.rs` explores one Service birth's Baton on Servers A, B and C. Each Server decides alone with the real `ployz_decide::baton` decisions. The runs follow the hand-over order the module doc spells out, re-reading every record before each step. They take a number they don't own by passing it to themselves, adopt a copy already running at their target, never go back once the new copy was In, and fall back to the old copy when the target's slot already became a Volume. Writes are bits of a Volume's data, and a write to an In copy is a client's acknowledged write.

Four scenarios check four slices, which share no state:

- `Move`: R1 moves to B and may die at any step or leave one request to land late. Afterwards R2 runs Deploy again, which first brings home a Baton the dead run passed on unless its copy was In, or Discard and Deploy. Any run hands on a stopped copy's number and passes back a started one, naming the point A's pass named. Writes happen, and a health check fails before In.
- `TwoRunners`: R1 moves to B, and a second runner moves to C beside it. Either run may leave one request to land late.
- `Away`: A or B goes away and comes back with its copy still running. A person's Confirmation goes past it. R3 takes on the Confirmation's target, lands, starts and later Deploys again, and the Confirmation is replayed at C.
- `LateGenesis`: the first Deploy's genesis take and start land after the move.

The properties, in one sentence each:

- M1: each number is Held on at most one Server per branch.
- M2: two copies run only on two branches a Confirmation made, and the newer holder names the other.
- M3: a number's first start holds every write before the previous stop, unless a signed version or a Confirmation names its data.
- M4: no start loses a client's acknowledged write, short of a Confirmation.
- M5: with every Server answering, the runs end with one copy running.

Each scenario's `sometimes` is reached. In `Move`, a move lands on B and goes In, and a failed health check ends back on A. In `TwoRunners`, the second runner moves to C. In `Away`, two copies run on two branches. In `LateGenesis`, the late genesis is refused.

## Run it

```
cd core && cargo test -p ployz-verify baton_mesh -- --nocapture
```

Green means every scenario keeps M1 to M5 (`Move` about 7,700 states, `TwoRunners` about 2,200, `Away` about 730, `LateGenesis` 24) and reaches its `sometimes`, and each mutation test breaks its property:

- `a_take_needs_a_receipt_naming_its_server` (M1, `TwoRunners`): C takes with a receipt for B.
- `a_number_has_one_successor` (M1, `TwoRunners`): a second pass of a passed number names a second successor.
- `a_confirmation_binds_its_target` (M1, `Away`): a Confirmation for A or B is taken at C.
- `nothing_goes_back_once_in` (M4, `Move`): the run goes back after the new copy was In, and the Server takes the pass.
- `a_server_passes_nothing_back_once_in` (M4, `Move`): the Server takes a back pass from a copy that went In, as a dead run's late go-back after Deploy again set it In.
- `every_pass_carries_the_skipped_holders` (M2, `Away`): a pass drops the Servers the Confirmation went past.
- `no_genesis_where_the_service_was_held` (M2, `LateGenesis`): a genesis take is admitted on a Server whose Volume a record names.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against `ployz_decide::baton` and the hand-over order in the module doc. A step no runner or Server can take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

`MAX_PASSES` 8, `MAX_WRITES` 2, one late request, one Confirmation. A pass is one step, because "all stopped" is a local fact that `verify-baton-local` checks. Out of scope: a second Store (another Service birth has its own record), Retire, more than one pull into each slot, and stops that never end.
