---
name: verify-stop-first-restore
description: Model-check a stop-first Deploy run's hand-off of an old copy on its owner (the mark written with the Held write, the run's tagged stop, its create and its In) and the owner's Restore of that run (the durable run refusal under the Service's claim, the wait for the create lock, the handoff::next loop that removes the replacement, starts the old copy and routes it, the boot pass's resume) against late steps of a dead run, a resent create, a rollback, a person's stop and start, and a daemon crash, with the Stateright model in core/crates/ployz-verify/src/stop_first_restore.rs. Use when a change touches core/crates/ployz-decide/src/handoff.rs, ployzd's machine/local_machine/restore.rs, the handoffs or refused_runs tables in docker/spec_store.rs, restored_start, Leaving, Departure, stop_copy or hold_stopped in container.rs, the Held or Restore writes in rotation.rs, or the handoff and run fields the client sends from deploy/exec/stop_first.rs and cleanup.rs.
covers:
  - core/crates/ployz-client/src/deploy/cleanup.rs
  - core/crates/ployz-client/src/deploy/exec/start.rs
  - core/crates/ployz-client/src/deploy/exec/stop_first.rs
  - core/crates/ployz-decide/src/handoff.rs
  - core/crates/ployzd-core/src/docker/lifecycle.rs
  - core/crates/ployzd-core/src/docker/mod.rs
  - core/crates/ployzd-core/src/docker/spec_store.rs
  - core/crates/ployzd-core/src/machine/local_machine/container.rs
  - core/crates/ployzd-core/src/machine/local_machine/restore.rs
  - core/crates/ployzd-core/src/machine/local_machine/rotation.rs
sync:
---

# Verify stop-first restore

The model in `core/crates/ployz-verify/src/stop_first_restore.rs` explores one Service on one Machine. O is the old copy, In and running, or Pending and running, which R stops without holding. Run R replaces it stop-first: it holds O (marking the hand-off with N's slot), stops O, creates and starts N in its slot, routes N, then retires O; or it rolls back after the create or the In. Any step lands late or never, so a dead run, a slow run and a resent step all look alike. A Restore of R may be asked once or twice and its caller may stop waiting, R's create may be resent after the refusal, another run's create may land a running copy in R's slot for R to adopt, a newer run may take O Out and adopt R's Pending N after the refusal, a person may stop O and start it again (a start no run sends, which may be a Move's holding the switch), and the daemon may crash twice anywhere and resume refused marks at boot. Every fence calls the real `RunEffect::fenced_run`, and every start or In builds its effect with `RunEffect::bring_up`, which fences the run the want is sent by and uses the creation label only for a start no run sends of a Pending copy. Every rotation move calls `CopyRotation::edge`, every end of a mark by a write `handoff::ends_handoff`, and every Restore step `handoff::next`.

The properties, in one sentence each:

- O and N never run at once, unless a person started O.
- No Held, stop, create, start or In of R lands after R's refusal.
- A mark of a refused run always has a Restore working on it, or a boot that resumes one.
- A Restore takes at most four steps per copy.
- No start holding the switch waits on a Restore whose start of O waits for the switch.
- A Restore never removes an N after a newer run took O Out.
- No Restore starts or routes O after a person's stop of it.
- No Restore acts unless someone asked for one.
- A Restore ends Restored only with O In and running, and with no Pending N left.

Each `sometimes` is reached: a Restore that brings back an O the run stopped, one a crash cut off that ends Restored after the boot, one that keeps an In N, one released by a person's stop, one that fails on O's health, one that removes a running Pending N, one that takes out an N the rollback held, a draining stop refused, a create refused at admission, N's start refused after an admitted create and after an adopted resend, a resend after the refusal that adopts the N R held and is refused, R's In of O refused after a person stopped O, a Restore whose caller stopped waiting that ends Restored, R's In of an N another run made refused, R's restart of a Pending O refused, a person's start after the refusal that brings back the O they stopped, a start no run sends refused at once while a Restore is open, and a Restore that ends Released and leaves N after a newer run took O Out.

## What each step copies

The run's steps, as `ployz/src/deploy/exec/stop_first.rs` and `start.rs` send them. A start of an existing copy names the run in `ContainerWant::Running`'s `run`, and a create in the new copy's `deployment_id`; `converge_now` and `route_in` take the acting run from there through `acting_run` and carry it to the start and to the In write:

- **Hold O** with N's slot: a Held write under the Service's claim that marks the hand-off in the same transaction (`rotation.rs` `write` with `HandoffWrite::Mark`, `spec_store.rs` `set_rotation_from`). A Held write O already meets marks nothing.
- **Hold O** applies only to an In O; a Pending O is only stopped.
- **Stop O**, tagged with R (`StopBy::Run`): the drain, then `Leaving::leave` and Docker's stop under the claim (`stop_checked`). A stop already draining when a Restore starts is checked after.
- **Create N**: the fence under the create lock on the acting run (`create_and_start`) and on N's label (`create_with_admission`'s admission), Docker's create, then N's start under the Service's claim (`restored_start`, which takes the `ServiceTurn` and fences R, the run the create names), all under the lock. A create that finds N already made adopts it and skips the admission; its start goes through `start_container`, fenced on R the same way, and one already running skips the start, so only the In write fences it.
- **In N**, sent by R. Then O retires: **Out O** expecting `Held(R)`, then **Gone O**.
- Or a rollback after the create or the In: **Gone N** with no drain; an N that is In is then **Held** (no mark) and **stopped** for R; then **In O**, sent by R, which starts O and routes it, fenced on R although an earlier run made O. A Pending O is started again instead, by a Pending start sent by R. A refused Stop O puts O back the same way.

