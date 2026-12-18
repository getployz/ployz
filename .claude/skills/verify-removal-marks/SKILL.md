---
name: verify-removal-marks
description: Model-check the Config Store's removal mark lifecycle (remove, sweep, cancel and restore, Trash and its deadline, Delete now, pull-request close, the removal Deployment ending) on Postgres and SQLite with the Stateright model in core/crates/ployz-verify. Use when a change touches core/crates/ployz-store/src/removal/ (due.rs sweep, settle, finish, close; mark.rs unfinished, of, save, trash, finish, expire; mod.rs cancel_removal, delete_now, stop), the mark SQL spliced into pull_request/, the row locks and purge in scope.rs, on_servers and ran in deployment/history.rs, the Deployment record path in deployment/lifecycle.rs and deployment/record.rs, the transaction isolation in storage/pg.rs or storage/sqlite.rs, or Cloud's sweep triggers in dashboard/src/modules/config-store/.
covers:
  - core/crates/ployz-store/src/automation.rs
  - core/crates/ployz-store/src/deployment/history.rs
  - core/crates/ployz-store/src/deployment/lifecycle.rs
  - core/crates/ployz-store/src/deployment/record.rs
  - core/crates/ployz-store/src/deployment/status.rs
  - core/crates/ployz-store/src/pull_request/mod.rs
  - core/crates/ployz-store/src/pull_request/preview.rs
  - core/crates/ployz-store/src/removal/due.rs
  - core/crates/ployz-store/src/removal/mark.rs
  - core/crates/ployz-store/src/removal/mod.rs
  - core/crates/ployz-store/src/scope.rs
  - core/crates/ployz-store/src/storage/mod.rs
  - core/crates/ployz-store/src/storage/pg.rs
  - core/crates/ployz-store/src/storage/sqlite.rs
  - dashboard/src/modules/config-store/store-deployment.inngest.ts
  - dashboard/src/modules/config-store/store-github.inngest.ts
  - dashboard/src/modules/config-store/store-pull-request.server.ts
sync: 968b807846e9ff3cc14904f469b2e24c833a8c40
---

# Verify removal marks

The model in `core/crates/ployz-verify/src/removal_marks.rs` explores every interleaving of one Environment's removal mark on the Config Store: its removal Deployment ending on the Servers, the sweep that moves the mark to Trash or finishes it and purges the Environment, the cancel (a restore, from Trash) that turns it into a tombstone, Delete now, a pull-request close that settles it, and the clock running past the mark's `deletes_at`. Each actor is one `Storage::write` transaction, and each of its steps is one SQL statement or one row lock of the function it copies. Postgres runs them at READ COMMITTED: a statement reads what is committed when it runs, a row update waits for the transaction holding the row, and a copy read earlier stays stale. SQLite takes the write lock at `BEGIN IMMEDIATE`, so there each transaction runs whole. Nothing calls the real Store; the model is a hand copy, and drifts unless you keep it in step.

The property, in one sentence: **a cancel that returned success keeps its Environment**. Once `cancel_removal` commits, the mark stays `cancelled` (never `removed`, never back in Trash) and the Environment row is never purged. The harm when it breaks: a person cancels a removal or restores from Trash, the Store says it worked, and the next sweep deletes the Environment anyway, or puts it back in Trash to be deleted later, with its Services, Volumes and history.

