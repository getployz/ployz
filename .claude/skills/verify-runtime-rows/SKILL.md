---
name: verify-runtime-rows
description: Model-check `ployz.runtime.changes.v1` end to end (a replicated table taking inserts, updates, deletes and undecodable writes; the Corrosion subscription on the entry delivering a snapshot then change events and dropping, mid-snapshot included; the entry's RuntimeRows, re-snapshot sweep and per-subscriber RuntimeOutbox; a reader that connects, lags, drops and reconnects keeping its fold, and the mirror of the ops it returns) with the Stateright model in core/crates/ployz-verify/src/runtime_rows.rs, which calls the real reducer. Use when a change touches core/crates/ployz-core/src/domain/runtime_rows.rs (RuntimeRows::apply, ready, view; RuntimeView::snapshot_ops, unlisted, keys, incomplete, diff; RuntimeOutbox::push, take), ployzd's runtime changes producer (the typed Corrosion events, the table sources and their re-snapshot sweep, the route that registers an outbox and reads view() under one lock), or the Cloud hub's fold of the changes stream.
---

# Verify runtime rows

The model in `core/crates/ployz-verify/src/runtime_rows.rs` explores every interleaving of one replicated table, the Corrosion subscription on the entry, the entry's producer and one reader (the Cloud hub). It holds the real reducer from `ployz-core` and calls it: `RuntimeRows::apply`, `ready` and `view` for both folds, `RuntimeView::snapshot_ops` for a connecting reader's snapshot, `RuntimeView::unlisted` for the sweep after a re-snapshot, and `RuntimeOutbox::push`, `take` and `is_empty` for the subscriber's outbox. A change to those rules changes the explored states. The producer and the reader around them are a hand copy of the design (PLOY-96, "Each reader, end to end") and drift unless you keep them in step.

- **The table**: certificate rows under two or three keys, each absent, one of two decodable rows (`A`, `B`), or a row that exists but does not decode (`?`). A write inserts, updates, deletes or makes a row undecodable, within a write budget.
- **The subscription**: on subscribe it captures the table, delivers the rows one by one, then end-of-snapshot, then each change since the capture in order. It drops at any point, mid-snapshot included, and the entry subscribes again.
- **The producer**: one `RuntimeRows`. Its first snapshot is `Snapshot`, the rows, `Ready`. After that a change is `Rows`, and a re-snapshot is the new snapshot's rows as `Rows` followed by `view.unlisted(listed)`, where `listed` is every key the snapshot delivered, decodable or not. Each op the fold returns goes to the subscriber's outbox.
- **The reader**: connects only to a ready entry; in one step it registers an empty outbox and reads `snapshot_ops` of the entry's view, as the route does under one lock. It receives `Snapshot`, each snapshot op, `Ready`, then one `take` of its outbox per message. It lags by not receiving, so the outbox coalesces; it drops at any point and reconnects with the same fold. A mirror applies only the ops the reader's fold returns to a plain map.

Properties, judged on every state:

- `CONVERGED`: **once everything drains, the reader's view is the table.** Drained means the subscription is live with no change waiting and the reader is connected and ready with nothing waiting. Then each decodable row is shown, no absent key is held, and each undecodable key is marked incomplete holding the last good row the reader saw (the entry's whenever the entry has one).
- `MIRRORED`: the mirror equals the reader's view, so the ops `apply` returns are enough to stay equal.
- `NO_EMPTY_FLASH`: a ready, non-empty reader view never turns empty unless the table emptied since the reader last drained holding rows. A lagging reader may replay an empty table it missed; no reconnect shows an empty Cluster.
- `NO_WRONG_DELETE`: no fold returns a delete for a key the table holds and has never deleted, so an undecodable row is never delivered as a delete.
- `NOT_REFUSED`: neither fold returns a `RowsError`.
- `DRAINS`: a state with nothing left to do is drained.

## Run it

```
cd core && cargo test -p ployz-verify runtime_rows -- --nocapture --test-threads=1
```

About 25 s for the two full checks on a warm build (1,260,931 states for two keys, 691,436 for three keys); the whole module about 165 s, since the guard and edge tests walk the state space on one thread to print the shortest path. One test thread keeps each story under its test's name. CI runs it in the workspace nextest, so a red model blocks the PR.

The run is green when all six tests pass. Read them as three groups:

