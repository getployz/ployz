---
name: verify-copy-order
description: Model-check how Deploy runs order their copies by gen (the run's one gen minted at execution start from the operator's clock and the plan's newest copy, the destination's OlderThanIn guard, the boot pass) against two operators, a skewed clock, a stale plan snapshot, a dead run's late steps, direct owner reads interleaved with other steps, and a power cycle, with the Stateright model in core/crates/ployz-verify/src/copy_order.rs. Use when a change touches core/crates/ployz-decide/src/copy_gen.rs, Gens or Start in core/crates/ployz-client/src/deploy/exec/gens.rs, Facts::newest_copy in deploy/planning.rs, Approved::confirm in deploy/pipeline.rs, or guard_reads, confirm_newer or newer_in in ployzd's machine/local_machine/rotation.rs, or peer_containers in ployzd's mesh_peer.rs.
covers:
  - core/crates/ployz-client/src/deploy.rs
  - core/crates/ployz-client/src/deploy/exec/gens.rs
  - core/crates/ployz-client/src/deploy/pipeline.rs
  - core/crates/ployz-client/src/deploy/planning.rs
  - core/crates/ployz-core/src/rpc/container.rs
  - core/crates/ployz-core/src/volume_copy.rs
  - core/crates/ployz-decide/src/copy_gen.rs
  - core/crates/ployzd-core/src/boot_pass.rs
  - core/crates/ployzd-core/src/machine/local_machine/rotation.rs
  - core/crates/ployzd-core/src/mesh_peer.rs
sync:
---

# Verify copy order

The model in `core/crates/ployz-verify/src/copy_order.rs` explores every interleaving of two Deploy runs of one Service across three Machines. D1 places on M1 and M2, D2 on M2 and M3. Each run plans (its snapshot lists every copy, or none), starts and mints its gen with the real `ployz_decide::copy_gen::mint`, then sends Create and In to each Machine. An In asks each other Machine's owner for its copies one read at a time, then decides from those answers and its own Machine's copies listed afresh, as `guard_reads`, `confirm_newer` and `newer_in` do. D1's clock is exact and D2's is exact, behind or ahead. A run may end at any point while its sent steps still land. An owner that never answers is the path where that In never decides. One Machine may power cycle and run its boot pass over every owner's copies. The In guard and the boot pass are re-stated from ployzd; the module doc names the code each step copies.

The properties, in one sentence each:

- Every copy of one run has the same gen.
- Two runs never mint the same gen.
- A run that starts after another ended mints above it, unless its clock is behind and its plan missed that run's copies.
- No In is refused by a copy its own plan listed, or by its own run's copies.
- After its boot pass a Machine routes no copy below a newer In sibling it sees.
- No run mints past 2^53 − 1.

Each `sometimes` is reached: an ended run's copy In beside a newer run's copy its owner reads hadn't seen (the accepted window), a boot pass retiring a superseded copy, and a clock-behind run whose plan missed the newer copies refused `NewerServing`.

## Run it

```
cd core && cargo test -p ployz-verify copy_order -- --nocapture
```

Green means the shipped model keeps every property and reaches every `sometimes`, and each mutation test breaks its property:

- `the_plan_hint_covers_a_clock_behind`: `mint` ignores the plan's newest copy.
- `one_gen_serves_the_whole_run`: each Create mints its own gen.
- `the_guard_compares_strictly`: the guard refuses at an equal gen.
- `the_run_mints_when_it_starts_executing`: the run mints at plan time.
- `max_plus_one_ties_concurrent_runs`: the numbering before PLOY-87, max plus one.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against the code the module doc names. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

Two runs, one Service, three Machines, two copies per run, one power cycle, a clock skew larger than the whole schedule. Out of scope: drains and Global catch-up, which copy their source copy's gen; the replica count the boot pass trims; Volumes, whose safety rides `VolumeGen`; supersession by spec, since the two runs' specs always differ.
