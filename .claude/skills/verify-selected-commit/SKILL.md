---
name: verify-selected-commit
description: Model-check which commits an automatic deploy rule ships: only its branch's newest one, or an older one a person picked, against each Machine's gates and a breached Cloud that replays anything stored. Use when a change touches SelectedCommit or rule builds in ployz-authority, rule_grant.rs, rule_deploy.rs, newest_commit.rs, rule_copy.rs, branch heads, rule marks, or AdmittedBy::Rule.
covers:
  - core/crates/ployz-authority/src/authority/rule.rs: AutoDeployRule::build_policy, AutoDeployRule::verify_selected, AutoDeployRule::verify_authority, AutoDeployRule::verify_creation, VerifiedBuild::input, SelectedCommit, RuleBodyDigest::of, CommitAuthority
  - core/crates/ployz-authority/src/authority/scope.rs: Ask
  - core/crates/ployz-authority/src/authority/trusted_key.rs: TrustedKeys::covers
  - core/crates/ployz-decide/src/branch_head.rs: newest, place, ahead, read_now
  - core/crates/ployz-decide/src/replaced_version.rs: standing, repeats
  - core/crates/ployz-decide/src/rule_mark.rs: Mark, Mark::supersedes, Mark::rises_to, Mark::admits
  - core/crates/ployz-decide/src/service_floor.rs: admits
  - core/crates/ployz/src/handlers/build/rule.rs: build_service, cache_scope
  - core/crates/ployzd-api/src/machine_api/local.rs: admit_rule_grant
  - core/crates/ployzd-core/src/build.rs: still_approved
  - core/crates/ployzd-core/src/build/source.rs: captured
  - core/crates/ployzd-core/src/docker/branch_heads.rs: keep
  - core/crates/ployzd-core/src/docker/service_versions.rs: keep, KeptVersion::pushed
  - core/crates/ployzd-core/src/docker/spec_store.rs: put_created, keep_branch_head
  - core/crates/ployzd-core/src/docker/version_ledger.rs: signing, made, went_in, runs, serving_copies, recall
  - core/crates/ployzd-core/src/machine/local_machine/admission.rs: Standing::admits, KeptSelected, AdmittedBy, admit_spec, approved_spec
  - core/crates/ployzd-core/src/machine/local_machine/replaced.rs: repeats_serving
  - core/crates/ployzd-core/src/machine/local_machine/rule_copy.rs: repeated, find_rule_copy
  - core/crates/ployzd-core/src/mesh_peer.rs: peer_rule_copy, peers_recall, PeersRecalled::heads
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs: ConsumptionLog::mark_rule, check_mark, ConsumptionLog::consume_rule_proof
  - core/crates/ployzd-core/src/machine/local_machine/newest_commit.rs: saw_head, newest_commit, build_id
  - core/crates/ployzd-core/src/machine/local_machine/rule_deploy.rs: admit_rule_deploy, rule_deploy_admitted, check_rule_build, rule_floor, issued_floor, holds, issue
  - core/crates/ployzd-core/src/machine/local_machine/rule_grant.rs: admit_rule_grant
  - core/crates/ployzd-core/src/sealing_key.rs: SealingKey::rule_built
removed:
  - core/crates/ployz/src/handlers/build.rs: built_under_rule
  - core/crates/ployz/src/handlers/build/rule.rs: CheckedIn
  - core/crates/ployz/src/handlers/deploy/approve.rs
  - core/crates/ployz-store/src/deployment/pick.rs
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify a selected commit

A `SelectedCommit` is a person's standing yes to **one commit, under one exact rule body, for named Services**. Cloud relays it and can replay it, so every Machine checks it before a build's secrets open and at every Container start. The model in `core/crates/ployz-verify/src/selected_commit.rs` restates those checks by hand and lets a breached Cloud present anything it has stored to any Machine, in any order, as often as it likes.

The model is a hand copy of the gates. Nothing calls the daemon, so it drifts unless you keep it in step. Its module doc names every actor and the function each gate copies; read it before changing anything.

