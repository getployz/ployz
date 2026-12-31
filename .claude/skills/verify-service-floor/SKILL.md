---
name: verify-service-floor
description: Model-check when a signed version stops counting: a Service's floor on one Machine through forgets, picked commits, Operator starts and key removals, and a version another one replaced across two Servers. Use when a change touches ployz-decide's service_floor.rs or replaced_version.rs, ployzd-core's docker/version_ledger.rs, floors in local_machine/consumption.rs, forget.rs, admission.rs, rule_deploy.rs or rule_grant.rs, or verify_forget and covers_kept in ployz-authority.
covers:
  - core/crates/ployz-authority/src/authority/scope.rs: allows
  - core/crates/ployz-authority/src/authority/trusted_key.rs: TrustedKeys, TrustedKeys::covers_kept
  - core/crates/ployz-authority/src/authority/version.rs: verify_forget, verify_applied, VersionAdmitted::without_replaced
  - core/crates/ployz-decide/src/replaced_version.rs: standing, repeats
  - core/crates/ployz-decide/src/service_floor.rs: admit, admits, keys_stand, raise, Raise, Signature
  - core/crates/ployzd-core/src/docker/lifecycle.rs: Lifecycle::create_admitted, Lifecycle::admitted_by
  - core/crates/ployzd-core/src/docker/spec_store.rs: admitted_by, put_created, set_rotation_from, apply_version
  - core/crates/ployzd-core/src/docker/service_versions.rs: rewrite, keep, KeptVersion::of, KeptVersion::pushed
  - core/crates/ployzd-core/src/docker/version_ledger.rs: signing, made, ran, applied, went_in, runs, serving_copies, recall, catch_up
  - core/crates/ployzd-core/src/machine/local_machine/admission.rs: AdmittedBy, AdmittedSpec, AdmittedSpec::still_holds, KeptSelected, Standing, Standing::admits, approved_versions, versions_admit, approved_spec, operator_start_refusal, full_access, Checked::start_checked
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs: ConsumptionLog, ConsumptionLog::raise_floors, ConsumptionLog::admit_versions, floor_key
  - core/crates/ployzd-core/src/machine/local_machine/container.rs: start_container, create_and_start, create_container_admitted, recall_versions
  - core/crates/ployzd-core/src/machine/local_machine/forget.rs: forget_versions
  - core/crates/ployzd-core/src/machine/local_machine/replaced.rs: without_replaced, repeats_serving, apply_versions, kept_with
  - core/crates/ployzd-core/src/machine/local_machine/rotation.rs: unrestartable, start_fenced
  - core/crates/ployzd-core/src/mesh_peer.rs: peer_version_memories, peers_recall
  - core/crates/ployzd-core/src/machine/local_machine/rule_deploy.rs: rule_deploy_admitted, rule_floor, issued_floor
  - core/crates/ployzd-core/src/machine/local_machine/rule_grant.rs: admit_rule_grant
removed:
  - core/crates/ployz-decide/src/session_version.rs
  - core/crates/ployz-authority/src/authority/session.rs
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs: SessionAdmit, session_clock, floor_and_read_session_clock
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify the service floor

The model in `core/crates/ployz-verify/src/service_floor.rs` explores every interleaving of one Machine's floor for one Service: forgets signed honestly and eleven minutes ahead, admissions of new Containers under versions and rules (first floor read, pull, recheck before create), Operator starts of kept Containers, the removal of a key, the clock and a crash. Each floor read calls the `ployz_decide::service_floor` function the daemon calls. The module doc names the code each step copies.

The properties, in one sentence each:

- No create or Operator start passes its last floor read under an approval that floor forgot.
- No admission pulls after a first floor read that forgot its approval.
- No Operator start passes unless one kept key still covers the Container alone at or past the floor.
- The floor is always the signed time of a forget this Machine took.
- The floor never falls.
- An admitted version marked to forget has raised the floor to its own time.

A rule admission running a picked commit (`KeptSelected`) holds to the floor at both the rule's and the pick's time: `issued_floor` beside `rule_floor` in `rule_deploy_admitted`, and both in `Standing::admits`. The model explores it in a second configuration, the rule approved again (R2) beside the same rule running a commit picked before the floor (R2Picked), because adding R2Picked to the other five approvals takes minutes.

A check holds to the floor it read. A forget acknowledged between a passing read and Docker's start is the accepted handoff race, not a break.

## A replaced version