A Restore (`restore.rs`) runs in a task of its own that outlives the caller: R's refusal under the Service's claim with a read of the marks, then, as the daemon's Operator, a wait for the create lock, then per marked copy a loop of `handoff::next` reads and one step each, under its own claims: take out an N R holds (`take_out_replacement`, expecting `Held(R)` and rechecking the mark), remove N (a Gone through `converge_now` with the hand-off as `replaced`, so `Departure::Replaced` rechecks the exact mark at the withdrawal, under the stop's claim after the drain, and under the removal's claim), start O (`start_handed_off`, rechecking the mark and the empty slot under the claim), O's health outside any claim, then O's In write (`HandoffWrite::WhileHandedOff`, rechecking `Held(R)` and the mark). An N that is In, or that another run holds, is kept. A failed step, or the same step twice, ends it `Failed`, and `end_handoff` deletes the mark. A person's stop of O (`ployz service stop`, `StopBy::Person`) ends the hand-off under the claim in `Leaving::leave`; `stop_copy` sends a copy it finds `AlreadyStopped` through `hold_stopped` for the same check. The boot pass (`resume_restores`) resumes a Restore for each mark whose run is refused. A person's start (`ployz service start`, a `Running` want no run sends) of a copy `Held(R)` uses R only as the rotation it expects. While a Restore of the copy is open (`open_restore`) it is refused at once with `handoff::restoring`: by `route_in` before anything else, and again under the claim by its start (`restored_start`) and its In write. It never waits, so a Move's In of its copy, sent with no run while the Move holds the switch, can't hold the switch against a Restore's start of O. The model has the start hold the switch from its start to its In, and a Restore's Start wait for it.

## Run it

```
cd core && cargo test -p ployz-verify stop_first_restore -- --nocapture
```

Green means the shipped model keeps every property and reaches every `sometimes`, and each mutation test breaks its property:

- `the_create_is_fenced_at_admission`: a create's admission skips the refusal.
- `the_start_of_a_pending_copy_is_fenced`: a start of R's Pending copy skips the refusal.
- `the_hold_is_fenced`: a Held write for R skips the refusal.
- `a_draining_stop_is_fenced`: a stop tagged with R skips the refusal.
- `the_in_of_the_runs_copy_is_fenced`: an In write of R's copy skips the refusal.
- `the_restore_waits_out_the_create_lock`: the Restore reads the slot without waiting.
- `the_start_rechecks_the_mark`: the Restore's start skips the mark under the claim.
- `a_persons_stop_ends_the_hand_off`: a person's stop keeps the mark.
- `a_persons_stop_of_a_stopped_copy_ends_the_hand_off`: a person's stop of a copy that stopped before its turn returns without the claim.
- `the_boot_pass_resumes_only_refused_runs`: the boot pass resumes every mark.
- `a_step_without_effect_ends_the_restore`: the loop repeats a step that did not take effect.
- `the_in_is_fenced_on_the_run_that_sends_it`: the In of O fences the run that labelled O, not R.
- `the_restore_outlives_its_caller`: the Restore stops when its caller stops waiting.
- `an_adopting_resend_is_fenced_on_its_run`: a resend that adopts N fences only a Pending N.
- `the_restart_of_a_pending_copy_is_fenced_on_the_run`: R's restart of a Pending O fences the run that labelled O.
- `the_in_of_an_adopted_copy_is_fenced_on_the_run_that_sends_it`: the In of an N R adopted fences N's label.
- `a_persons_start_is_refused_while_a_restore_is_open`: a person's start lands while a Restore holds O.
- `a_start_no_run_sends_never_waits_on_a_restore`: the start waits out the Restore while holding the switch.
- `the_removal_rechecks_the_mark`: the Restore removes N without rechecking the mark.
- `a_persons_start_is_not_fenced_as_the_holding_run`: a person's start is refused for R, so it never brings back the O they stopped.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against the code the section above names. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

One Service, one Machine, one old copy, one run, two crashes, two asks, one person's stop and start, one resend, one copy another run lands in R's slot, and only while O is stopped. Out of scope: several marked copies on one Machine, which a Restore loops one at a time; two Restores of one run at once; an N another run holds; Docker's restart policy; N or O exiting on their own; a resend before the refusal; the health wait between a start and its In write, taken as one step; the drain of N, folded into the gap between the Restore's read and its removal, and the stop and the removal of N, taken as one step; the reads of `handoff_next`, taken as one; the Provisioned Volume holder check. The run's retirement of O (Out expecting `Held(R)`, then Gone) carries no fence: it follows only an In of N, which the Restore keeps.