A second model, `selected_commit/newest.rs`, asks which finished builds of the branch's own commits still ship on two Servers while the branch moves on and back, for one Service and for two under one rule. It calls the real `branch_head` and `replaced_version` decisions, so only the memory around them is restated. See [Only the newest commit](#only-the-newest-commit).

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features -E 'test(/^selected_commit::/)' --no-capture
```

`the_gates_keep_a_pick_to_what_was_signed` explores the whole healthy model, grants, creates and kept starts, with the approver signing generation 2's live body or its end: 823488 states in about 50 s on a shared machine. `an_end_beats_a_live_body_at_its_generation` lets the approver sign both and asks only one Machine (39752 states), `a_server_build_opens_only_the_head` explores Server builds in place of grants and creates (5350 states), and `a_version_in_rotation_gets_more_copies_with_nothing_signed` leaves grants out and asks both Machines for more copies as copies go In, Held and Out, and stop and start (876106 states); each takes seconds. Adding any of them beside the main run takes it past five minutes. Every `sometimes` a run offers must be reached. Each `Broken` test stops at its first counterexample and takes seconds. Green is 19 passing tests, the second model's two included.

## The properties

Always:

| Property | What it says |
|---|---|
| `SECRETS_ONLY_SIGNED` | A grant opens a producer's secrets only for the head, or for a commit a trusted, unretired S names for that producer under the Machine's current generation and body. |
| `RUN_ONLY_NAMED` | A Container runs a commit that isn't a head build only for a Service an S lists. |
| `NO_CROSS_GENERATION` | No build of one generation opens or first runs under another, nor below a Machine's mark. A copy that ran starts again under any. |
| `NO_SHARED_CACHE` | A build of a commit other than the head never gets the head builds' cache scope. |
| `TRUST_AND_FLOOR_LIVE` | S opens or starts nothing on a Machine that learned its signer's removal or a floor above it, kept starts included. |
| `CHECKED_OUT_IS_SIGNED` | A granted build checks out the head or a commit a person signed. |
| `ENDED_STAYS_ENDED` | A Machine that saw the rule end grants nothing, and runs nothing but copies of what ran before. |
| `KEPT_KEEPS_STARTING` | A copy that ran starts again unless S's signer is removed or its Service's floor passed it. |
| `ONLY_SERVED_REPEATS` | With nothing signed, a Machine makes another copy only of a version some Machine runs in rotation. |

Sometimes: a Machine that marked generation 2's end refuses its live body signed beside it; a Server build of the head gets its secrets; a selected build gets `web`'s secrets; a Container runs it, checked online; a VerifiedBuild of S's claim replays within g; a re-pick after g+1 runs; a kept Container under S restarts after a crash, and after its rule was signed again or ended; a version in rotation gets another copy after its rule ended; a kept start is refused after the signer's removal.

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
| `cache_on` | `build_policy` forces `cache: Off` for Selected, so `cache_scope` is `None` | `a_picked_build_never_shares_the_head_cache`, `NO_SHARED_CACHE` |
| `kept_start_skips_selected` | `AdmittedBy::Rule`'s `selected` signer and floor at a kept start | `a_kept_start_rechecks_s`, `TRUST_AND_FLOOR_LIVE` |
| `kept_start_reads_mark` | Not a guard: puts the rule's mark back into a kept start, as the code had it | `a_kept_start_that_reads_the_mark_loses_a_copy_that_ran`, `KEPT_KEEPS_STARTING` |
| `kept_start_skips_selected`, on a repeat | `Standing::admits` on the admission a repeat takes over | `a_repeat_rechecks_s`, `TRUST_AND_FLOOR_LIVE` |
| `repeats_any_rotation` | `find_rule_copy` answers only for a copy In | `a_copy_only_repeats_what_serves`, `ONLY_SERVED_REPEATS` (a version its replacement took Out comes back) |
| `repeats_held` | `find_rule_copy` leaves out a copy a run holds | `a_copy_only_repeats_what_serves`, `ONLY_SERVED_REPEATS` (a version that serves nowhere comes back) |
| `repeats_stopped` | `find_rule_copy` leaves out a copy that isn't running | `a_copy_only_repeats_what_serves`, `ONLY_SERVED_REPEATS` (the same, from a stopped copy still In) |
| `repeats_any_version` | `find_rule_copy` compares the whole `PayloadDigest` | `a_copy_only_repeats_what_serves`, `ONLY_SERVED_REPEATS` (other settings or another commit) |
| `ended_unchecked` | The grant's `rule.ended` refusal | `an_ended_rule_grants_nothing`, `ENDED_STAYS_ENDED` |
| `server_build_takes_pick` | `verify_authority`'s refusal of `ChargedAuthority::Selected` in `check_rule_build` | `a_server_build_refuses_a_pick`, `SECRETS_ONLY_SIGNED` |

`mac_crosses_generations` breaks only through a Head build's VerifiedBuild. A Selected one is still refused under g+1, because `verify_selected` compares S's generation with the presented rule's: for Selected, the claim-generation check and the MAC's body binding back each other up.

## Only the newest commit

`only_the_newest_commit_ships_and_every_honest_push_does` explores the shipped decision, and `each_part_of_the_newest_commit_check_is_needed` turns one property red for each `Mutation`:

| Mutation | What it removes | Property |
|---|---|---|
| `AnyCommit` | The question whether the commit is the newest | `NEWEST_ONLY` |
| `AsksNoPeer` | The other Server's answer | `NEWEST_ONLY` |
| `RunKeepsNothing` | The head a Server keeps when it runs a commit another one built | `OFF_IS_BOUNDED` |
| `AnyAge` | The two hours a read counts while a Server is off | `OFF_IS_BOUNDED` |
| `ReplacedIgnored` | The question whether a later copy took over | `ROLLBACK_STANDS` |
| `EachReadIsABuild` | One name for a commit however often it is read as the head | `ROLLBACK_STANDS` |
| `SameBuildWhenBack` | A new name once the branch left the commit and came back | `NEWEST_SHIPS` |
| `PushedCopyOmitsBuild` | The build a push's copy names, though the push keeps what it ran with no signature to name it by (`KeptVersion::pushed`) | `ROLLBACK_STANDS` |
| `RepeatNamesNothing` | The build a repeated copy names, so a drained push looks replaced by its own copy | `NEWEST_SHIPS` |
| `RepeatIsNewer` | When the copy it repeats was made, so moving the old copy after a push failed holds that push up | `NEWEST_SHIPS`, with a push that fails |
| `SignedRepeatIsNewer` | The same, for a copy of a person's signed version | `NEWEST_SHIPS`, with a push that fails |
| `RivalIgnored` | The question whether anything else serves too, so a rollback caught halfway and signed again never ends the push | `ROLLBACK_STANDS` |
| `ServicesShareABuild` | The Service in a build's name, so web and api answer for each other | `ROLLBACK_STANDS` and `NEWEST_SHIPS`, with two Services |

`NEWEST_SHIPS` is what an honest push relies on: the newest commit ships on either Server, again after its copy failed, and after a force-push back to it, unless a person rolled that Service back. Once in each run with one Service, a drain moves the copy of a build or of a signed version, or a lost one is made again, and a person's deploy may stop halfway and be sent again. That deploy signs a version no push ran, or rolls back to what a push ran, which each Server keeps by its commit. The rollback runs what the push's copy runs, so where only copies of it serve it replaces nothing, and a newer push whose copy failed can still be sent again. The two-Service run keeps both Servers answering and moves the branch once. Its module doc lists what the model leaves out.

## Read a counterexample

Each failing path prints as a numbered story. Every Cloud step names the gate it asked and what that gate answered, then the state: the head, the generation-2 body the approver signed, whether S2 exists, whether `K` is removed, the forget, each Machine's mark, what it learned and its kept Container, the receipts Cloud holds, and the ghost `broke` flags. A break is any `broke` flag set. Check each step against the function its module doc names before calling it a bug.

## Bounds and blind spots

One rule ID and one repository, so the Cluster, Namespace, repository, ref, workflow and builder checks hold for every request and are left out. Preview rules are out. Every Machine is in `rule.machines`. One forget, of `web`'s floor. A VerifiedBuild is kept only for P. The Sealed digest and the spent `jti` hold for every request: a re-dispatch is the same consent. The builder's checkout is folded into the grant: the audience binds the dispatch input as `grant.commit`. The mark is the real `ployz_decide::rule_mark::Mark`, so an end beats a live body at its own generation; only the both-ends run signs both. Server builds run apart from grants and creates; their VerifiedBuild is left out, since it is of the head, which an online create of P already receipts.

On main nothing calls a path that signs or builds a pick: the CLI's signing, Cloud's pick and the builder's Selected check-in went with ployz-store (under `removed:` pending their return), `VersionsAsked::draft`, which drafted a `SelectedCommit` step, went in a351bbbf9f, and a rule build (`build_service`) asks every grant for the head. `admit_rule_grant`, `admit_rule_deploy` and `Standing::admits` still take a Selected authority from Cloud's relay or a runner (rule_runner.rs), so the model still holds them to S.

Not covered: a copy that was made and never ran, which `verify-rule-end` holds to its rule; which run holds a copy, so the model lets any run put it back In; whether a newer version went In since, so a copy left behind that starts and goes In again repeats, as a signed version does while a copy of it is held (`verify-service-floor`); the spec bound to one Server by a Volume or the host, which repeats only where it runs; the grant's rechecks after GitHub answers (trust on a fresh clock, then `consume_rule_proof`'s mark and floor), folded here into one step; the rule signer's own removal; the creation's policy check, which also refuses a Selected claim carrying the head cache policy; a pick carried as a Source step of a signed bundle; `jti` spending, the Sealed digest, Namespace, Cluster, repository, branch and registry moves in `check_mark`, previews, registry rules and retired builders.

## Keep the model in step

When a gate changes, change its restatement in the same PR: `admit_rule_grant` and `admit_rule_deploy` (with `verify_creation`) for their namesakes, `admit_kept` and `stands` for `Standing::admits`, `admit_repeat` for `repeated` and `find_rule_copy`, `verify_selected` for `verify_selected`, `admit_server_build` for `check_rule_build` and build/source.rs's head check, `Newest::admits` for `newest_commit`, `Newest::made` for `repeats_serving` and `put_created`, `State::rollback_targets` for what `KeptVersion::pushed` keeps, `mark_rule` for `check_mark`. A new guard gets a `Broken` flag and a test that names the property it keeps.