With Trash on (Cloud sent `Trusted.trash`, so the mark has a `deletes_at`), two more hold: **Trash keeps its target until its time is up or Delete now**, so nothing a person can still restore is purged, and **a restore returns success only while its time in Trash isn't up**, so a target the sweep may already be deleting for good never reads as restored.

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features --locked -E 'test(/^removal_marks::/)' --no-capture
```

Under a second of nextest time warm; the crate takes a few minutes cold because it builds the ployz CLI it depends on. PR CI does not run it: the workspace nextest excludes `ployz-verify`, and only the `models` job in `.github/workflows/main.yml`, on its scheduled and dispatched runs, runs the whole crate with the opt-levels above. Run it yourself before a PR that touches the covered code.

The run is green when all eleven tests pass. Read them as two groups:

- **Where the code holds.** `trash_keeps_its_target_until_its_time_is_up_and_a_restore_keeps_it` runs the sweep, a close, a restore, Delete now, the runner and the clock together with Trash on (about 6,200 states): the sweep moves a `removing` mark to `trashed` only `WHERE state = 'removing'` while its copy says Trash keeps the target, and otherwise to `removed` only from `removing` or `trashed` and once `deletes_at <= now`, purging only when a row moved. `a_conditional_save_in_finish_keeps_a_committed_cancel` runs the same without Trash (about 480 states). `a_close_reads_the_mark_under_the_member_lock_and_keeps_a_cancel` (a close alone never undoes a cancel, because it reads the mark under the Environment lock), `sqlite_runs_each_transaction_whole_and_keeps_a_cancel` and `sqlite_runs_each_transaction_whole_and_keeps_trash` (SQLite cannot race) check narrower setups. Each prints a state count and checks every property and every `sometimes`. A `sometimes` that is never reached fails here: the model can no longer reach that outcome, so a property passing beside it proves nothing.
- **The guards.** `finish_needs_its_conditional_save`, `close_needs_its_tombstone_check`, `cancel_needs_the_environment_lock`, `finish_needs_its_deadline`, `trash_needs_its_conditional_save` and `restore_needs_its_deadline_check` each drop a guard (a `Broken` flag) and expect a property to fail, printing the path. One of those going green-to-red means a guard no longer earns its keep, or the model lost the path that shows it. `finish_needs_its_conditional_save` is the finding below, kept out by the fix.

## Read a counterexample

A failure prints the property name, the model's flags, and a numbered story. Each row is one statement in the code's words, with the committed rows and the held row locks once it ran, for example:

```
 2. Sweep: mark::unfinished reads every `removing` or `trashed` mark, under no lock (removal/due.rs sweep)
    mark=Removing deletes_at=Some(Kept) late=false environment=present removal=Applied held: project=free environment=free mark=free cancelled=false
