---
name: verify-machine-order
description: Model-check the claims work takes on one Machine (the switch, the create slots, each Service's claim, the access gate, the stop slots) and what they order, a create of one Service, rotation writes, stops and a removal of copies, a key change and work that runs alone, with the Stateright model in core/crates/ployz-verify/src/machine_order.rs, which calls ployz_decide::order. Use when a change touches core/crates/ployz-decide/src/order.rs (Work, Claim, admit, commit), core/crates/ployzd/src/machine/local_machine/turns.rs (claim, claim_all, finish_create, finish_service, finish_mutation, finish_keys, finish_installed, service_turn, stop_turn, withdrawal_claim, exclusive_turn) or order.rs (Claims), rotation.rs write or start_routed, create_and_start, converge_now, stop_checked, Leaving or Fence in container.rs, switch.rs finish_key_change, retire, replaced, rotation_turn, slot_taken or create_and_record in docker/lifecycle.rs, or put_created or set_rotation_from in docker/spec_store.rs.
---

# Verify the Machine's claim order

The model in `core/crates/ployz-verify/src/machine_order.rs` explores every interleaving of seven actors on one Machine, one step at a time:

- **Create A** takes a create slot, checks its caller, runs Docker's create (the slow step), then `put_created` writes A1's spec and records that A1 replaces A0 in the same transaction, only if A0 is In or Held then. It takes A's claim and the gate for the start, checks again, starts A1, and later writes A1 In.
- **Retire A0** writes A0 Out, then removes it under `service_turn`, dropping A0's anonymous volumes only when the record names a running In or Held A1.
- **In-write B** writes B's new copy In under `finish_service`, with the compare-and-set.
- **Stop B1** and **Stop B2** withdraw their copy outside any claim, then take `stop_turn` (B's claim and the gate, both shared), re-read the rotation and stop.
- **Keys** takes the switch, every create slot and the gate exclusive, and removes the caller of the five actors above.
- **Alone** runs `finish_mutation`'s work.

Every claim list comes from `Work::admit` and `Work::commit`, and every rotation decision from `CopyRotation::edge`. The lock tables, the effects and the access checks are hand copies of the code the module doc names, so they drift unless you keep them in step. The `RwLock`s are checked twice: any free side may be taken, and a waiting writer keeps new readers out, as tokio's lock does.

The properties:

- **No deadlock.** No state leaves work unfinished with every actor waiting.
- **No queue behind another Service's create.** B's In-write never waits on a claim Create A holds in Docker's create. This is the bug the claims fixed: a rotation write missed its 10 s deadline behind other Services' creates.
- **Key removal holds.** Once the key change returns, no Docker create, spec write, start, rotation write, stop or removal runs for the removed caller.
- **The replacement record is true.** It is written only while A0 is In or Held, and A0's volumes go only while A1 runs In or Held.
- **The rotation turn holds.** A write, stop or removal acts on the rotation it read under its turn, and no In-write lands between a stop's check and its Docker stop.

Each interesting interleaving is a `sometimes`: B's In-write landing during Docker's create, the key change and work that runs alone waiting out the create, a start refused after the key change, a record written and one skipped because A0 went Out first, volumes dropped and kept, a stop refused because an In-write beat it, and two stops of B overlapping.

## Run it

```
cd core && cargo test -p ployz-verify machine_order -- --nocapture
```

About 3 s warm. The shipped model has about 574,000 states with any free side taken, and about 339,000 with the fair locks. CI runs it in the workspace nextest.

Green means all six tests pass:

- `each_piece_of_work_waits_only_on_the_work_it_touches` checks the code as it ships, both lock modes, every property and every `sometimes`.
- Five tests each take one guard away and expect its counterexample:
  - `the_machine_wide_turn_queues_an_in_write_behind_another_service_s_create`: `Broken::OneTurn`, the Machine-wide turn this design replaced. B's In-write waits on the create slots.
  - `a_key_change_waits_out_the_create_under_way`: `Broken::KeysWithoutCreates`. The key change passes a create already admitted, which runs Docker's create for the removed caller.
  - `every_claim_is_taken_in_order`: `Broken::KeysGateFirst`. The key change holds the gate and waits for the create slots, which work that runs alone holds while it waits for the gate.
  - `the_replacement_is_recorded_in_the_spec_s_own_write`: `Broken::RecordReadBeforeCreate`, where A0's rotation is read before Docker's create. A0 goes Out during the create and the record is still written.
  - `a_rotation_turn_needs_its_service_s_claim`: `Broken::NoServiceTurn` drops B's claim and the compare-and-set. B1's stop checks Pending, the In-write lands, and the stop stops a copy that is In.

## Real bug or model error

Each row of a counterexample is one actor's step in the code's words, then the lock tables, the rotations, A1's and B1's runs, the replacement record, whether the caller is trusted, and each actor's step index. Check each step against the function it names. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Keep the model in step

1. A new kind of work, or a new claim, belongs in `ployz_decide::order`. The model picks it up through `Work::admit` and `Work::commit`. Add an actor only when it orders something the others don't.
2. A new guard gets a `Broken` switch that removes it, and a test that expects its counterexample.
3. Change a property's text only when the design changed, and say why in the PR.

## Bounds and blind spots

Bounds: two Services, four copies, one create, one key change, and one piece of work that runs alone. A0 starts In or Held.

Out of scope: the replicated reads and peer round trips of a `LastIn` Out-write; a listing's adoption, which the compare-and-set refuses; the installation guard and `close_when_idle`; the switch a Volume step holds across a create; a crash; `Fence::withdraw` (`Work::Withdraw`), which only a Volume holder's cut takes; and keys that change by replication, not through `finish_keys`.

`Leaving::withdraw` reads the rotation and marks the copy withdrawn under no claim and with no access check. A caller removed meanwhile can withdraw a copy until its turn refuses it, and the withdrawal ends when the stop returns. A removal that read A1 unwithdrawn can drop A0's volumes just as A1's stop withdraws it. A1's Docker stop still waits for the removal, so the outcome matches the removal running first.
