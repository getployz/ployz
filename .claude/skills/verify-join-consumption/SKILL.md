---
name: verify-join-consumption
description: Model-check the one answer each join approval gives on the entry Machine (approve_join, give_way_to_a_fresh_approval and release_join, enter_join, admit_join and draft_join, consume_join, Share with an approval, the confirmation and settle_join, the clock floor and pass_or_keep_refusal) against a crash, a clock turned back, and a Register and a Share for the same joiner, with the Stateright model in core/crates/ployz-verify/src/join_consumption.rs. Use when a change touches ConsumptionLog's join or draft verbs, observed_now or pass_or_keep_refusal in core/crates/ployzd-core/src/machine/local_machine/consumption.rs, join_approval.rs, publish_assignment or replay_join in register.rs, or share_sealing_key in sealing.rs.
covers:
  - core/crates/ployz-authority/src/authority/validity.rs
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs
  - core/crates/ployzd-core/src/machine/local_machine/join_approval.rs
  - core/crates/ployzd-core/src/machine/local_machine/register.rs
  - core/crates/ployzd-core/src/machine/local_machine/sealing.rs
sync:
---

# Verify join consumption

The model in `core/crates/ployz-verify/src/join_consumption.rs` follows one joiner X and the entry Machine that admits it. The entry's `consumption.db` holds the clock floor, the stored answer and X's draft, and each step is one transaction that a crash keeps whole or loses whole. X waits for one key, so it refuses an answer under `OtherKey` and can be approved again with `WaitedKey`, whose window closes later. Window decisions call `ployz_core::authority::validity::verify`.

Each action copies this code in `core/crates/ployzd-core/src/machine/local_machine/`:

- `Approve`: `approve_join` in join_approval.rs (`verify_join`, `require_replaceable`, then `ConsumptionLog::approve_join`).
- `RegisterAdmit`: `publish_assignment` in register.rs up to the consume: `give_way_to_a_fresh_approval` and `release_join`, `enter_join` (a replay runs `redraft_refused_join`), then `admit_join`, which verifies the draft's approval or drafts the join.
- `RegisterConsume` and `ShareConsume`: `ConsumptionLog::consume_join`, then the reply.
- `ShareAdmit`: `share_sealing_key` in sealing.rs with an approval. It needs X's row, so it runs only once the row is out.
- `Confirm`: `replay_join` with a confirmation, which settles the join (`settle_join`) before the row goes out.
- `RowArrives`: X's row comes from another entry that admitted it without a Sealing Key.
- `Tick`, `RollBack` and `Crash`: the clock moving on, turned back once, and a crash that loses requests in flight.

A Share takes the whole Machine (`Work::Whole`) and a Register takes membership work (`Work::Members`), so the two never run at once.

A check that refuses keeps the floor (`pass_or_keep_refusal`). A check that passes leaves the floor to the step that uses the approval.

The properties:

- An approval answers once, and again only after a fresh approval released its answer.
- No answer is minted while another one stands unreleased.
- Every answer handed out is on record, or was released.
- A confirmed answer is never released.
- No approval passes after the floored clock saw its window close.
- The record never holds an answer beside a draft still approved with it.

## Run it

```
cd core && cargo test -p ployz-verify join_consumption -- --nocapture
```

It takes about a second. Green means the shipped model passes every property and reaches every `sometimes`, and each mutation breaks its property:

- `the_answer_and_the_draft_are_one_write`: the answer and the draft live in two files.
- `two_files_still_answer_once`: that split is still safe, because `enter_join` replays.
- `the_answer_is_recorded_before_it_goes_out`: the reply goes out before the record.
- `a_refusal_keeps_the_floor`: a refused check doesn't keep the floor.

## Real bug or model error

Treat a counterexample as a lead. Check each step of the printed story against the function the module doc names. If the code can't take a step, it's a model error: fix the model and say so. If every step matches, it's a finding, so keep the property.

## Bounds and blind spots

The model covers one entry, one joiner, two approvals, three clock minutes, one rollback and one crash. Out of scope: a second entry Machine, the signature and bootstrap checks, and Members removed. A resend of an approval whose answer a fresh approval released may answer X again. That gives X nothing it didn't already hold, so the first property allows it.
