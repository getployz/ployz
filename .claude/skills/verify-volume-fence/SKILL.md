---
name: verify-volume-fence
description: Model-check that a Volume's Move fences its source, so two Servers never run it and no acknowledged write is lost, also when a Deploy mounts it while a Server is off. Use when a change touches needs_every_answer in volume_admit.rs, admit_plain_mounts, ployz-client's deploy/exec/hand_over.rs, fence_volume in local_machine/mirror.rs, volume_fence or mirror_root in volume_plugin/mirror.rs, send_point, or the fenced dataset layout.
covers:
  - core/crates/ployz-client/src/deploy/exec/hand_over.rs: catch_up, landed, pull, replace, carry, Carry
  - core/crates/ployzd-core/src/machine/local_machine/mirror.rs: fence_volume, land_mirror
  - core/crates/ployz-decide/src/volume_admit.rs: needs_every_answer
  - core/crates/ployzd-core/src/machine/local_machine/container.rs: admit_plain_mounts
  - core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs: volume_fence, mirror_root, mirror_land
  - core/crates/ployzd-volplugin/src/volume_plugin/send_point.rs: send_point
  - core/crates/ployzd-volplugin/src/volume_plugin/storage.rs: create_volume
  - core/crates/ployzd-volplugin/src/dataset_layout.rs: fenced, fenced_parent
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify the Volume fence

The model in `core/crates/ployz-verify/src/volume_fence.rs` is a hand-written copy of the Move. The one piece of production code it calls is `needs_every_answer`, which says whether a mount waits for a Server that is off. Each Server holds the Volume as its writer root, a fenced copy (read-only, never mounted, marked with its destination), a Mirror, or nothing. A Move to B stops A's Container, asks A to fence for B, pulls the final point from A's fenced copy, lands it on B and starts B. A's fence refuses while a Container runs there (`Busy`, and A keeps serving), answers a resend for B, and refuses a copy fenced for C or for no one. The stamp and the rename run under the plugin's lock, so only a power cut falls between them.

Around it: a second Move to C, a Deploy that dies at any step and reruns from the start, another deploy starting and stopping A's Container while A is the root, the Mirror loop pulling into B and C, clients writing wherever the Volume runs, and any Server losing power and booting, with Docker's `unless-stopped` restart on boot. In a second world only A holds the Volume, and a Deploy mounts it on C as if it were new while A may be off.

The two properties:

- **no TwoWriters**: two Servers never run the Volume at once. The harm: two copies take writes and the data splits.
- **no LostAckedWrite**: a running Server never misses a write a client was told was kept. The harm: an acknowledged write is gone.

The `sometimes` witnesses: a Move finishes and B or C takes a write, a fence for the other Server is refused, a retry after the fence finishes the Move, a Deploy starts the writer while another Server is off, and a first copy is refused while one is off.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^volume_fence::/)' --no-capture
```

Eight tests, under a second each. Green means all eight pass:

- `two_moves_retries_restarts_and_power_cuts_never_make_two_writers_or_lose_a_write` checks the whole world, prints its state count, and reaches every witness.
- `a_first_copy_waits_for_a_server_that_is_off_and_the_writer_does_not` checks the second world.
- Six tests each turn on one `Unsafe` switch and print the shortest run that breaks a property, each with the fewest `World` actors it needs:
  - `lands_without_fence`: the Move pulls and lands without fencing A, another deploy starts A again, and both run. Breaks no TwoWriters.
  - `fence_names_no_destination`: A's fence answers one Move after fencing for the other, so B and C both land. Breaks no TwoWriters.
  - `promotes_mirror_while_a_off`: an operator renames B's Mirror into a root while A is off and unfenced, and A restarts on boot. Breaks no TwoWriters.
  - `unfences_a`: an operator renames A's fenced copy back into a root after B landed. Breaks no TwoWriters.
  - `promotes_mirror_while_a_off` with `a_lost_for_good`: B's Mirror predates a write on A, and A never comes back. Breaks no LostAckedWrite.
  - `first_copy_past_silence`: C counts A, which is off, as holding nothing and starts on an empty copy. Breaks no LostAckedWrite.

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
- the Mirror's own steps (`mirror_start`, the slot's marks, a full Pool deleting a point a Mirror holds, after which the next pull goes on from its bookmark or copies in full), taken as one pull of the root or fenced copy;
- Moves from any Server but A, and a Move back to A;
- the Deploy lease on each step, which `verify-deploy-lease` checks;
- a Land's signed spec and origin checks, which refuse before any state changes.
- the boot arm that leaves a fenced copy's Container stopped (`create_volume` refuses a root under a fenced name): no run reaches it, since a Move stops A before its fence and nothing starts A once fenced, so taking it out keeps the model green.