The model in `core/crates/ployz-verify/src/service_floor/replaced.rs` explores every order of up to four Deploys of three versions on two Servers, one at a time as the lease holds them, each finishing, dying partway or failing and putting the old copies back, with a person removing copies in between, a version that already serves making another copy as a drain does, and a version changing a copy without making one, as a new limit does. Each check reads both Servers' ledgers and calls `ployz_decide::replaced_version::standing`. The other Server may be off for a whole Deploy: its ledger is then missing from the check, its copies stay, and the Deploy may leave the ones it retires elsewhere running Out. Each version is signed before the first Deploy of all or right before its own first one, and each step outlasts the time a version counts as new. The properties:

- No Server makes a copy under a version that any Server, one that is off included, saw a finished Deploy of another replace.
- A version signed now makes copies while the other Server is off.
- A version with a copy on any Server that may serve still makes copies on both.
- A version that never ran is never refused, whenever it was approved.
- A version whose Deploy failed can be deployed again.
- The version that went In last still makes copies, even from none.

`each_part_of_the_decision_is_needed` breaks one of them by asking no peer, ignoring held copies, taking one that is Out for held, counting a creation or the time a copy went In as the takeover, not counting a Restore as a run, taking a Server that is off for one that remembers nothing, waiting for it whatever the approval, taking a version nobody who answers remembers for new whatever its age, not recording a version that made no copy, counting it again each time it is sent, ending it while the copy it changed is still there, recording it while a Server is off, or counting another copy of the one version that serves as a takeover. Out of scope: two versions of the same spec, as a rollback to what a push ran signs (`verify-selected-commit` covers it against that push's build), a version that changed a copy while a Server was off, which none records, one replaced while it still counts as new, clocks that differ between Servers and signers, and a Server that is gone or runs an earlier release and so remembers nothing.

## Run it

```
cd core && cargo nextest run --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' --config 'profile.dev.package.ployz-authority.opt-level=3' -p ployz-verify --all-features -E 'test(/^service_floor::/)' --no-capture
```

Green is 13 passing tests. `no_approval_below_the_floor_is_used_once_the_floor_is_read` and `a_picked_commit_is_held_to_the_floor_at_both_times` check every property and reach every `sometimes`; the first takes about 30 s, and `each_creation_after_the_forget_needs_the_decision_it_witnesses`, which explores the whole model three times, about 45 to 60 s on a shared machine. Each mutation test breaks its property:

- `the_recheck_reads_the_floor`: `still_holds` and `Standing::admits` skip the floor.
- `a_verified_build_reads_the_floor_too`: `rule_floor` runs only for a build checked online. The recheck still refuses the create, so this guard spares only the pull.
- `each_key_keeps_its_own_time`: a kept admission keeps one newest time for all its keys.
- `a_forget_ahead_is_refused_not_clamped`: a forget past the guard raises the floor to the guard.
- `a_deploy_marked_to_forget_raises_the_floor_as_it_is_admitted`: only the forget route raises the floor.
- `a_start_asks_whether_its_key_still_covers_it`: a start asks only whether its keys are trusted.
- `a_start_asks_for_every_sealed_part_the_container_opened`: a start asks whether a key covers the Service, not the Sealed parts the Container opened.
- `a_picked_commit_reads_the_floor_too`: a rule admission reads the floor at the rule's time only, not at its pick's.
- `each_creation_after_the_forget_needs_the_decision_it_witnesses`: an inclusive floor, a rule retired for good, and a floor per Cluster each leave a creation after the forget unreached.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against the function the module doc names. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

One Machine, one Service with a sibling at no floor, two honest forgets, one forget ahead, five approvals (or R2 and R2Picked), two kept Containers, key B removed and narrowed, one crash, a clock that reaches two minutes. Out of scope: a second Machine, the forget fan-out, the join that hands floors to a new Server, and signature checks. Also out: session signatures, which `admit_versions` drops before `admit` once lapsed, so a lapsed session forget beside a standing Device signature admits without raising the floor, while a forget too far ahead refuses the admission; a rule build's grant and its recheck after GitHub (`admit_rule_grant`, `consume_rule_proof`, `check_rule_build`); Full access and Local creations; `Check` reads, which raise nothing; `AdmittedBy::Legacy` starts, which read no floor; the start of a pre-upgrade copy with no kept admission that its own run handed off (`operator_start_refusal`, verify-stop-first-restore); a clock moving backwards across a crash; CI-key edits whose floor time is the parent's.
