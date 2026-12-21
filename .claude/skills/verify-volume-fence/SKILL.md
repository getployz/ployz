---
name: verify-volume-fence
description: Model-check a Volume's Move from A to B, which fences A's root for its one destination (stamp `ployz:fenced-for`, rename into `<pool>/ployz-fenced/`) before the final pull, against a second Move to C, retries, another deploy starting A, the hourly Mirror loop, client writes and power cuts, with the Stateright model in core/crates/ployz-verify/src/volume_fence.rs. Use when a change touches catch_up, replace, carry or Carry in core/crates/ployz-client/src/deploy/exec/hand_over.rs, LocalMachine::fence_volume in core/crates/ployzd-core/src/machine/local_machine/mirror.rs, volume_fence or mirror_root in core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs, send_point (which reads the fenced copy), create_volume's refusal of a fenced name, or the fenced layout in DatasetLayout.
covers:
  - core/crates/ployz-client/src/deploy/exec/hand_over.rs: catch_up, replace, carry, Carry
  - core/crates/ployzd-core/src/machine/local_machine/mirror.rs: fence_volume
  - core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs: volume_fence, mirror_root
  - core/crates/ployzd-volplugin/src/volume_plugin/send_point.rs: send_point
  - core/crates/ployzd-volplugin/src/volume_plugin/storage.rs: create_volume
  - core/crates/ployzd-volplugin/src/dataset_layout.rs: fenced, fenced_parent
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify the Volume fence

The model in `core/crates/ployz-verify/src/volume_fence.rs` is a hand-written copy of the Move; it calls none of the code. Each Server holds the Volume as its writer root, a fenced copy (read-only, never mounted, marked with its destination), a Mirror, or nothing. A Move to B stops A's Container, asks A to fence for B, pulls the final point from A's fenced copy, lands it on B and starts B. A's fence refuses while a Container runs there (`Busy`, and A keeps serving), answers a resend for B, and refuses a copy fenced for C or for no one. The stamp and the rename run under the plugin's lock, so only a power cut falls between them.

Around it: a second Move to C, a Deploy that dies at any step and reruns from the start, another deploy starting and stopping A's Container while A is the root, the Mirror loop pulling into B and C, clients writing wherever the Volume runs, and any Server losing power and booting, with Docker's `unless-stopped` restart on boot.

The two properties:

- **no TwoWriters**: two Servers never run the Volume at once. The harm: two copies take writes and the data splits.
- **no LostAckedWrite**: a running Server never misses a write a client was told was kept. The harm: an acknowledged write is gone.

Three `sometimes` witnesses: a Move finishes and B or C takes a write, a fence for the other Server is refused, and a retry after the fence finishes the Move.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^volume_fence::/)' --no-capture
```

Six tests, under a second each. Green means all six pass:

- `two_moves_retries_restarts_and_power_cuts_never_make_two_writers_or_lose_a_write` checks the whole world, prints its state count, and reaches every witness.
- Five tests each turn on one `Unsafe` switch and print the shortest run that breaks a property, each with the fewest `World` actors it needs:
  - `lands_without_fence`: the Move pulls and lands without fencing A, another deploy starts A again, and both run. Breaks no TwoWriters.
  - `fence_names_no_destination`: A's fence answers one Move after fencing for the other, so B and C both land. Breaks no TwoWriters.
  - `promotes_mirror_while_a_off`: an operator renames B's Mirror into a root while A is off and unfenced, and A restarts on boot. Breaks no TwoWriters.
  - `unfences_a`: an operator renames A's fenced copy back into a root after B landed. Breaks no TwoWriters.
  - `promotes_mirror_while_a_off` with `a_lost_for_good`: B's Mirror predates a write on A, and A never comes back. Breaks no LostAckedWrite.

The operator switches show the fence holds only without a person's hand; each is a way around it, not a bug.

## Read a counterexample

`shortest` prints the actions in order, numbered. `Fence`, `Rename`, `FinalPull`, `Land` and `StartDestination` step a Move, `FenceLost` and `Abandon` are a fence call cut off before the rename, and `PowerCut`, `Boot`, `OtherStartsA`, `MirrorPull` and `Write` are the world. Check each step against the function the header names. A step the code can't take is a model error; fix the model and say so. Never weaken a property to turn a run green.

## Keep the model in step

When a change alters what the fence checks or answers, what the final pull reads, what a Move does when the fence fails (`Carry::BeforeFence` restarts A, `Carry::AfterFence` never does), or what boots a fenced copy:

1. Change the matching arm of `move_actions`, `fence` or `next_state`, citing the function it copies.
2. A new guard gets an `Unsafe` switch that takes it out and a test that expects its counterexample.
3. Change a property only when the promise changed, and say why in the PR.

## Bounds and blind spots

Bounds: three Servers, one Volume, two Moves from A (to B and to C), writes as one bit per Server.

Left out:

- the catch-up pulls before the stop and the downtime budget (`catch_up`): only the final pull's point matters to the properties;
- the Mirror's own steps (`mirror_start`, the slot's marks), taken as one pull of the root or fenced copy;
- Moves from any Server but A, and a Move back to A;
- the Deploy lease on each step, which `verify-deploy-lease` checks;
- a Land's signed spec and origin checks, which refuse before any state changes.
- the boot arm that leaves a fenced copy's Container stopped (`create_volume` refuses a root under a fenced name): no run reaches it, since a Move stops A before its fence and nothing starts A once fenced, so taking it out keeps the model green.
