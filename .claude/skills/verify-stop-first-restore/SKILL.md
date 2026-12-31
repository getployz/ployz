---
name: verify-stop-first-restore
description: Model-check a stop-first Deploy's hand-off of an old copy and its owner's Restore after the run dies. Use when a change touches ployz-decide's handoff.rs, ployzd-core's restore.rs, hand-off tables in spec_store.rs, Held or Restore rotation writes, or ployz-client's deploy/exec/stop_first.rs and deploy/cleanup.rs.
covers:
  - core/crates/ployz-client/src/cluster.rs: hand_back
  - core/crates/ployz-client/src/deploy/cleanup.rs: start_or_take_back_handoff, hold, bring_in, retire
  - core/crates/ployz-client/src/deploy/exec/hand_over.rs: replace, carry
  - core/crates/ployz-client/src/deploy/exec/partway.rs: restore_stopped_partway
  - core/crates/ployz-client/src/deploy/exec/publish.rs: route_new
  - core/crates/ployz-client/src/deploy/exec/start.rs: start, discard_new, discard_attempt, fence_out_create, adopts_running, NewCopy
  - core/crates/ployz-client/src/deploy/exec/stop_first.rs: replace_stop_first, stop_old_copy_now, compensate, create_may_still_land, fence_out_create_and_restore, restore_group, restore_old, withdraw, stop_withdrawn
  - core/crates/ployz-decide/src/handoff.rs: RunEffect::fenced_run, RunEffect::bring_up, ends_handoff, next, restoring, StopBy
  - core/crates/ployz-model/src/domain/rotation.rs: CopyRotation::edge
  - core/crates/ployzd-api/src/daemon.rs: start_planes
  - core/crates/ployzd-core/src/docker/lifecycle.rs: create_with_admission, end_handoff
  - core/crates/ployzd-core/src/docker/mod.rs: open_restore, restored_start
  - core/crates/ployzd-core/src/docker/spec_store.rs: set_rotation_from, refuse_run, run_refused, restoring, end_handoff
  - core/crates/ployzd-core/src/machine/local_machine/admission.rs: start_kept, operator_start_refusal
  - core/crates/ployzd-core/src/machine/local_machine/container.rs: restored_start, Leaving, Departure, stop_copy, hold_stopped, stop_out_of_rotation, stop_checked, create_and_start, create_container_admitted, start_container, converge_now, acting_run, ContainerStep
  - core/crates/ployzd-core/src/machine/local_machine/restore.rs: restore_handoff, restore_copy, step, handoff_next, start_handed_off, resume_restores
  - core/crates/ployzd-core/src/machine/local_machine/rotation.rs: write, HandoffWrite, route_in, restore_in, take_out_replacement, foreign_handoff, unrestartable
  - core/crates/ployzd-core/src/machine/local_machine/switch.rs: lock_switch
  - core/crates/ployzd-core/src/machine/local_machine/turns.rs: wait_for_creates
removed:
  - core/crates/ployzd-core/src/docker/baton_gate.rs
  - core/crates/ployzd-core/src/machine/local_machine/admission.rs: admit_baton
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify stop-first restore

The model in `core/crates/ployz-verify/src/stop_first_restore.rs` explores one Service on one Machine. O is the old copy, In and running, or Pending and running, which R stops without holding. Run R replaces it stop-first: it holds O (marking the hand-off with N's slot), stops O, creates and starts N in its slot, routes N, then retires O; or it rolls back after the create or the In. Any step lands late or never, so a dead run, a slow run and a resent step all look alike. A Restore of R may be asked once or twice and its caller may stop waiting, R's create may be resent after the refusal, another run's create may land a running copy in R's slot for R to adopt, a newer run may take O Out and adopt R's Pending N after the refusal, a person may stop O and start it again (a start no run sends, which may be a Move's holding the switch), and the daemon may crash twice anywhere and resume refused marks at boot. Every fence calls the real `RunEffect::fenced_run`, and every start or In builds its effect with `RunEffect::bring_up`, which fences the run the want is sent by and uses the creation label only for a start no run sends of a Pending copy. Every rotation move calls `CopyRotation::edge`, every end of a mark by a write `handoff::ends_handoff`, and every Restore step `handoff::next`.

The properties, in one sentence each:

