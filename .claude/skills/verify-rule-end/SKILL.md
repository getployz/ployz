---
name: verify-rule-end
description: Model-check one Machine's mark of an automatic deploy rule, and the rule it holds, as refreshes, revokes and new approvals arrive in any order. Use when a change touches ployz-decide's rule_mark.rs, rule marks in local_machine/consumption.rs, or AdmittedBy::Rule in local_machine/admission.rs, or LocalMachine::mark_rule in local_machine/rule_deploy.rs.
covers:
  - core/crates/ployz-decide/src/rule_mark.rs: Mark, supersedes, rises_to, admits
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs: mark_rule, consume_rule_proof, check_mark, raise_mark, newest_rule_mark
  - core/crates/ployzd-core/src/machine/local_machine/rule_deploy.rs: mark_rule
  - core/crates/ployzd-core/src/machine/local_machine/rule_runner.rs: hold_rule, check_hold
  - core/crates/ployzd-core/src/machine/local_machine/admission.rs: Standing, admits, still_holds
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify a rule's end

The model in `core/crates/ployz-verify/src/rule_end.rs` keeps one Machine's mark of one rule and calls `Mark::supersedes`, `Mark::rises_to` and `Mark::admits` from `ployz_decide::rule_mark` for every decision. Three bodies arrive, each up to twice, in any order:

- a **refresh** at generation 2, which deploys a Container when the mark lets it through (`mark_rule`, `consume_rule_proof`);
- a **Revoke** signed at generation 2, which ends the rule;
- **Approve again** at generation 3.

The Revoke and Approve again may each arrive as a rule the Machine only **holds** instead (`hold_rule`, or gossip from another Server). Holding raises no mark; `LocalMachine::mark_rule` refuses whatever the held rule supersedes before it reads the mark.

A refresh that got through leaves a Container, and its kept admission is rechecked at any time later (`Standing::admits` through `still_holds`, before Docker creates it).

Properties:

- **No refresh after the Revoke.** A refresh arriving after the Revoke, marked or only held, deploys nothing. Harm: a replayed refresh undoes a person's Revoke and deploys again.
- **No Container stands after the Revoke reaches the mark.** A recheck after it refuses the refresh's Container. Harm: a Container from a revoked rule keeps running, or is created after the pull.
- Three `sometimes`: the refresh deploys before the Revoke, a copy made before a Revoke that is only held still stands, and Approve again deploys after it.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^rule_end::/)'
```

Green is all three tests passing in under a second:

- `an_end_holds_against_a_refresh_at_its_generation` checks the shipped mark: both properties hold and every witness is reached.
- `a_mark_of_generations_alone_lets_a_replayed_refresh_undo_the_revoke` keeps only generations in the mark (`generations_only`, the mark before `ca3578cb68`). It breaks both properties: the Revoke arrives at generation 2, then a refresh at generation 2 is not superseded and deploys, and the recheck admits its Container.
- `a_held_revoke_nothing_checks_lets_a_replayed_refresh_deploy` skips the held check (`held_unchecked`): a held Revoke then stops nothing, and a refresh deploys after it.

## Read a counterexample

Each line is one body arriving at the mark it found (`Refresh arrives at mark Some(Mark { generation: 2, ended: true })`) or a recheck of the refresh's Container. Check each line against `check_mark` and `raise_mark` (arrivals) or the `AdmittedBy::Rule` arm (rechecks). A step the code can't take is a model error. Fix the model and say so; never weaken a property to turn a run green.

## Keep it in step

- What a mark refuses and admits comes from `Mark` (`check_mark`, the `AdmittedBy::Rule` arm), so a change there reaches the model. `raise_mark` writes the raise in its own SQL and does not call `Mark::rises_to`, so a change to either must be matched in the other by hand.
- A new body kind gets a `Body` with its mark.
- A new place that deploys under a rule without `check_mark`, or a new recheck that skips `Mark::admits`, is outside the model: add it as an action.
- Keep `generations_only` as the old mark and its test expecting both counterexamples.

## Bounds and blind spots

Bounds: one rule, one Machine, three bodies at fixed generations 2, 2 and 3, each sent at most twice.

Left out:

- the SQLite transaction around each mark read and write, taken as atomic;
- the GitHub token spend, the floor, the signer's trust and the selected commit in `consume_rule_proof` and the `AdmittedBy::Rule` arm, which only refuse more;
- a rule moved to another repository, branch or Namespace, which `check_mark` refuses on its own;
- other Machines: each keeps its own mark, and `verify-selected-commit` covers the rule across Machines.
