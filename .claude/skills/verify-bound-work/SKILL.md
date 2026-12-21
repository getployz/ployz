---
name: verify-bound-work
description: Model-check ployzd's registry of work a management key started on a Machine (an exec, a tunnel, a Build, a Build Grant's push) against the key changes that end it - Tie::hold, Bound::stopped with what its holder last saw, Bound::unconfirmed with or without a recheck that may own the Tie, a Bound dropped, BoundWork::end_unheld waiting and rechecking, and the registry dropping what a change took out only after its lock - with the Stateright model in core/crates/ployz-verify/src/bound_work.rs. Use when a change touches Entry or Seen (ended, hold, release, untie, end, confirm, settled, unconfirmed) in core/crates/ployz-decide/src/bound_work.rs, BoundWork, Tie, Bound, Binding, Locked or end_unheld in core/crates/ployzd-core/src/machine/local_machine/bound.rs, commit_manifest in core/crates/ployzd-core/src/management/build_grant.rs, or adds a sighting a look can report.
covers:
  - core/crates/ployz-decide/src/bound_work.rs: Entry, Seen, ended, bound, is_ended, holders, doubts, hold, release, untie, end, confirm, settled, unconfirmed
  - core/crates/ployzd-core/src/machine/local_machine/bound.rs: BoundWork, Tie, Bound, Binding, Locked, hold, stopped, unconfirmed, end_unheld
  - core/crates/ployzd-core/src/management/build_grant.rs: commit_manifest
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify bound work

The model in `core/crates/ployz-verify/src/bound_work.rs` follows one piece of work through the registry's own `ployz_decide::bound_work::Entry`, and asks `Seen::ended` which sightings count as evidence the work ended. What the world lets a look see is the model's own statement, `possible`: a sighting of an end only once the work ended, and any doubtful sighting (an exit code, not running, a 404, a failed read, a busy slot) at any time.

The work starts pending (Docker may run it at any time, outside every lock), acts, and stops, seen or not. Its holders take Bounds through `Tie::hold` and let each go with `Bound::stopped` (no recheck), `Bound::unconfirmed` (with or without a recheck, and a recheck may take the Tie as a Build Grant's manifest recheck does in `commit_manifest`), or a drop. Up to two key changes end the work (`BoundWork::end_unheld`): each waits for every Bound or its deadline, runs the rechecks on what a look sees then, and reports the work while unconfirmed.

Properties:

- **A clean key change leaves the work stopped.** A key change that reports nothing leaves the removed key's work acting nowhere and unable to start. Harm: an exec, tunnel or Build keeps running for a key that was removed, and nobody is told.
- **No re-entry.** No destructor waits for the registry's lock while its own key change holds it. Harm: the key change never returns and holds the key-change locks forever.
- Seven `sometimes` rows: a clean wait, a report of work still acting, a later change clearing an earlier report, a doubt left before the change, work Docker hasn't started yet, work its holder said stopped on a false sighting reported anyway, and a cleared doubt that owned the Tie letting it go.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^bound_work::/)'
```

Green is all ten tests passing, each in under a second. `a_clean_key_change_leaves_no_work_acting` checks the shipped registry (2648 states) and every row. The other nine each turn on one flaw of an earlier registry (`Broken`) and expect the shortest path to a clean key change while the work acts or may start, or, for the last, to the deadlock:

| Test | Flaw | Round |
| --- | --- | --- |
| `the_last_tie_going_must_not_take_a_doubt_with_it` | `untie_forgets` | 1 |
| `a_key_change_must_leave_unconfirmed_work_for_the_next` | `end_extracts` | 1 |
| `a_dropped_bound_is_no_evidence_its_work_ended` | `drop_is_evidence` | 1 |
| `an_exec_not_running_without_an_exit_code_may_not_have_started` | `pending_ends` | 2 |
| `an_exec_docker_forgot_may_still_run` | `forgotten_ends` | 2 |
| `a_look_that_failed_is_no_evidence` | `unchecked_ends` | 2 |
| `a_busy_build_slot_is_no_evidence_its_build_ended` | `busy_ends` | 2 |
| `an_exit_code_docker_reported_is_no_evidence_the_command_ended` | `exit_code_ends` | 3 |
| `a_cleared_doubt_drops_the_tie_it_owns_only_after_the_lock` | `drops_under_lock` (breaks no re-entry) | 3 |

Each test's doc comment tells the real run it replays. `Stopped(seen)` leaves a doubt with no recheck, as `Bound::stopped` does since df4e9be1c9; the model gave it one until this skill was written.

## Read a counterexample

Each numbered line is a state (the entry, the phase, Bounds and Tie, changes, clean, reported, deadlocked), then the action taken from it. Confirm each action against the function it names: `Hold` is `Tie::hold`, `Stopped(seen)` is `Bound::stopped`, `Unconfirmed` is `Bound::unconfirmed`, `Change` and `Finish` are `end_unheld`. A step the code can't take is a model error. Fix the model and say so; never weaken a property to turn a run green.

## Keep it in step

- A new `Seen` variant: `Seen::ALL` brings it in, and `possible` must say when a look can make it. Saying it can only follow an end is a claim about Docker or the kernel; cite it.
- A change to when the registry forgets, ends, confirms or settles an entry goes in `Entry`, which the model calls. A change to who holds the lock when a destructor runs goes in `next_state`'s `Finish` arm.
- A flaw found later: add it to `Broken` with a test that expects its counterexample.

## Bounds and blind spots

Bounds: one piece of work, at most two Bounds at once, three taken in all, two key changes.

Left out:

- more than one piece, and how work of other keys shares the registry;
- a recheck that runs while Bounds still go: the model runs rechecks only at `Finish`;
- a key change that fails before it ends work;
- which key changes end which work: `holds_full` decides, and the model takes every change as ending this work.