- O and N never run at once, unless a person started O. The shipped code breaks this one (NIC-981): when the health of an N R's start counted as adopted fails, `compensate` keeps that N and still restores O. A start counts its own new N as adopted too when the `runs_global` read fails (`adopts_running`'s `unwrap_or(true)`).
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

The run's steps, as ployz-client's `deploy/exec/stop_first.rs`, `start.rs` and `publish.rs` send them. A start of an existing copy names the run in `ContainerWant::Running`'s `run`, and a create in the new copy's `deployment_id`; `converge_now` and `route_in` take the acting run from there through `acting_run` and carry it to the start and to the In write:

- **Hold O** with N's slot: a Held write under the Service's claim that marks the hand-off in the same transaction (`rotation.rs` `write` with `HandoffWrite::Mark`, `spec_store.rs` `set_rotation_from`). A Held write O already meets marks nothing, and neither does an Operator's Held write of a stopped copy with no kept admission (`unrestartable`).
- **Hold O** applies only to an In O; a Pending O is only stopped.
- **Stop O**, tagged with R (`StopBy::Run`): `Leaving`'s refusal check at the withdrawal, the drain, then `Leaving::leave` and Docker's stop under the claim (`stop_out_of_rotation` → `stop_checked`); an O already stopped goes to `hold_stopped` (`ContainerStep::Hold`). A stop already draining when a Restore starts is checked after.
- **Create N**: the fence under the create lock on the acting run (`create_and_start`) and on N's label (`create_with_admission`'s admission), Docker's create, then N's start under the Service's claim (`restored_start`, which takes the `ServiceTurn` and fences R, the run the create names), all under the lock. A create that finds N already made adopts it and skips the admission; its start goes through `start_container`, fenced on R the same way, and one already running skips the start, so only the In write fences it.
- **In N**, sent by R (`publish.rs` `route_new`), refused once R is refused even when N is already In (`route_in` and `write`'s Met arm). Then O retires: **Out O** expecting `Held(R)`, then **Gone O**.
- Or a rollback after the create or the In (`restore_group`): **Gone N** with no drain (`start.rs` `discard_new`), except an N the start adopted from another run, which stays and blocks the Machine, so O stays stopped; an N that is In is then **Held** (no mark) and **stopped** for R; then **In O**, sent by R, which starts O and routes it, fenced on R although an earlier run made O. A Pending O is started again instead, by a Pending start sent by R. A refused Stop O puts O back the same way. A start that failed goes through `compensate` instead, which asks a Restore of R when the create may still land, O is `Held(R)` on N's Machine and N mounts a Provisioned Volume: on another Volume than O's, nothing else keeps O and a late N apart. Otherwise, as when N fails its health, it removes an N it made and restores O, and keeps an adopted N but still restores O, which is NIC-981.

A Restore (`restore.rs`), asked by R itself when its create never answered and N mounts a Provisioned Volume (`stop_first.rs` `fence_out_create_and_restore`), by the next deploy (`partway.rs` `restore_stopped_partway`), by `ployz service start` (`cleanup.rs` `start_or_take_back_handoff`) or by `cluster.rs` `hand_back`, runs in a task of its own that outlives the caller: R's refusal under the Service's claim with a read of the marks, then, as the daemon's Operator (or as a Full-scope caller on the local socket), a wait for the create lock (`turns.rs` `wait_for_creates`), then per marked copy a loop of `handoff::next` reads and one step each, under its own claims: take out an N R holds (`take_out_replacement`, expecting `Held(R)` and rechecking the mark), remove N (a Gone through `converge_now` with the hand-off as `replaced`, so `Departure::Replaced` rechecks the exact mark at the withdrawal, under the stop's claim after the drain, and under the removal's claim), start O (`start_handed_off`, which takes the switch first for a Provisioned holder, then rechecks the mark and the empty slot under the claim and starts through `start_kept` with R, whose Operator check admits a pre-upgrade copy only under R's mark), O's health outside any claim, then O's In write (`HandoffWrite::WhileHandedOff`, rechecking `Held(R)`, the mark and that O runs). An N that is In, or that another run holds, is kept. A failed step, or the same step twice, ends it `Failed`, and `end_handoff` deletes the mark. A person's stop of O (`ployz service stop`, `StopBy::Person`) ends the hand-off under the claim in `Leaving::leave`; `stop_copy` sends a copy it finds `AlreadyStopped` through `hold_stopped` for the same check. The boot pass (`resume_restores`, from `ployzd-api`'s `daemon.rs`) resumes a Restore for each mark whose run is refused. A person's start (`ployz service start`, a `Running` want no run sends) of a copy `Held(R)` uses R only as the rotation it expects. While a Restore of the copy is open (`open_restore`) it is refused at once with `handoff::restoring`: by `route_in` before anything else, and again under the claim by its start (`restored_start`) and its In write. It never waits, so a Move's In of its copy, sent with no run while the Move holds the switch, can't hold the switch against a Restore's start of O. The model has the start hold the switch from its start to its In, and a Restore's Start wait for it.

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features -E 'test(/^stop_first_restore::/)' --no-capture
```

Green is 23 passing tests, each a second or two. `shipped_breaks_only_one_running` checks that the shipped model breaks only `O and N never run at once` and reaches every `sometimes`; `compensate_restores_o_beside_an_adopted_n` prints the finding's path (NIC-981); `the_fix_keeps_one_copy_running` checks every property once `compensate` leaves O stopped beside an adopted N it keeps. When NIC-981 is fixed, make that fix the shipped behaviour and fold the three back into one check of every property. Each mutation test breaks its property, on a path without the finding:

- `the_create_is_fenced_at_admission`: a create's admission skips the refusal.
- `the_start_of_a_pending_copy_is_fenced`: a start of R's Pending copy skips the refusal.
- `the_hold_is_fenced`: a Held write for R skips the refusal.
- `a_draining_stop_is_fenced`: a stop tagged with R skips the refusal. The In write's running check keeps a Restored O running even then, so the break is the late stop itself.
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

One Service, one Machine, one old copy, one run, two crashes, two asks, one person's stop and start, one resend, one copy another run lands in R's slot, and only while O is stopped. Out of scope: a first copy, with no O to hold, whose create never answered: the run asks the same Restore (`fence_out_create`), which finds no mark and only refuses R and waits for the create lock before the run empties the slot; a create of an N with no Provisioned Volume that R gave up on and that reaches the Machine after R emptied the slot (`discard_attempt`), which no refusal stops; the wait for proxies after a Held write, which passes over a cut-off Server's (`wait_unlisted_or_cut_off`); several marked copies on one Machine, which a Restore loops one at a time; two Restores of one run at once; an N another run holds; Docker's restart policy; N or O exiting on their own; a resend before the refusal; the health wait between a start and its In write, taken as one step; the drain of N, folded into the gap between the Restore's read and its removal, and the stop and the removal of N, taken as one step; the reads of `handoff_next`, taken as one; the Provisioned Volume holder check, which refuses NIC-981's start of O for a Service with one; the health of an N R made. `compensate` restores O whatever its removal of N answered, and a cancelled Global start keeps a running N it made (`FailedStart::Retain`) and restores O too; both are part of NIC-981 and not in the model. Also out: a Move (`hand_over.rs`), which marks O on its Server with the destination's slot, so a Restore there finds the slot empty and the Volume fence (`volume_fence`) keeps O from starting; pre-upgrade copies with no kept admission (`unrestartable`, `operator_start_refusal`); a person's stop of an In or Pending copy, which `user_stop` first holds under a fresh run or its label's run; `user_restart` of a Held copy; the rollback's later steps on a Held N (its retirement once O came back, or its In again when none did, `leave_unstopped`); global keyed-by-spec retention of a refused N (`FailedStart::Retain`); stops by slot key; a Restore's start refused by admission, storage or the Baton; a Restore an older client asks by the route alone (`keys_routed_as`), the boot that rekeys handoffs and refused runs an older release wrote by name (`KEY_NAMED_SERVICES` in `spec_store.rs`); a Held write whose slot holds another Service's Container or lies in another Environment (`foreign_handoff`), which one Service never reaches; and the Deploy lease fence (`fenced!` in `ployzd-api`, which `verify-deploy-lease` checks), whose refusal changes nothing. The run's retirement of O (Out expecting `Held(R)`, then Gone) carries no fence: it follows only an In of N, which the Restore keeps.
