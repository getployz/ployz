---
name: verify-selected-commit
description: Model-check a person's pick of an older commit (SelectedCommit, CommitAuthority::Selected) against each Machine's rule gates, a breached Cloud that replays any stored rule, statement, claim, VerifiedBuild or commit input to any Service on any Machine, a new generation or the rule's end, a key removal, a forget, a push, and Machines that learn changes on their own and crash, with the Stateright model in core/crates/ployz-verify/src/selected_commit.rs. Use when a change touches SelectedCommit or RuleBodyDigest, verify_selected, Ask::Selected, the authority-aware build_policy, cache_scope in core/crates/ployz/src/handlers/build/rule.rs, admit_rule_grant in core/crates/ployzd-core/src/machine/local_machine/rule_grant.rs, admit_rule_deploy, holds or issue in rule_deploy.rs, VerifiedBuild::input or verify_creation in core/crates/ployz-authority/src/authority/rule.rs, mark_rule or check_mark in consumption.rs, rule_floor, or AdmittedBy::Rule's selected field and its arm in Standing::admits (admission.rs).
covers:
  - core/crates/ployz-authority/src/authority/rule.rs
  - core/crates/ployz/src/handlers/build/rule.rs
  - core/crates/ployzd-core/src/machine/local_machine/admission.rs
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs
  - core/crates/ployzd-core/src/machine/local_machine/rule_deploy.rs
  - core/crates/ployzd-core/src/machine/local_machine/rule_grant.rs
sync:
---

# Verify a selected commit

A `SelectedCommit` is a person's standing yes to **one commit, under one exact rule body, for named Services**. Cloud relays it and can replay it, so every Machine checks it before a build's secrets open and at every Container start. The model in `core/crates/ployz-verify/src/selected_commit.rs` restates those checks by hand and lets a breached Cloud present anything it has stored to any Machine, in any order, as often as it likes.

The model is a hand copy of the gates. Nothing calls the daemon, so it drifts unless you keep it in step. Its module doc names every actor and the function each gate copies; read it before changing anything.

## Run it

```
cd core && cargo nextest run -p ployz-verify selected_commit --no-capture
```

`the_gates_keep_a_pick_to_what_was_signed` explores the whole healthy model: 724736 states in about 45 s on a shared machine, and every `sometimes` must be reached. Each `Broken` test stops at its first counterexample and takes seconds. Green is 10 passing tests.

## The properties

Always:

| Property | What it says |
|---|---|
| `SECRETS_ONLY_SIGNED` | A grant opens a producer's secrets only for the head, or for a commit a trusted, unretired S names for that producer under the Machine's current generation and body. |
| `RUN_ONLY_NAMED` | A Container runs a commit that isn't a head build only for a Service an S lists. |
| `NO_CROSS_GENERATION` | No build of one generation opens or runs under another, nor below a Machine's mark. |
| `NO_SHARED_CACHE` | A build of a commit other than the head never gets the head builds' cache scope. |
| `TRUST_AND_FLOOR_LIVE` | S opens or starts nothing on a Machine that learned its signer's removal or a floor above it, kept starts included. |
| `CHECKED_OUT_IS_SIGNED` | A granted build checks out the head or a commit a person signed. |
| `ENDED_STAYS_ENDED` | A Machine that saw the rule end grants and starts nothing. |

Sometimes: a selected build gets `web`'s secrets; a Container runs it, checked online; a VerifiedBuild of S's claim replays within g; a re-pick after g+1 runs; a kept Container under S restarts after a crash; a kept start is refused after the signer's removal.

## The guards

Each test sets one `Broken` flag and expects the checker to find a counterexample.

| Flag | The guard it removes | Test, property |
|---|---|---|
| `no_service_check` | Grant: `builder_service == grant.service` | `a_grant_checks_the_producer_s_names`, `SECRETS_ONLY_SIGNED` (S for `web` opens `api`) |
| `no_consumer_check` | Create: the Service in `run_services` | `a_create_checks_the_consumer_s_names`, `RUN_ONLY_NAMED` (`cron` runs P) |
| `create_only` | Grant: `verify_selected` at all | `a_grant_checks_s_before_secrets_open`, `SECRETS_ONLY_SIGNED` |
| `no_body_hash` | `rule_body_sha256` against the body's SHA-256 | `s_binds_the_rule_body`, `SECRETS_ONLY_SIGNED` (body B at the same generation) |
| `mac_crosses_generations` | The VerifiedBuild MAC over the body, and `claim.generation == rule.generation` | `a_verified_build_stays_in_its_generation`, `NO_CROSS_GENERATION` |
| `sha_as_commit` | `commit == grant.commit` (the checked-out commit), using GitHub's `sha` instead | `the_checked_out_commit_is_the_one_s_names`, `CHECKED_OUT_IS_SIGNED` |
| `cache_on` | `cache_scope` is `None` for Selected, and the policy forces `cache: Off` | `a_picked_build_never_shares_the_head_cache`, `NO_SHARED_CACHE` |
| `kept_start_skips_selected` | `AdmittedBy::Rule`'s `selected` signer and floor at a kept start | `a_kept_start_rechecks_s`, `TRUST_AND_FLOOR_LIVE` |
| `ended_unchecked` | The grant's `rule.ended` refusal | `an_ended_rule_grants_nothing`, `ENDED_STAYS_ENDED` |

`mac_crosses_generations` breaks only through a Head build's VerifiedBuild. A Selected one is still refused under g+1, because `verify_selected` compares S's generation with the presented rule's: for Selected, the claim-generation check and the MAC's body binding back each other up.

## Read a counterexample

Each failing path prints as a numbered story. Every Cloud step names the gate it asked and what that gate answered, then the state: the head, the generation-2 body the approver signed, whether S2 exists, whether `K` is removed, the forget, each Machine's mark, what it learned and its kept Container, the receipts Cloud holds, and the ghost `broke` flags. A break is any `broke` flag set. Check each step against the function its module doc names before calling it a bug.

## Bounds and blind spots

One rule ID and one repository, so the Cluster, Namespace, repository, ref, workflow and builder checks hold for every request and are left out. Preview rules are out. Every Machine is in `rule.machines`. One forget, of `web`'s floor. A VerifiedBuild is kept only for P. The Sealed digest and the spent `jti` hold for every request: a re-dispatch is the same consent. The builder's checkout is folded into the grant: the audience binds the dispatch input as `grant.commit`.

## Keep the model in step

When a gate changes, change its restatement in the same PR: `admit_grant` for `admit_rule_grant`, `admit_create` for `admit_rule_deploy` and `verify_creation`, `admit_kept` for `Standing::admits`, `verify_selected` for `verify_selected`, `mark_rule` for `check_mark`. A new guard gets a `Broken` flag and a test that names the property it keeps. Spec sync: NIC-459 stage 5 (`SelectedCommit`, at PR #5027's head `c856d15e65`); the daemon side was being written beside this model, so recheck each restated gate against the code once it lands.
