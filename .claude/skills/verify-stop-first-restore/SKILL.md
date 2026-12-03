---
name: verify-stop-first-restore
description: Model-check a stop-first Deploy run's hand-off of an old copy on its owner (the mark written with the Held write, the run's tagged stop, its create and its In) and the owner's Restore of that run (the durable run refusal under the Service's claim, the wait for the create lock, the handoff::next loop that removes the replacement, starts the old copy and routes it, the boot pass's resume) against late steps of a dead run, a resent create, a rollback, a person's stop and a daemon crash, with the Stateright model in core/crates/ployz-verify/src/stop_first_restore.rs. Use when a change touches core/crates/ployz-decide/src/handoff.rs, ployzd's machine/local_machine/restore.rs, the handoffs or refused_runs tables in docker/spec_store.rs, restored_start, Leaving or hold_stopped in container.rs, the Held or Restore writes in rotation.rs, or the handoff and run fields the client sends from deploy/exec/stop_first.rs and cleanup.rs.
---

# Verify stop-first restore

The model in `core/crates/ployz-verify/src/stop_first_restore.rs` explores one Service on one Machine. O is the old copy, In and running. Run R replaces it stop-first: it holds O (marking the hand-off with N's slot), stops O, creates and starts N in its slot, routes N, then retires O; or it rolls back after the create or the In. Any step lands late or never, so a dead run, a slow run and a resent step all look alike. A Restore of R may be asked once or twice, a person may stop O, and the daemon may crash twice anywhere and resume refused marks at boot. Every fence calls the real `RunEffect::fenced_run`, every rotation move `CopyRotation::edge`, and every Restore step `handoff::next`; the module doc names the ployzd code each step copies.

The properties, in one sentence each:

- O and N never run at once.
- No Held, stop, create, start or In of R lands after R's refusal.
- A mark of a refused run always has a Restore working on it, or a boot that resumes one.
- A Restore takes at most four steps per copy.
- No Restore starts or routes O after a person's stop of it.
- No Restore acts unless someone asked for one.
- A Restore ends Restored only with O In and running, and with no Pending N left.

Each `sometimes` is reached: a Restore that brings back an O the run stopped, one a crash cut off that ends Restored after the boot, one that keeps an In N, one released by a person's stop, one that fails on O's health, one that removes a running Pending N, one that takes out an N the rollback held, a draining stop refused, a create refused at admission, and N's start refused after an admitted create and after an adopted resend.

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

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against the code the module doc names. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

One Service, one Machine, one old copy, one run, two crashes, two asks, one person's stop. Out of scope: several marked copies on one Machine, which a Restore loops one at a time; two Restores of one run at once; Docker's restart policy; N or O exiting on their own; a person's start; the reads of `handoff_next`, taken as one; the Provisioned Volume holder check. The run's retirement of O (Out expecting `Held(R)`, then Gone) and its own restore of O (an In of a copy an earlier run labelled) carry no fence: the first follows only an In of N, which the Restore keeps, and the second aims where the Restore does.
