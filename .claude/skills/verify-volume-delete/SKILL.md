---
name: verify-volume-delete
description: Model-check a delete of one Docker Volume by the copy an operator observed (the operator's live or lagging read, the delete resent and landing late, the exact route and the by-name fallback, the Machine's read and removal under the Switch) while the name is made again under it by a fresh create or Mirror landing, a Trash restore or a Move away and back, and the daemon is rolled back and upgraded, with the Stateright model in core/crates/ployz-verify/src/volume_delete.rs, which calls ployz_decide::volume_delete. Use when a change touches core/crates/ployz-decide/src/volume_delete.rs, Work::VolumeDelete in ployz-decide's order.rs, LocalMachine::remove_volume_exact or finish_volume_delete in ployzd-core, Volumes::designated or the incarnation read in ployzd-core's docker/volume.rs, RootRead::incarnation or VolumeStorage::incarnation in ployzd-volplugin, the fence and landing renames in volume_plugin/mirror.rs, Client::remove_volume_on in ployz-connect's cluster.rs, VolumeSnapshot::observed, or ObservedDataLoss::require.
covers:
  - core/crates/ployz-client/src/deploy.rs: VolumeSnapshot::observed
  - core/crates/ployz-client/src/deploy/machine_calls.rs: remove_volume
  - core/crates/ployz-connect/src/cluster.rs: Client::remove_volume_on
  - core/crates/ployz-core/src/data_loss.rs: ObservedDataLoss::require
  - core/crates/ployz-decide/src/order.rs: Work::VolumeDelete
  - core/crates/ployz-decide/src/volume_delete.rs: volume_delete, Designated, VolumeDelete
  - core/crates/ployzd-api/src/machine_api/local.rs: remove_volume_exact
  - core/crates/ployzd-core/src/docker/volume.rs: Volumes::designated, incarnation
  - core/crates/ployzd-core/src/machine/local_machine/container.rs: LocalMachine::remove_volume_exact
  - core/crates/ployzd-core/src/machine/local_machine/turns.rs: finish_volume_delete
  - core/crates/ployzd-volplugin/src/volume_plugin/departure.rs: demote_copy
  - core/crates/ployzd-volplugin/src/volume_plugin/marks.rs: RootRead::incarnation
  - core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs: volume_fence, mirror_land
  - core/crates/ployzd-volplugin/src/volume_plugin/removal.rs: VolumeStorage::incarnation
  - core/crates/ployzd-volplugin/src/volume_plugin/seed.rs: Copied::land
  - core/crates/ployzd-volplugin/src/volume_plugin/trash.rs: discard, restore_trash
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify a Volume delete by its copy

The model in `core/crates/ployz-verify/src/volume_delete.rs` explores one Machine and one Volume name. An operator reads which copy the name designates, live or from a replica any number of steps behind, or from a daemon that names no copy, then sends its delete up to twice; each lands at any later step. Meanwhile the copy under the name goes to the Trash, a fresh create, a seed's landing or a Mirror landing makes a new dataset, a Trash restore renames an older one back unchanged, a Move away and back fences the root into `<pool>/ployz-fenced/` and lands a received copy (a new dataset) under the name, and the daemon is rolled back and upgraded. A copy's token is its dataset's guid alone, the plugin's `zfs:<guid>:0` (`RootRead::incarnation` and `VolumeStorage::incarnation`). Every verdict is the real `ployz_decide::volume_delete`.

The properties, in one sentence each:

- A delete that names its copy removes that copy or nothing.
- A delete that names its copy never goes to the by-name route.
- The operator is told the Volume was removed only once its copy no longer has the name.

Each `sometimes` is reached: the planned copy is removed, a delete after a re-create is refused, and a rolled-back Machine keeps the Volume.

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features --locked -E 'test(/^volume_delete::/)'
```

Green means the shipped model keeps every property and reaches every `sometimes`, and each mutation test breaks its property:

- `a_delete_by_name_removes_a_copy_made_again`: the operator deletes by name, as before this route existed, and removes a copy made again after its read.
- `the_read_and_the_removal_hold_the_switch_together`: the Machine reads the copy and removes it in two turns, so a Trash restore or a Move lands between them and the removal takes it.
- `a_move_back_into_the_fenced_dataset_is_taken_for_the_copy_read`: a Move back renames the fenced root back under the name instead of landing a received copy, so the copy keeps its guid, matches the read from before the Move, and the delete removes the returned copy. The guid alone is a sound token only while nothing renames a fenced root back.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against `volume_delete.rs`, `container.rs`'s `remove_volume_exact` and `cluster.rs`'s `remove_volume_on`. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

`MAX_COPIES` 3, `MAX_DAEMON_FLIPS` 2, `MAX_SENDS` 2, `MAX_RESTORES` 2. Each test runs in under 0.1 s. Out of scope: the Deploy lease fence the handler runs before the removal (`fenced!` in `ployzd-api`'s `remove_volume_exact`, which `verify-deploy-lease` checks), whose refusal removes nothing; a delete read from a Machine that named no copy (it goes by name, today's behaviour, and claims no check), plain Volumes (their token is the data directory's birth time and inode, which the model takes as unique), a copy whose token the Machine can't read (`Designated::Unreadable` refuses like a changed copy), mirror slots (Docker never lists one, so no delete names one), a v0.4 daemon's `zfs:<guid>:<generation>` token, since a 0.4 record never upgrades in place to this line (`check_version` in `ployzd-core/src/installer/release.rs` refuses another line, and 47416c0b8d keeps refusing a 0.x record), and the claims themselves, which `verify-machine-order` covers for `Work::Keys`, whose claims `Work::VolumeDelete` takes.
