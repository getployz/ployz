---
name: verify-member-removal
description: Model-check how a Member keeps a removed Server C out (an approved Forget, a denial a surviving publisher streams or snapshots, a prompted pull, a disconnect, a resent Register, a WireGuard peer plan, a grant in flight and a restart), and how a withdrawal stops a Volume pull from a removed source, with the Stateright models in core/crates/ployz-verify/src/member_removal.rs. Use when a change touches removes_member, permits_grant or standings in core/crates/ployz-decide/src/member_removal.rs, volume_source_disconnect in core/crates/ployzd-core/src/machine/record_watch.rs, or Stop::watch_source in core/crates/ployzd-volplugin/src/volume_plugin/transfer.rs.
covers:
  - core/crates/ployz-decide/src/member_removal.rs
  - core/crates/ployzd-core/src/machine/local_machine/departure.rs
  - core/crates/ployzd-core/src/machine/local_machine/join_approval.rs
  - core/crates/ployzd-core/src/machine/local_machine/register.rs
  - core/crates/ployzd-core/src/machine/mod.rs
  - core/crates/ployzd-core/src/machine/record_owner.rs
  - core/crates/ployzd-core/src/machine/record_watch.rs
  - core/crates/ployzd-core/src/machine/store.rs
  - core/crates/ployzd-volplugin/src/volume_plugin/transfer.rs
sync:
---

# Verify member removal

`core/crates/ployz-verify/src/member_removal.rs` holds two models. The module comment of each says what it abstracts and what it assumes.

**Removal.** One receiver, one live stream to C and one surviving publisher B, after A stopped once B committed C's denial. Forget, an unsigned Forget, a missing fact, a pull B or an impostor prompts, a publisher change, a disconnect, a snapshot read and apply, a stale profile, a peer plan and its apply, a grant read and publish, a Register and a restart interleave freely. The properties:

- **Only an approved Forget or a current authenticated publisher can remove.**
- **A committed denial survives and keeps C out of pins, streams and enrollment.**
- **No WireGuard application installs C after a committed denial.**
- **Applying B's full snapshot repairs a missed denial.**

**Pull (`volume_source`).** A Volume pull stalled in its stream or its receive child, while the source Server's membership is withdrawn. A withdrawal stops the pull, an unrelated edit leaves it running, and the pull reports idle only after its child is reaped.

## Run it

```
cd core && cargo nextest run -p ployz-verify -E 'test(member_removal)' --no-capture
```

Green is four passing tests:

- `removal_survives_delayed_work_and_restart` and `withdrawal_stops_a_stalled_pull` check every property and every `sometimes` on the code as it ships, then follow one named path to its end. A `sometimes` never reached fails them: the model lost that path, so a property passing beside it proves nothing.
- `broken_guards_have_counterexamples` and `broken_source_watches_have_counterexamples` each apply one `Fault` per row and expect the named property to fail. One going green means the guard no longer earns its keep, or the model lost the path that shows it.

## Read a counterexample

The story is the actions in order, joined by `->`. Confirm every step against the code it stands for before calling it a bug. If a step does something the code cannot, fix the model and say so.

## Keep the model in step

When a change moves where a denial is checked, committed or applied, or where a pull watches its source, update the matching `Action` arm in the same PR, keep the properties as they are, and rerun.
