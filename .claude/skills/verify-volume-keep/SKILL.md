---
name: verify-volume-keep
description: Model-check what a Server lets into and out of its Volumes (a Restore admitted through the Birth ledger, filled and landed, a person's cancel and delete, the Trash sweep and a clone from Trash; a Mirror slot started, pulled and stopped by its slot id with the holds its home keeps and retention's prunes; resizes by revision) against crashes, late and resent requests, with the Stateright model in core/crates/ployz-verify/src/volume_keep.rs. Use when a change touches core/crates/ployz-decide/src/volume_admit.rs (admit_restore, land, cancel, create, delete, sweeps, mirror_start, mirror_pulls, mirror_stop, slot_holds, prune, resize, kept_bound) or the daemon code that writes the Birth ledger, lands a Restore, stops a Mirror slot or prunes sent snapshots.
covers:
  - core/crates/ployz-decide/src/volume_admit.rs
  - core/crates/ployzd-core/src/docker/spec_store/batons.rs
sync:
---

# Verify what a Server keeps

The model in `core/crates/ployz-verify/src/volume_keep.rs` calls the real `ployz_decide::volume_admit` checks. The daemon's steps around them follow one order: the ledger's intent before each ZFS effect. Three scenarios check three slices, which share no state:

- `Restore`: one restored birth and the signed step that fills it. The step is admitted, its slot fills partly then wholly, and it lands. A person cancels at any moment or deletes the landed Volume. The step arrives again late, and so does a late Create. Another Volume is cloned from a Trash entry, and the sweep runs. A crash loses every effect in flight, and daemon start finishes each one from the ledger.
- `Mirror`: a home whose Volume takes snapshots for pulls and prunes them, and a target that starts a slot for a person's request. The target pulls into the slot, loses a send halfway, and stops the slot by its id. The same start arrives late after the stop, a second request adds the Mirror again, and the first stop arrives late after that. The home asks the target about the slots it holds for.
- `Resize`: a person grows the Volume, then shrinks it naming the revision the grow left. Each resize is resent and lands in any order, and the Store keeps each read-back in any order.

The properties, in one sentence each:

- K1: no root of a birth is made once it ended or a person was told so.
- K2: nothing is destroyed that a clone, a live slot or the newest snapshot stands on.
- K3: a Mirror's base and in-flight point are held at every step.
- K4: a slot goes only by its own stop, and a stopped request's slot never comes back.
- K5: the Store's bound never goes back to an older revision.
- Every admitted restore lands, fails or is cancelled.

Each `sometimes` is reached. In `Restore`, a restore lands, a cancel sends a whole slot to Trash, and the sweep keeps an entry a Volume was cloned from. In `Mirror`, a slot is pulled twice, a Mirror is added again after a stop, and retention prunes a base nobody holds. In `Resize`, the Store keeps the shrink.

## Run it

```
cd core && cargo test -p ployz-verify volume_keep -- --nocapture
```

Green means every scenario keeps every property (`Restore` 228 states, `Mirror` about 2,300, `Resize` 42) and reaches its `sometimes`, and each mutation test breaks its property:

- `a_cancel_ends_the_birth_before_its_step_arrives` (K1): a cancel before the step arrives answers done without ending the birth in the ledger, so the late step lands it.
- `a_late_start_answers_the_stopped_slot` (K4): a start looks only at live slots, so a late start makes a stopped one again.
- `the_home_moves_its_hold_only_when_the_target_names_the_new_base` (K3): the home moves its hold when a send begins, leaving the base the target stands on unheld.
- `a_resize_names_the_revision_it_read` (K5): the home applies any resize, and the Store keeps whatever it read last.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against `ployz_decide::volume_admit` and the order in the module doc. A step the daemon can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

`MAX_ARRIVALS` 2, `MAX_STARTS` 3, `MAX_PULLS` 3, `MAX_SENDS` 3, one crash. Out of scope: ZFS (a dataset is a value), real Pool room and its fill limits, more than one birth or step, more than one live slot at a time, backups, and preview Close.
