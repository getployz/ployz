---
name: verify-runtime-rows
description: Model-check `ployz.runtime.changes.v1` end to end (the owner publishing complete snapshots through writes, unreadable keys and a roster change; the entry's feed calling RuntimeRows::publish per subscriber, paging, refusing a snapshot over RuntimeLimits, failing on a roster change and being cut; a reader that keeps one fold across reconnects, with the same limits, and the mirror of the ops it returns) with the Stateright model in core/crates/ployz-verify/src/runtime_rows.rs, which calls the real fold. Use when a change touches core/crates/ployz-core/src/runtime_rows.rs (RuntimeRows::apply, publish, with_limits, ready, view; RuntimeLimits, RUNTIME_LIMITS; rows_pages; RuntimeView::snapshot_ops, diff, keys, incomplete), ployzd's feed in core/crates/ployzd-core/src/runtime_changes.rs (the delivery deadline, the roster check, the refusal status), or a reader's fold of the changes stream.
covers:
  - core/crates/ployz-core/src/runtime_rows.rs: RuntimeRows, RuntimeRows::apply, RuntimeRows::publish, RuntimeRows::with_limits, RuntimeRows::ready, RuntimeRows::view, RuntimeLimits, RUNTIME_LIMITS, rows_pages, RuntimeView::snapshot_ops, RuntimeView::diff, RuntimeView::keys, RuntimeView::incomplete
  - core/crates/ployz-sdk/src/lib.rs: RuntimeChangesStream, Client::runtime_changes
  - core/crates/ployzd-api/src/machine_api/local.rs: runtime_changes
  - core/crates/ployzd-core/src/runtime_changes.rs: feed
  - dashboard/src/modules/runtime/ployz.server.ts: RuntimeRowsFold, wrapClient
  - dashboard/src/modules/runtime/runtime-hub.server.ts: makeRuntimeHubs
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify runtime rows

The model in `core/crates/ployz-verify/src/runtime_rows.rs` explores every interleaving of the owner's snapshots, one stream from the entry and one reader. It calls the real fold from `ployz-core`: `RuntimeRows::publish` for the stream's framing and refusal, and `RuntimeRows::apply`, `ready` and `view` for the reader. A change to those rules changes the explored states. The stream around `publish` (one-slot channel, roster check, cut, end after a refusal) is a hand copy of `feed` in `ployzd-core/src/runtime_changes.rs` and drifts unless you keep them in step.

- **The owner**: certificate rows under two keys, each absent, one of two rows (`A`, `B`), or unknown (not read), keeping the last row it read. Each write or roster change publishes a complete snapshot. A roster change makes the last key unknown with no row. In `produce`, a change in the certificate service's status is one more write, and a stopped service writes its rows absent.
- **The stream**: takes the newest snapshot and calls `publish` on the rows its reader was sent, one op per page. A change that fits one page goes as one `Rows`; the first delivery and a change over several pages go as `Snapshot`, pages, `Ready`. A snapshot over the stream fold's `RuntimeLimits` is refused before any message and the stream ends. Before each message it fails if the roster changed. It is cut at any point, and a new stream starts from a new fold.
- **The reader**: one `RuntimeRows` with the same limits across every stream, as the SDK's `RuntimeRows` keeps it for Cloud's runtime hub. A mirror applies only the ops its fold returns.

Properties, judged on every state:

- `WHOLE`: a reader that has shown rows shows only a whole owner snapshot.
- `CONVERGED`: once everything drains, the reader's view is the owner's newest snapshot.
- `MIRRORED`: the mirror equals the reader's view.
- `NOT_REFUSED`: the reader's fold never returns a `RowsError`, so an honest entry never sends what the reader refuses.
- `BOUNDED`: the reader never holds more rows than its limits.
- `DRAINS`: a state with nothing left to do is drained.

## Run it

```
cd core && cargo test -p ployz-verify runtime_rows -- --nocapture --test-threads=1
```

CI runs it in the workspace nextest, so a red model blocks the PR.

- **Where the design holds.** `the_reader_shows_whole_owner_snapshots_through_cuts_and_owner_changes`, `the_reader_recovers_through_two_cuts` and `a_snapshot_over_the_limits_ends_the_stream_and_keeps_the_last_view` (a one-row budget) check the properties and their `sometimes`. A `sometimes` never reached fails, so a property passing beside it proves nothing.
- **The guards.** Each sets one `Broken` flag and expects a property to fail, printing the path: `delta_pages` and `commit_partial` and `fresh_fold` break `WHOLE`, `resume_sent` breaks `CONVERGED`, and `unlimited_entry` breaks `BOUNDED`: a reader bounds only what it stages, so the entry must refuse an oversized view itself, live changes included. One going green means the guard no longer earns its keep. The roster check has no flag: with it removed every `always` property still holds and only the `sometimes` "the owner changes under a message and the stream ends" goes unreached, since the model never sends a stale roster's rows as the new roster's.

## Read a counterexample

Each row is the action, then the owner's newest snapshot and roster, the stream (snapshot taken, message on the wire, messages to send, `failed`) and the reader's view, as `{k0=A k1=-?}`: a trailing `?` marks an incomplete key, `-` a key with no row. `(not ready)` means no `Ready` yet, `staging` a snapshot open.

## Real bug or model error

A counterexample is a lead. Confirm each step against `feed` and `runtime_rows.rs` before calling it a bug. If a step does something the code cannot, fix the model and say so. If every step matches, fix the code minimally, add a case to `runtime_rows_tests.rs`, and keep the property.

## Bounds and blind spots

One row kind, two keys, two values, two or three writes, one roster change, one or two cuts, one reader, one op per page, a byte budget left unlimited in the model. Out of scope: byte limits (covered by `a_snapshot_over_the_budget_is_dropped_whole_and_the_last_view_stays` in `runtime_rows_tests.rs`), real paging at 1 MiB, the delivery deadline's clock, several subscribers, and the `at` timestamps. `a_reader_converges_on_the_entry_through_any_walk` covers longer random walks of the fold alone.
