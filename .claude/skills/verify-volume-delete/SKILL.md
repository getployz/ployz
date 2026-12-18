---
name: verify-volume-delete
description: Model-check a delete of one Docker Volume by the copy an operator observed (the operator's live or lagging read, the delete resent and landing late, the exact route and the by-name fallback, the Machine's read and removal under the Switch) while the name is made again under it by a fresh create or mirror promote, a Trash restore or a Move away and back, and the daemon is rolled back and upgraded, with the Stateright model in core/crates/ployz-verify/src/volume_delete.rs, which calls ployz_decide::volume_delete. Use when a change touches core/crates/ployz-decide/src/volume_delete.rs, Work::VolumeDelete in ployz-decide's order.rs, LocalMachine::remove_volume_exact or finish_volume_delete in ployzd, Volumes::designated or the incarnation read in ployzd's docker/volume.rs, VolumeStorage::incarnation in ployzd's volume_plugin/removal.rs, Marks::raise_generation or its callers (promote_slot, a seed's landing), Client::remove_volume_on in ployz-connect's cluster.rs, VolumeSnapshot::observed, or ObservedDataLoss::require.
covers:
  - core/crates/ployz-client/src/deploy.rs
  - core/crates/ployz-connect/src/cluster.rs
  - core/crates/ployz-core/src/data_loss.rs
  - core/crates/ployz-decide/src/order.rs
  - core/crates/ployz-decide/src/volume_delete.rs
  - core/crates/ployzd-core/src/docker/volume.rs
  - core/crates/ployzd-core/src/machine/local_machine/container.rs
  - core/crates/ployzd-core/src/machine/local_machine/turns.rs
  - core/crates/ployzd-volplugin/src/volume_plugin/marks.rs
  - core/crates/ployzd-volplugin/src/volume_plugin/removal.rs
sync:
---

# Verify a Volume delete by its copy

The model in `core/crates/ployz-verify/src/volume_delete.rs` explores one Machine and one Volume name. An operator reads which copy the name designates, live or from a replica any number of steps behind, or from a daemon that names no copy, then sends its delete up to twice; each lands at any later step. Meanwhile the copy under the name goes to the Trash, a fresh create or mirror promote mints a new copy, a Trash restore brings an older one back unchanged (a higher writer epoch, the same generation), a Move away and back returns the same dataset (same guid) promoted again at a higher or the same writer epoch, and the daemon is rolled back and upgraded. A copy's token is its guid and its `ployz:generation`, which every promote raises, as the plugin's `zfs:<guid>:<generation>`. Every verdict is the real `ployz_decide::volume_delete`.

The properties, in one sentence each:

- A delete that names its copy removes that copy or nothing.
- A delete that names its copy never goes to the by-name route.
- The operator is told the Volume was removed only once its copy no longer has the name.

Each `sometimes` is reached: the planned copy is removed, a delete after a re-create is refused, and a rolled-back Machine keeps the Volume.

## Run it

```
cd core && cargo test -p ployz-verify volume_delete -- --nocapture
```

Green means the shipped model keeps every property and reaches every `sometimes`, and each mutation test breaks its property:

- `a_delete_by_name_removes_a_copy_made_again`: the operator deletes by name, as before this route existed, and removes a copy made again after its read.
- `the_read_and_the_removal_hold_the_switch_together`: the Machine reads the copy and removes it in two turns, so a Trash restore or a Move lands between them and the removal takes it.
- `a_guid_alone_takes_a_copy_moved_back`: the token is the guid alone, so a Move away and back, which keeps the guid, matches the copy read before it and the delete removes the returned copy.
- `a_requested_epoch_takes_a_copy_promoted_again_at_the_same_epoch`: the token is the guid and the requested writer epoch, so a promote back at the epoch the copy had matches the copy read before it.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against `volume_delete.rs`, `container.rs`'s `remove_volume_exact` and `cluster.rs`'s `remove_volume_on`. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

`MAX_COPIES` 3, `MAX_DAEMON_FLIPS` 2, `MAX_SENDS` 2. Out of scope: a delete read from a Machine that named no copy (it goes by name, today's behaviour, and claims no check), plain Volumes (their token is the data directory's birth time and inode, which the model takes as unique), a copy whose token the Machine can't read (`Designated::Unreadable` refuses like a changed copy), mirror slots (Docker never lists one, so no delete names one), and the claims themselves, which `verify-machine-order` covers for `Work::Keys`, whose claims `Work::VolumeDelete` takes.