```

`mark` is the committed `config_removal_mark.state`; `deletes_at` its deadline (`Kept` as `remove()` set it, `Now` once Delete now's `mark::expire` committed, `None` without Trash); `late` whether the clock has passed a `Kept` deadline; `environment` says whether the `config_environment` row still exists; `removal` is the removal Deployment's status as `on_servers` reads it; `held` names who holds each row from its update to its commit; `cancelled` flips once `cancel_removal` returned success. `Record(status)` is the runner's `deployment::record` ending the removal Deployment with that status, one step because it takes the Project lock before anything else. `Expire` is the clock passing the mark's `Kept` deadline, at most once. `Whole(actor)` is a SQLite transaction running start to end.

Write the story out in the Store's words before deciding anything: which transaction read the mark, under which lock, and what had committed by then. A test that fails inside `assert_properties` prints the raw `Path[n]` of actions instead; to see the rows, call the module's `breaks` helper with that model in a scratch test, which prints the story.

If a picture would help, the pstack `/statechart` skill draws how a model moves between states and tells each shortest failing path in plain words. Refer to it by name; its commands change between releases.

## Real bug or model error

A counterexample is a **lead**, not a verdict. Confirm each step of the story against the function it names before calling it a bug. Each `Step` variant's doc comment names its file and function.

- If a step does something the code cannot, fix the model and say so. The usual suspects: a lock the model skips (`holder` decides which steps wait), a read the model takes from committed state where the code reuses a copy (or the other way round: `Decide` and the restore's deadline check judge the copy the transaction read, `SaveRemoved` the committed row plus the transaction's own `mark::expire`), and `records`, which lets the runner end the removal Deployment only while the Project row is free.
- If every step matches the code, it is a finding. Report it in plain words with the path. Keep the property and the model as they are; weakening either to go green hides the bug.

The finding this model was built on, now fixed: `removal::sweep` reads every `removing` mark with `mark::live` under no lock. `settle` then takes the Environment row, and `finish` used to save the copy it read as `removed` through `mark::save`'s unconditional upsert, and purge. A `cancel_removal` that took the Environment row first and committed `cancelled` in between was overwritten, and the Environment it had just kept was deleted. SQLite cannot reach this: both transactions take the database write lock at `BEGIN`. The window on Postgres was real: Cloud sweeps right after an applied removal Deployment ends and every hour, with no lock around user commands. `a_sweep_queued_behind_a_cancel_keeps_the_environment_*` in `core/crates/ployz-store/tests/removal.rs` reproduced it on the real Store. `mark::State` now has no `removed`, so `mark::save` cannot write it, and `mark::finish` moves a mark there only from `removing`. `finish_needs_its_conditional_save` sets `Broken::finish_saves_unconditionally` and prints the old path.

## A break that stays green

Guards overlap, so removing one can leave every property holding. Before calling a guard dead, rerun with a neighbouring `Broken` flag set too. Two pairs overlap here:

- `close_needs_its_tombstone_check` sets `finish_saves_unconditionally` as well. With `mark::finish` intact, a close past a tombstone moves nothing and purges nothing, so the property holds. The check still earns its keep in the code, where a close past a tombstone would also cancel the Branch's Deployments and list it due, which this model does not cover.
- `finish_needs_its_deadline` drops both the `deletes_at > now` check on the copy and the deadline in `mark::finish`'s `WHERE`. Either alone keeps the property: a copy's deadline only ever moves earlier than the row's (Delete now sets it to now), so a copy that says the time is up agrees with the row, and the `WHERE` condition holds on its own against any copy.
- `cancel_needs_the_environment_lock` runs on the fixed `finish`. With the upsert, the sweep breaks the property on its own, so the cancel's lock shows its worth only once `finish` is fixed. That is why the conditional `finish` is not the whole guard: the cancel must still lock the Environment, or it commits `cancelled` over a purge.

## Keep the model in step

When a change intentionally alters the lifecycle (a new guard, a new statement, a reordered lock, a new caller of `finish`), change the model in the same PR:

1. Update the matching `Step`, the program constant (`SWEEP`, `CLOSE`, `CANCEL`, `DELETE_NOW`), or `step`'s arm, citing the file and function it copies.
2. If the change adds a guard, add a `Broken` flag that removes it and a `breaks` test naming the property it keeps. A guard with no failing variant is untested.
3. If the change fixes a finding, flip its finding test into a `Broken` flag that restores the old code and a `breaks` test, as `finish_needs_its_conditional_save` did. Do not delete it: its printed path is the record of what the fix keeps out.
4. If a property's meaning changes, change its text and say why in the PR body. Narrow a property only when the code is right and the property was wrong about the design.
5. Move the header's `sync:` forward only after you confirmed each covered function still reads as the model says.

## Bounds and blind spots

Bounds: one Project with one Environment target, one mark, one removal Deployment that starts `Running` or already `Applied` (with Trash, also a mark already `trashed` over an `Applied` one), one sweep, one close, one cancel, one Delete now, each running at most once, the runner ending the Deployment once, and the clock passing the deadline once. The sweep reads its marks before taking any lock, the stalest copy the code could hold; the code reads them again under the member locks, so the model covers more than the code allows. The runner ends a `Running` removal `Applied`, and a `Cancelling` one either `Applied` (its run succeeded) or `Cancelled` (it failed), as `record` and `end` do; so a cancel can return success while the removal still applies on the Servers. A `Running` removal that ends `Failed` is out of bounds: the Environment stays on the Servers, and no finisher gets past `on_servers`. Three row locks: the Project, the Environment, the mark. No lock timeout: a transaction waits as long as it takes, where Postgres gives up after ten seconds and the write fails.

Out of scope: a Project-target mark and its member Environments (and so a restore of an Environment under a trashed Project, which `cancel_removal` refuses), a Deployment cancel that stops a `removing` mark (`removal::cancel`, which never stops a `trashed` one), Organization removal deleting what is in Trash, the previews of a Project in Trash, two sweeps side by side, a `remove()` run again after a cancel, a push or a reopened pull request that clears the tombstone and a later close that marks the Environment again, a queued removal Deployment that never claimed, Cloud admitting what the sweep lists as due, the runner's own row lock on the Deployment, the `evidence` and `accepted` columns the same upsert overwrites, `clear_tombstone` on the next `remove()`, pull-request idle closes, and the Store's change log. A green model says nothing about them; cover them with the removal tests in `core/crates/ployz-store/tests/removal.rs`, on Postgres with `PLOYZ_STORE_TEST_POSTGRES` set.

## Coverage

Each model step is a copy of code at the sync commit. Reread these when a diff touches them:

- `core/crates/ployz-store/src/removal/due.rs`: `sweep` and its re-read of each mark, `settle`, `finish` and its `deletes_at > now` choice between `mark::trash` and `mark::finish`, `close` and its early return on any mark but `removing`.
- `core/crates/ployz-store/src/removal/mark.rs`: `unfinished` and `UNFINISHED`, `of`, `save` and its `ON CONFLICT` update, `trash` and its `WHERE state = 'removing'`, `finish` and its `WHERE state IN ('removing', 'trashed') AND (deletes_at IS NULL OR deletes_at <= now)`, `expire`, and the helpers other modules call: `unmarked`, `untrashed` and `removing`, which return SQL they splice into reads and write nothing.
- `core/crates/ployz-store/src/removal/mod.rs`: `cancel_removal` and its deadline refusal, `delete_now` and its refusal of all but `trashed`, `stop`, `trash_seconds`.
- `core/crates/ployz-store/src/scope.rs`: `environment`, `lock`, `lock_all`, `lock_project`, `lock_id`, `owned`, `load_by_id`, `purge`.
- `core/crates/ployz-store/src/deployment/lifecycle.rs`: `cancel`.
- `core/crates/ployz-store/src/deployment/record.rs`: `record`, its Project lock before anything else and its `Applied`/`Failed` choice (`Applied` also for a run that went live and its cancel stopped cleanly), `end` and its `(Cancelling, Failed)` to `Cancelled` mapping for a run that never went live (one that went live ends `Failed`, which the model folds into `Cancelled`: both leave the Environment on the Servers).
- `core/crates/ployz-store/src/deployment/history.rs`: `in_flight`, `last_ran`, `on_servers`, `ran`.
- `core/crates/ployz-store/src/deployment/status.rs`: `in_flight_sql` and `IN_FLIGHT`, which decide what `in_flight` finds.
- `core/crates/ployz-store/src/storage/mod.rs`: `Storage::write`, one transaction per actor.
- `core/crates/ployz-store/src/storage/pg.rs`: `begin` and its READ COMMITTED level, `TIMEOUT`.
- `core/crates/ployz-store/src/storage/sqlite.rs`: `transaction` and its `TransactionBehavior::Immediate` for writes.
- `core/crates/ployz-store/src/pull_request/mod.rs`: the call to `removal::close` when a pull request closes, `sweep` locking each settling Project and member before `removal::sweep`, `mark::clear_tombstone` when it reopens, and `mark::unmarked`.
- `core/crates/ployz-store/src/pull_request/preview.rs`: `live`, which splices `mark::unmarked`, and its calls to `removal::close`: `reconcile` closing a preview that no longer fits (`unfit`, which also closes one whose preview rule ended), `open_one` closing a failed preview before it deploys again, and a person closing one preview.
- `core/crates/ployz-store/src/automation.rs`: its call to `mark::clear_tombstone` when a push brings back a Branch whose removal someone cancelled.
- `dashboard/src/modules/config-store/store-github.inngest.ts` and `store-deployment.inngest.ts`: when Cloud sweeps (hourly, when a write asks for a sweep, and right after an applied removal Deployment ends), through `sweepStore` and `sweepStores` in `store-pull-request.server.ts`.

The header's `sync:` commit (`main`) is the tree each function above was reread against. Code in the list above that changed after it has not been rechecked.