- **Where the design holds.** `the_reader_converges_through_resnapshots_and_reconnects` (two keys, three writes, one subscription drop, one reader drop) and `the_reader_converges_over_three_keys_and_two_reconnects` (three keys, two writes, two reader drops) check every property and every `sometimes`: the subscription drops mid-snapshot, a sweep deletes a key lost while it was down, a change makes a row undecodable, the reader drops mid-snapshot, a reconnecting reader shows its rows while the new snapshot streams, a lagging reader takes a coalesced outbox, the reader drains holding an undecodable key's last good row, and the table empties with the reader's view. A `sometimes` never reached fails here, so a property passing beside it proves nothing.
- **The guards.** Each sets one `Broken` flag and expects a property to fail, printing the path. `the_sweep_must_list_undecodable_keys` lists only decoded keys in the sweep and breaks `NO_WRONG_DELETE`. `a_resnapshot_needs_its_sweep` skips the sweep and breaks `CONVERGED`. `the_reader_keeps_its_fold_across_reconnects` starts a fresh fold on connect and breaks `NO_EMPTY_FLASH`. One going green means the guard no longer earns its keep, or the model lost the path that shows it.
- **The documented edge.** `a_reader_keeps_a_row_from_before_a_delete_when_the_key_returns_undecodable` prints the path below under "What the design accepts".

## Read a counterexample

A failure prints the property, the model's flags and a numbered story; the last row is the broken state:

```
 8. producer: end-of-snapshot -> Ready on the first snapshot, else Rows(view.unlisted(listed)), which deletes a key
    table k0=- k1=? | subscription live (0 changes waiting) | entry {} | reader off {} (not ready) mirror {}
```

`table` is the replicated table (`-` absent, `?` undecodable). `subscription` is down, mid-snapshot with rows to go, or live with changes waiting. `entry` and `reader` are the folds' views, as `{k0=A k1=-?}`: a trailing `?` marks an incomplete key, `-` a key with no row; `(not ready)` means no `Ready` yet. The reader's connection shows its snapshot messages to go and its outbox. A test that fails inside `assert_properties` prints raw actions; to see the rows, call `harness::breaks` with that model in a scratch test.

## Real bug or model error

A counterexample is a lead. Confirm each step against the code it names before calling it a bug.

- If a step does something the code cannot, fix the model and say so. The usual suspects: the reader reading the entry's view and registering its outbox in two steps (the route must do both under one lock), the producer sending `Snapshot` again on a re-snapshot (the design re-reads one table into `Rows` and sweeps), and `listed` missing keys the snapshot delivered.
- If every step matches the code, it is a finding in `runtime_rows.rs` or the producer. Fix the reducer minimally, add a regression case to `runtime_rows_tests.rs`, and keep the property as it is.

## What the design accepts

A key the table deletes and then writes undecodable while the reader is away reaches the entry as a delete and then an incomplete mark with no row. The reader's new snapshot carries only the mark, and `Ready` fills the row from the reader's current rows, so the reconnected reader keeps the row from before the delete, marked incomplete, while the entry and any reader that stayed connected hold the mark with no row. The snapshot cannot tell a key the entry never decoded from one it lost. `CONVERGED` holds the reader to the last good row it saw, so this passes; if two readers must agree on it, `Ready` would need the entry to say which incomplete keys it holds a row for.

## Keep the model in step

When a change alters the producer, the route or the hub's fold:

1. Update the matching `Action` and its arm in `step`, and the `reads_as` line that prints it.
2. If the change adds a guard, add a `Broken` flag that removes it and a `breaks` test naming the property it keeps.
3. If a property's meaning changes, change its text and say why in the PR body. Narrow a property only when the code is right and the property was wrong about the design.
4. A change to `runtime_rows.rs` needs no model change unless it changes the interface: the model calls it.

## Bounds and blind spots

Bounds: one row kind (certificates), two or three keys, two decodable values, two or three writes, one subscription drop, one or two reader drops, one subscriber, one snapshot op per message. Out of scope: other row kinds, the Machine view and its telemetry, batching at 1 MiB, several subscribers, an entry restart or a reader switching entries, the `at` timestamps, Corrosion's matcher (covered by the parity test against base tables), and decoding itself. The property test `a_reader_converges_on_the_source_through_any_walk` in `runtime_rows_tests.rs` covers longer random walks of the fold alone.

## Coverage

- `core/crates/ployz-core/src/domain/runtime_rows.rs`: called, not copied.
- The producer and the route as PLOY-96 designs them; when ployzd's producer and the Cloud hub land, reread them against `step` and add their files here.

Sync commit: `4c45011f14`, the `runtime_rows.rs` this model was checked against.
