---
name: verify-rule-end
description: Model-check one Machine's mark of an automatic deploy rule, and the rule it holds, as refreshes, revokes and new approvals arrive in any order. Use when a change touches ployz-decide's rule_mark.rs, rule marks in local_machine/consumption.rs, Standing::rule_live or operator_start_refusal in local_machine/admission.rs, or LocalMachine::mark_rule in local_machine/rule_deploy.rs, or find_rule_copy in local_machine/rule_copy.rs.
covers:
  - core/crates/ployz-decide/src/rule_mark.rs: Mark, supersedes, rises_to, admits
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs: mark_rule, consume_rule_proof, check_mark, raise_mark, newest_rule_mark
  - core/crates/ployzd-core/src/machine/local_machine/rule_deploy.rs: mark_rule, superseded_by_held, rule_deploy_admitted
  - core/crates/ployzd-core/src/machine/local_machine/rule_copy.rs: find_rule_copy, repeated
  - core/crates/ployzd-core/src/machine/local_machine/rule_runner.rs: hold_rule, check_hold
  - core/crates/ployzd-core/src/machine/local_machine/admission.rs: Standing, Standing::admits, rule_live, still_holds, operator_start_refusal, first_run_refusal, start_checked, approved_spec
  - core/crates/ployzd-core/src/machine/local_machine/container.rs: never_started
  - core/crates/ployzd-core/src/machine/waypost/setting.rs: HeldRule::supersedes, rule_heads
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify a rule's end

The model in `core/crates/ployz-verify/src/rule_end.rs` keeps one Machine's mark of one rule and calls `Mark::supersedes`, `Mark::rises_to` and `Mark::admits` from `ployz_decide::rule_mark` for every decision. Three bodies arrive, each up to twice, in any order:

- a **refresh** at generation 2, which deploys a Container when the mark lets it through (`mark_rule`, `consume_rule_proof`);
- a **Revoke** signed at generation 2, which ends the rule;
- **Approve again** at generation 3.

The Revoke and Approve again may each arrive as a rule the Machine only **holds** instead (`hold_rule`, or gossip from another Server). Holding raises no mark; `LocalMachine::mark_rule` refuses whatever the held rule supersedes before it reads the mark.

A refresh that got through leaves one **copy**. It is admitted while its image pulls, then created (`AdmittedSpec::still_holds`), then started for the first time (`first_run_refusal`), then started again whenever it stops (`Standing::admits`, which reads no mark). Once it ran, a run may hold it out of rotation and put it back, and it may stop In or Held; Cloud asks for another of it with nothing signed, which `find_rule_copy` answers. `Standing::rule_live` decides the create and the first start: the mark must admit the copy's generation, and no held rule may supersede it.

That **other** copy skips `rule_live` at its create (`AdmittedSpec::still_holds`, `repeats`). It first starts under a live rule, or while a copy of the same version still runs In (`first_run_refusal` through `repeated`).

Properties:

- **No refresh after the Revoke.** A refresh arriving after the Revoke, marked or only held, deploys nothing. Harm: a replayed refresh undoes a person's Revoke and deploys again.
- **No first run after a Revoke or a newer approval is here** (`FIRST_RUN_IS_LIVE`), marked or only held, unless a copy like it serves. Harm: an ended rule ships a commit it never ran.
- **A copy that ran starts again whatever became of its rule** (`RAN_KEEPS_STARTING`). Harm: turning automatic deploys off, or approving them again, leaves a site down at its next restart.
- **Only a copy running in rotation gets another** with nothing signed (`ONLY_SERVED_REPEATS`). Harm: a version that was stopped or replaced comes back.
- **Another copy of what serves first starts whatever became of its rule** (`SERVED_MOVES`). Harm: a drain after a Revoke creates a copy that can never run.
- Five `sometimes`: the refresh deploys before the Revoke, a copy that serves gets another after it, that other first runs after it, a copy that ran starts again after the Revoke reached the mark, and Approve again deploys after it.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^rule_end::/)'
```

Green is all seven tests passing in under a second:

- `an_end_holds_against_a_refresh_at_its_generation` checks the shipped mark: the properties hold and every witness is reached.
- `a_mark_of_generations_alone_lets_a_replayed_refresh_undo_the_revoke` keeps only generations in the mark (`generations_only`, the mark before `ca3578cb68`). It breaks the first two properties: the Revoke arrives at generation 2, then a refresh at generation 2 is not superseded and deploys, and its copy runs.
- `a_held_revoke_nothing_checks_lets_a_replayed_refresh_deploy` skips the held check (`held_unchecked`): a held Revoke then stops nothing, and a refresh deploys after it.
- `a_copy_that_never_ran_waits_on_its_rule` skips the check at the first start (`first_start_unchecked`): a copy created before the Revoke runs for the first time after it. The create's check alone has no counterexample, since the first start repeats it; it spares a Container that could never run.
- `a_restart_that_reads_the_mark_loses_a_copy_that_ran` puts the mark back into every start (`restart_reads_mark`, the code before this guard moved), which breaks `RAN_KEEPS_STARTING`.
- `another_copy_that_waits_on_its_rule_never_replaces_the_one_that_serves` drops the `repeated` question from the first start (`repeat_waits_on_rule`), which breaks `SERVED_MOVES`.
- `a_copy_held_or_stopped_makes_no_other` lets a Held copy (`repeats_held`), then a stopped one (`repeats_stopped`), answer for another, which breaks `ONLY_SERVED_REPEATS`, and `FIRST_RUN_IS_LIVE` once that other starts.

## Read a counterexample

Each line is one body arriving at the mark it found (`Refresh arrives at mark Some(Mark { generation: 2, ended: true })`) or a step of the refresh's copy. Check each line against `check_mark` and `raise_mark` (arrivals) or `Standing::rule_live` (create and first start). A step the code can't take is a model error. Fix the model and say so; never weaken a property to turn a run green.

## Keep it in step

- What a mark refuses and admits comes from `Mark` (`check_mark`, `Standing::rule_live`), so a change there reaches the model. `raise_mark` writes the raise in its own SQL and does not call `Mark::rises_to`, so a change to either must be matched in the other by hand.
- A new body kind gets a `Body` with its mark.
- A new place that deploys under a rule without `check_mark`, or a new first start that skips `Standing::rule_live`, is outside the model: add it as an action.
- Keep `generations_only` as the old mark and its test expecting both counterexamples.

## Bounds and blind spots

Bounds: one rule, one Machine, three bodies at fixed generations 2, 2 and 3, each sent at most twice.

Left out:

- the SQLite transaction around each mark read and write, taken as atomic;
- what the other copy does once it ran, and a source that is Out or on another Machine (`verify-selected-commit`);
- the GitHub token spend, the floor, the signer's trust and the selected commit in `consume_rule_proof` and the `AdmittedBy::Rule` arm, which only refuse more;
- a rule moved to another repository, branch or Namespace, which `check_mark` refuses on its own;
- other Machines: each keeps its own mark, and `verify-selected-commit` covers the rule across Machines.
