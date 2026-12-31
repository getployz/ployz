---
name: verify-backup-chain
description: Model-check one Volume's backups in its bucket, from reservation and publish to prune and sweep. Use when a change touches ployz-decide's backup.rs, or ployzd-core's backup_catalog.rs, backup_upload.rs or local_machine/backup.rs.
covers:
  - core/crates/ployz-decide/src/backup.rs: due, plan, plan_against_base, uploads_to_hold, newest_from, publishes, prune, kept_until, swept, Schedule
  - core/crates/ployz-decide/src/snapshots.rs: backup_released
  - core/crates/ployzd-core/src/backup_catalog.rs: reserve, next_unused_in_any_bucket, publish, uploads_to_hold, retire, prune, sweep, write
  - core/crates/ployzd-core/src/backup_upload.rs: settle_and_reserve, finish, upload
  - core/crates/ployzd-core/src/machine/local_machine/backup.rs: back_up_hourly, backup_now, after_upload, refresh_holds, tidy
  - core/crates/ployzd-volplugin/src/volume_plugin/snapshots.rs: backup_keep
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify backup chains

The model in `core/crates/ployz-verify/src/backup_chain.rs` calls the shipped decisions in `ployz_decide::backup` (`due`, `plan`, `uploads_to_hold`, `publishes`, `prune`, `swept`) on a scaled `Schedule` and copies the steps around them by hand. One Volume's catalog lists published backups and holds pending reservations. An uploader reserves the due tier (a full, a diff against its base, or a skip when nothing was written), puts its objects, rereads the catalog and publishes. A crash after the reservation was kept on disk leaves it for the next pass to retire. Each pruner reads the catalog, commits a prune that removes expired backups and abandons stale reservations, deletes their objects, then sweeps objects the catalog no longer names. Between uploads the model releases at once every hold on a backup snapshot the catalog no longer needs held. `refresh_holds` does so once a pass; sooner is the worse case, since a hold matters only when an upload looks for its base. Every catalog change is a conditional write that refuses when another write landed since its read.

Four worlds (`Scenario`): `Busy` (a written Volume, one pruner with two runs and a crash), `Move` (two pruners with different clocks, as when the Volume moved Servers), `Late` (a publisher stalled past abandonment) and `Quiet` (a Volume nobody writes, over a month of time).

The properties and the harm when each breaks:

- **every backup the catalog lists has its objects in the bucket, its chain's included**: otherwise a listed backup can't be restored.
- **an hourly never uploads again what a listed backup already holds**: otherwise a quiet Volume uploads the same data every hour.
- **the snapshots still held plan each upload as every listed backup's snapshot would**: otherwise an upload finds its base gone and sends the whole Volume again.
- **a Volume nobody writes always has a restorable chain** (`Quiet` only): otherwise a quiet Volume's last full expires before a replacement publishes.

Thirteen `COVERAGE` rows show each branch is reached, among them a diff, a refused write, a publish refused after abandonment, a prune kept for a dependent, a sweep, a quiet skip, a monthly, and a retire of a crashed upload.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^backup_chain::/)' --no-capture
```

Twelve tests. `Busy` and `Move` dominate, at about 11.5 and 7.8 million states, under a minute together. Green means all twelve pass:

- Four check a world and every row it reaches: `nothing_a_listed_backup_depends_on_is_deleted` (`Busy`), `two_servers_pruning_one_volume_delete_nothing_listed` (`Move`), `a_publisher_held_past_abandonment_finds_its_reservation_gone` (`Late`, which also reaches a publisher whose reservation and objects are gone), and `a_volume_nobody_writes_keeps_a_restorable_chain` (`Quiet`).
- Eight each swap one decision for a `Mutation` and print the shortest run that breaks a property:
  - `PublishIgnoresPending`: a publish lands after a prune abandoned its upload and deleted its objects. Breaks the listed property.
  - `SweepByListing`: a sweep deletes objects of an upload reserved after its read. Breaks the listed property.
  - `BlindCatalogWrite`: a write overwrites one that landed since its read. Breaks the listed property.
  - `DeletesBeforeCatalog`: a pruner deletes objects before its catalog write, which is then refused. Breaks the listed property.
  - `IgnoreDependents`: a prune removes a base a listed diff still needs. Breaks the listed property.
  - `SkipAgainstBaseOnly`: an hourly checks only its base, not a newer listed hourly. Breaks no repeat.
  - `HoldNewestOnly`: only the newest backup's snapshot stays held, so a daily's base is gone. Breaks the held property.
  - `SkipQuietWeekly`: a quiet weekly full is skipped, and the last full expires. Breaks restorable.

## Read a counterexample

`story` prints each step with the time, the Volume's version, the event, the catalog and the uploader, then every upload (tier, snapped, base, whether its objects exist) and each busy pruner. Check each step against the function the header names. A decision the model gets from `ployz_decide` is the shipped one; a step around it the code can't take is a model error, so fix the model and say so. Never weaken a property to turn a run green.

## Keep the model in step

- A change inside `due`, `plan`, `uploads_to_hold`, `publishes`, `prune` or `swept` needs nothing here: the model calls them. Rerun.
- A new catalog write, a new step between reserve and publish, or a step that deletes objects: add it as an action in `next_state` that writes only through a read it took, citing the function it copies, and a `COVERAGE` row that reaches it.
- A new guard gets a `Mutation` that takes it out and a test that expects its counterexample.
- Change a property only when the promise changed, and say why in the PR.

## Bounds and blind spots

Bounds: one Volume; `until` 9, 7, 5 and 26 ticks for the four worlds; two writes in `Busy`, one in `Move`; one crash in `Busy` and `Move`; two stalls, four in `Late`.

Left out:

- Back up now (`When::Now`), which reserves an hourly whether or not one is due;
- one attempt per upload number: the sweep's extra clause for an attempt the catalog doesn't name, and `put_manifest`'s check of a manifest already stored, are not modelled;
- a base snapshot gone from this Server: before the reservation (`Since::Elsewhere`) the upload goes up as a full, which the held property rules out while the holds stand; after it, `Uploaded::BaseElsewhere`, like a full Pool (`Uploaded::PoolFull`), stops the upload before its objects, as a crash does;
- a crash between a publish landing and the kept reservation's removal, and a crashed reservation left until a prune abandons it: `retire` answers both without a write;
- which Volumes a person backs up, and to which bucket: `next_unused_in_any_bucket` starts upload numbers at the time, so a Volume moved to another bucket doesn't reuse a snapshot name unless the clock went back, while the model counts from 0 in one bucket;
- the bucket record and the Sealing Key copy;
- a refresh of the holds whose catalog read is stale by the time the plugin releases them, one whose read failed (`BackupKeep::Unread`, which releases nothing), and the holds of a Volume no longer backed up on this Server;
- the bytes of a send and a restore.
