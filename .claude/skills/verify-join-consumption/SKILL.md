---
name: verify-join-consumption
description: Model-check the one answer each join approval gives on the entry Machine (approve_join, give_way_to_a_fresh_approval and release_join, enter_join, redraft_refused_join, admit_join and draft_join, consume_join, held_cluster_key before the consume, the confirmation through settle_join, publish_member and the MAC'd restrictions, resume_membership, the clock floor and pass_or_keep_refusal) against a crash, a clock turned back, and X's row arriving from another entry, with the Stateright model in core/crates/ployz-verify/src/join_consumption.rs. Use when a change touches ConsumptionLog's join or draft verbs, observed_now or pass_or_keep_refusal in core/crates/ployzd-core/src/machine/local_machine/consumption.rs, join_approval.rs, publish_assignment, replay_join or confirm_registration in register.rs, publish_member or resume_membership in directory.rs, or the join-approval refusal in share_sealing_key in sealing.rs.
covers:
  - core/crates/ployz-authority/src/authority/validity.rs: verify
  - core/crates/ployz-decide/src/join_consumption.rs: confirm, Confirmation
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs: ConsumptionLog::approve_join, ConsumptionLog::release_join, ConsumptionLog::draft_join, ConsumptionLog::consume_join, ConsumptionLog::settle_join, observed_now, pass_or_keep_refusal
  - core/crates/ployzd-core/src/machine/local_machine/directory.rs: publish_member, resume_membership
  - core/crates/ployzd-core/src/machine/local_machine/join_approval.rs: approve_join, verify_registration, require_replaceable, active_member, give_way_to_a_fresh_approval, enter_join, redraft_refused_join, admit_join, draft_join, consume_join
  - core/crates/ployzd-core/src/machine/local_machine/register.rs: publish_assignment, require_unused, replay_join, confirm_registration
  - core/crates/ployzd-core/src/machine/local_machine/sealing.rs: share_sealing_key
  - core/crates/ployzd-core/src/machine/local_machine/sealing_recovery.rs: held_cluster_key
  - core/crates/ployzd-core/src/machine/local_machine/turns.rs: finish_members, boot_members_claim
  - core/crates/ployzd-core/src/sealing_key.rs: restrict_join
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify join consumption

The model in `core/crates/ployz-verify/src/join_consumption.rs` follows one joiner X and the entry Machine that admits it. The entry's `consumption.db` holds the clock floor, the stored answer and X's draft. Each step is one transaction, and a crash keeps it whole or loses it whole. X waits for one key, so it refuses an answer under `OtherKey`, and a person can approve it again with `WaitedKey`, whose window closes later. Window decisions call `ployz_core::authority::validity::verify`.

Only Register answers a join. `share_sealing_key` refuses any request that carries a join approval, so the joiner gets the Sealing Key only in its Register capsule, and the model has no Share.

Approve, Register and the confirmation each run inside one members turn (`finish_members` in turns.rs), so none starts while another holds it (`Turn`). `resume_membership` takes the same claims at boot (`boot_members_claim`). A crash ends the turn. Ticks, the clock rollback and X's row arriving from another entry don't wait for the turn.

Each action copies this code in `core/crates/ployzd-core/src/machine/local_machine/`:

- `Approve`: `approve_join` in join_approval.rs: `verify_registration`, then `require_replaceable` and `active_member` when an answer is stored, then `ConsumptionLog::approve_join`.
- `Register(ClusterKey)`: `publish_assignment` in register.rs up to the consume. While X's row is absent, `give_way_to_a_fresh_approval` runs first and calls `release_join`. Then `enter_join`. A stored answer is replayed (`redraft_refused_join` runs first while the row is absent). A fresh join reads the Cluster's Sealing Key once (`held_cluster_key` in sealing_recovery.rs) and refuses with `JoinNeedsClusterKey` when the entry holds none. A fresh join with X's row already out is refused (`require_unused`). Otherwise `admit_join` verifies the draft's approval or drafts the join.
- `Consume`: `ConsumptionLog::consume_join` (keep the floor, check the window, write the answer, unapprove the keyed draft), then the reply.
- `Confirm`: `replay_join` with a confirmation, through `confirm_registration`: `Settle` verifies the window and runs `settle_join`, and `Replay` of a settled join checks no window.
- `Publish`: `publish_member` in directory.rs, then the restrictions the Sealing Key MACs (`restrict_join`) go to X.
- `Resume`: `resume_membership` after a restart publishes a settled join that never went out.
- `RowArrives`: another entry publishes X's row under its own approval for the same allocation.
- `Tick`, `RollBack` and `Crash`: the clock moves on, is turned back once, and the entry crashes, losing its turn.

When a check refuses, it keeps the floor (`pass_or_keep_refusal`). When a check passes, the step that uses the approval keeps the floor.

The properties:

- An approval answers once, and again only after a fresh approval released its answer.
- No answer is minted while another one stands unreleased.
- Every answer handed out is on record or was released.
- A confirmed answer survives a crash and is never released.
- No approval passes once the floored clock has seen its window close.
- The record never holds an answer beside a draft that is still approved with it.
- X takes its restrictions only for a settled join whose row is out.
- Every answer on record carries the Cluster's Sealing Key.

## Run it

```
cd core && cargo test -p ployz-verify join_consumption -- --nocapture
```

The check takes well under a second (5,354 states, depth 22). Green means the shipped model passes every property and reaches every coverage row, and each row becomes unreachable once its omission is applied:

- the give-way row without `NoGiveWay`.
- the late confirmation row without `ReplayRechecksWindow`.
- the restart row without `NoResume`.

Each mutation breaks its property:

- `settlement_survives_a_crash_before_publication`: a crash before publication forgets the settlement.
- `the_answer_and_the_draft_are_one_write`: the answer and the draft live in two files.
- `two_files_still_answer_once`: that split is still safe, because `enter_join` replays.
- `the_answer_is_recorded_before_it_goes_out`: the reply goes out before the record.
- `a_refusal_keeps_the_floor`: a refused check doesn't keep the floor.
- `restrictions_follow_settlement_and_publication`: the restrictions go out before `publish_member`.
- `a_join_is_admitted_only_with_the_cluster_key`: Register with no key admits anyway and records an answer with no capsule, as before 19fd6f4517.

## Real bug or model error

Treat a counterexample as a lead. Check each step of the printed story against the function the module doc names. If the code can't take a step, it's a model error: fix the model and say so. If every step matches, it's a finding, so keep the property.

## Bounds and blind spots

The model covers one entry, one keyed joiner, two approvals, three clock minutes, one rollback and one crash. It leaves out:

- a second entry's own consumption. Only its published row is modeled, and only for the same allocation.
- an approval carried in the Register request instead of the draft. That one leaves no draft, so nothing can replace its answer.
- unkeyed joiners, whose drafts `consume_join` deletes.
- the signature, bootstrap and Grant preflight checks, and Members removed.
- an approval for another Cluster, which `publish_assignment` refuses after `admit_join` (`MismatchField::Cluster`). The model has one Cluster.
- `JoinReply::Share` rows an older release stored. Register refuses them as consumed.

The model allows one exception to the first property. A resend of an approval whose answer a fresh approval released may answer X again. That gives X nothing it didn't already hold.
