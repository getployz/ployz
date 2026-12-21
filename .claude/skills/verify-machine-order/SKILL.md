---
name: verify-machine-order
description: Model-check the claims work takes on one Machine (switch, create lock, membership lock, each Service's claim, access gate, stop slots) and what they order (Service create, rotation writes, stops/removals, key change, exclusive work, Register/Forget) via core/crates/ployz-verify/src/machine_order.rs (ployz_decide::order). Use when a change touches core/crates/ployz-decide/src/order.rs (Work, Claim, admit, commit), core/crates/ployzd-core/src/machine/local_machine/turns.rs (claim, claim_all, finish_create, finish_service, finish_members, finish_mutation, finish_keys, finish_installed, service_turn, stop_turn, withdrawal_claim, exclusive_turn) or order.rs (Claims), rotation.rs write or start_routed, create_and_start, converge_now, stop_checked, Leaving or Fence in container.rs, switch.rs finish_key_change, retire, replaced, rotation_turn, checked_replaces or create_and_record in docker/lifecycle.rs, or put_created or set_rotation_from in docker/spec_store.rs.
covers:
  - core/crates/ployz-decide/src/order.rs: Work, Work::admit, Work::commit, Claim, Side
  - core/crates/ployz-model/src/domain/rotation.rs: CopyRotation, CopyRotation::edge
  - core/crates/ployzd-core/src/docker/lifecycle.rs: Lifecycle::create_admitted, Lifecycle::checked_replaces, Lifecycle::create_and_record, Lifecycle::replaced, Lifecycle::retire, Lifecycle::rotation_turn
  - core/crates/ployzd-core/src/docker/spec_store.rs: put_created, set_rotation_from, update_turn
  - core/crates/ployzd-core/src/machine/local_machine/call.rs: checked_under, scope_as_it_stands
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs
  - core/crates/ployzd-core/src/machine/local_machine/container.rs: create_and_start, converge_now, stop_out_of_rotation, stop_checked, leave_rotation, Leaving, Leaving::withdraw, Leaving::check
  - core/crates/ployzd-core/src/machine/local_machine/departure.rs: forget
  - core/crates/ployzd-core/src/machine/local_machine/join_approval.rs: refuse_removed
  - core/crates/ployzd-core/src/machine/local_machine/order.rs: Claims, Claims::service
  - core/crates/ployzd-core/src/machine/local_machine/register.rs: register
  - core/crates/ployzd-core/src/machine/local_machine/rotation.rs: write, start_routed
  - core/crates/ployzd-core/src/machine/local_machine/switch.rs: finish_key_change
  - core/crates/ployzd-core/src/machine/local_machine/turns.rs: claim, claim_all, commit_turn, finish_create, finish_service, finish_members, finish_mutation, finish_keys, finish_installed, service_turn, stop_turn, withdrawal_claim, exclusive_turn
  - core/crates/ployzd-core/src/machine/record_owner.rs
  - core/crates/ployzd-core/src/machine/store.rs: remove_members
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify the Machine's claim order

The model in `core/crates/ployz-verify/src/machine_order.rs` explores every interleaving of the actors on one Machine, one step at a time, in two configurations (below):

- **Create A** takes the create lock, checks its caller, is refused by `checked_replaces` when Docker no longer holds A0, runs Docker's create (the slow step), then `put_created` writes A1's spec and records that A1 replaces A0 in the same transaction, only if A0 is In or Held then. It takes A's claim and the gate for the start, checks again, starts A1, and later writes A1 In.
- **Retire A0** writes A0 Out, then removes it under `service_turn`, dropping A0's anonymous volumes only when the record names a running In or Held A1.
- **In-write B** writes B's new copy In under `finish_service`, with the compare-and-set.
- **Stop B1** and **Stop B2** withdraw their copy outside any claim, then take `stop_turn` (B's claim and the gate, both shared), re-read the rotation and stop.
- **Keys** takes the switch, the create lock and the gate exclusive, and removes the caller of every actor but Alone.
- **Alone** runs `finish_mutation`'s work.
- **Register** takes `finish_members`' claims (the membership lock and the gate shared), checks its caller, runs `refuse_removed`'s check, then admits the Member.
- **Forget** takes the same claims, checks its caller, and records the same Member removed.

Every claim list comes from `Work::admit` and `Work::commit`, and every rotation decision from `CopyRotation::edge`. The lock tables, the effects and the access checks are hand copies of the code the module doc names, so they drift unless you keep them in step. The `RwLock`s are checked twice: any free side may be taken, and a waiting writer keeps new readers out, as tokio's lock does.

The properties:

- **No deadlock.** No state leaves work unfinished with every actor waiting.
- **No queue behind another Service's create.** B's In-write never waits on a claim Create A holds in Docker's create. This is the bug the claims fixed: a rotation write missed its 10 s deadline behind other Services' creates.
- **Key removal holds.** Once the key change returns, no Docker create, spec write, start, rotation write, stop or removal runs for the removed caller.
- **The replacement record is true.** It is written only while A0 is In or Held, and A0's volumes go only while A1 runs In or Held.
- **The rotation turn holds.** A write, stop or removal acts on the rotation it read under its turn, and no In-write lands between a stop's check and its Docker stop.
- **No join behind a create.** A Register or a Forget never waits on a claim Create A holds in Docker's create. A join queued behind a Deploy's creates timed out Cloud's dials (NIC-131).
- **No join after a Forget.** Once a Forget recorded the Member removed, no Register admits it.

Each interesting interleaving is a `sometimes`: B's In-write landing during Docker's create, the key change and work that runs alone waiting out the create, a start refused after the key change, a create refused because A0 was removed first, a record written and one skipped because A0 went Out first, volumes dropped and kept, a stop refused because an In-write beat it, two stops of B overlapping, a Register admitting during Docker's create, and a Register refused on the removal a Forget recorded.

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features --locked -E 'test(/^machine_order::/)'
```

About 5 s warm (`each_piece_of_work_waits_only_on_the_work_it_touches`; every other test under 0.3 s). The model runs twice: with Retire A0, In-write B and B's stops, about 1,192,000 states with any free side taken and 866,000 with the fair locks; and with Register and Forget in their place, about 7,700. All nine actors at once are too many to explore in CI. CI runs it in the workspace nextest.

Green means all eight tests pass:

- `each_piece_of_work_waits_only_on_the_work_it_touches` checks the code as it ships, both lock modes, every property and every `sometimes`.
- Seven tests each take one guard away and expect its counterexample:
  - `the_machine_wide_turn_queues_an_in_write_behind_another_service_s_create`: `Broken::OneTurn`, the Machine-wide turn this design replaced. B's In-write waits on the create lock.
  - `a_key_change_waits_out_the_create_under_way`: `Broken::KeysWithoutCreates`. The key change passes a create already admitted, which runs Docker's create for the removed caller.
  - `every_claim_is_taken_in_order`: `Broken::KeysGateFirst`. The key change holds the gate and waits for the create lock, which work that runs alone holds while it waits for the gate.
  - `the_replacement_is_recorded_in_the_spec_s_own_write`: `Broken::RecordReadBeforeCreate`, where A0's rotation is read before Docker's create. A0 goes Out during the create and the record is still written.
  - `a_rotation_turn_needs_its_service_s_claim`: `Broken::NoServiceTurn` drops B's claim and the compare-and-set. B1's stop checks Pending, the In-write lands, and the stop stops a copy that is In.
  - `membership_work_run_alone_queues_a_join_behind_a_deploy_s_create`: `Broken::MembersAlone`, membership work as `Work::Whole`, as before it had its own claim. The Register waits on the create lock.
  - `a_forget_never_lands_between_a_register_s_check_and_its_answer`: `Broken::NoMembersClaim` drops the membership lock. The Register passes `refuse_removed`, the Forget records the removal, and the Register admits the Member.

## Real bug or model error

Each row of a counterexample is one actor's step in the code's words, then the lock tables, the rotations, A1's and B1's runs, the replacement record, whether the caller is trusted, and each actor's step index. Check each step against the function it names. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Keep the model in step

1. A new kind of work, or a new claim, belongs in `ployz_decide::order`. The model picks it up through `Work::admit` and `Work::commit`. Add an actor only when it orders something the others don't.
2. A new guard gets a `Broken` switch that removes it, and a test that expects its counterexample.
3. Change a property's text only when the design changed, and say why in the PR.

## Bounds and blind spots

Bounds: two Services, four copies, one create, one key change, one piece of work that runs alone, one Register and one Forget of the same Member. A0 starts In or Held.

Out of scope: a join approval, which takes the Register's claims and orders nothing they don't; a Server Access Set and the activation of a slot that accepted no key, which take `Work::Free` and stop trusting no key; the replicated reads and peer round trips of a `LastIn` Out-write; a listing's adoption, which the compare-and-set refuses; the installation guard and `close_when_idle`; the switch a Volume step holds across a create; a crash; a Volume delete by its copy (`Work::VolumeDelete`), which takes the key change's claims and removes no caller (verify-volume-delete covers it); an in-place update's `update_turn` (`spec_store.rs`), a mutex taken last under the gate shared; and keys that change by replication, not through `finish_keys`.

`Leaving::withdraw` reads the rotation and marks the copy withdrawn under no claim and with no access check. A caller removed meanwhile can withdraw a copy until its turn refuses it, and the withdrawal ends when the stop returns. A removal that read A1 unwithdrawn can drop A0's volumes just as A1's stop withdraws it. A1's Docker stop still waits for the removal, so the outcome matches the removal running first.
