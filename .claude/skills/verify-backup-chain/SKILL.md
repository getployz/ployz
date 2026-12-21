---
name: verify-backup-chain
description: Model-check one Volume's backups in the Cluster's bucket (the tier due, a diff against its base or a skip, the reservation, the upload's objects, the publish, the prune that removes and abandons, the sweep of objects the catalog no longer names, and the next pass retiring a reservation a crash left), all through the catalog's conditional writes, against a stalled or crashed uploader, two Servers pruning at once and clocks that differ, with the Stateright model in core/crates/ployz-verify/src/backup_chain.rs. Use when a change touches due, plan, publishes, prune, kept_until or swept in core/crates/ployz-decide/src/backup.rs, VolumeBackups (reserve, publish, retire, prune, sweep, write) in core/crates/ployzd-core/src/backup_catalog.rs, Upload (settle_and_reserve, finish, upload) in core/crates/ployzd-core/src/backup_upload.rs, or back_up_hourly, after_upload and tidy in core/crates/ployzd-core/src/machine/local_machine/backup.rs.
covers:
  - core/crates/ployz-decide/src/backup.rs: due, plan, publishes, prune, kept_until, swept, Schedule
  - core/crates/ployzd-core/src/backup_catalog.rs: reserve, publish, retire, prune, sweep, write
  - core/crates/ployzd-core/src/backup_upload.rs: settle_and_reserve, finish, upload
  - core/crates/ployzd-core/src/machine/local_machine/backup.rs: back_up_hourly, after_upload, tidy
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify backup chains

The model in `core/crates/ployz-verify/src/backup_chain.rs` calls the shipped decisions in `ployz_decide::backup` (`due`, `plan`, `publishes`, `prune`, `swept`) on a scaled `Schedule` and copies the steps around them by hand. One Volume's catalog lists published backups and holds pending reservations. An uploader reserves the due tier (a full, a diff against its base, or a skip when nothing was written), puts its objects, rereads the catalog and publishes. A crash after the reservation was kept on disk leaves it for the next pass to retire. Each pruner reads the catalog, commits a prune that removes expired backups and abandons stale reservations, deletes their objects, then sweeps objects the catalog no longer names. Every catalog change is a conditional write that refuses when another write landed since its read.

Four worlds (`Scenario`): `Busy` (a written Volume, one pruner with two runs and a crash), `Move` (two pruners with different clocks, as when the Volume moved Servers), `Late` (a publisher stalled past abandonment) and `Quiet` (a Volume nobody writes, over a month of time).

The properties and the harm when each breaks:

- **every backup the catalog lists has its objects in the bucket, its chain's included**: otherwise a listed backup can't be restored.
- **an hourly never uploads again what a listed backup already holds**: otherwise a quiet Volume uploads the same data every hour.
- **a Volume nobody writes always has a restorable chain** (`Quiet` only): otherwise a quiet Volume's last full expires before a replacement publishes.

Thirteen `COVERAGE` rows show each branch is reached, among them a diff, a refused write, a publish refused after abandonment, a prune kept for a dependent, a sweep, a quiet skip, a monthly, and a retire of a crashed upload.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^backup_chain::/)' --no-capture
```

Eleven tests. `Busy` and `Move` dominate, at about 11.3 and 7.7 million states, under a minute together. Green means all eleven pass:

- Four check a world and every row it reaches: `nothing_a_listed_backup_depends_on_is_deleted` (`Busy`), `two_servers_pruning_one_volume_delete_nothing_listed` (`Move`), `a_publisher_held_past_abandonment_finds_its_reservation_gone` (`Late`, which also reaches a publisher whose reservation and objects are gone), and `a_volume_nobody_writes_keeps_a_restorable_chain` (`Quiet`).
- Seven each swap one decision for a `Mutation` and print the shortest run that breaks a property:
  - `PublishIgnoresPending`: a publish lands after a prune abandoned its upload and deleted its objects. Breaks the listed property.
  - `SweepByListing`: a sweep deletes objects of an upload reserved after its read. Breaks the listed property.
  - `BlindCatalogWrite`: a write overwrites one that landed since its read. Breaks the listed property.
  - `DeletesBeforeCatalog`: a pruner deletes objects before its catalog write, which is then refused. Breaks the listed property.
  - `IgnoreDependents`: a prune removes a base a listed diff still needs. Breaks the listed property.
  - `SkipAgainstBaseOnly`: an hourly checks only its base, not a newer listed hourly. Breaks no repeat.
  - `SkipQuietWeekly`: a quiet weekly full is skipped, and the last full expires. Breaks restorable.

## Read a counterexample

`story` prints each step with the time, the Volume's version, the event, the catalog and the uploader, then every upload (tier, snapped, base, whether its objects exist) and each busy pruner. Check each step against the function the header names. A decision the model gets from `ployz_decide` is the shipped one; a step around it the code can't take is a model error, so fix the model and say so. Never weaken a property to turn a run green.

## Keep the model in step

- A change inside `due`, `plan`, `publishes`, `prune` or `swept` needs nothing here: the model calls them. Rerun.
- A new catalog write, a new step between reserve and publish, or a step that deletes objects: add it as an action in `next_state` that writes only through a read it took, citing the function it copies, and a `COVERAGE` row that reaches it.
- A new guard gets a `Mutation` that takes it out and a test that expects its counterexample.
- Change a property only when the promise changed, and say why in the PR.

## Bounds and blind spots

Bounds: one Volume; `until` 9, 7, 5 and 26 ticks for the four worlds; two writes in `Busy`, one in `Move`; one crash in `Busy` and `Move`; two stalls, four in `Late`.

Left out:

- Back up now (`When::Now`), which reserves an hourly whether or not one is due;
- one attempt per upload number: the sweep's extra clause for an attempt the catalog doesn't name, and `put_manifest`'s check of a manifest already stored, are not modelled;
- a base snapshot gone from this Server (`Since::Elsewhere`, `Uploaded::BaseElsewhere`) and a full Pool (`Uploaded::PoolFull`), which stop an upload before its objects, as a crash does;
- a crash between a publish landing and the kept reservation's removal, and a crashed reservation left until a prune abandons it: `retire` answers both without a write;
- the bucket record, the Sealing Key copy and the backup holds on snapshots;
- the bytes of a send and a restore.
