---
name: verify-route-watch
description: Model-check how one Deploy run's waiters share live route reads and hand off a dropped leader's round. Use when a change touches ployz-decide's route_rounds.rs, or ployz-client's machine_calls/route_watch.rs, watched_routes_once or wait_routes.
covers:
  - core/crates/ployz-client/src/deploy/cleanup.rs: wait_routes, wait_unlisted_or_cut_off, ACK_POLL, UNANSWERED_READS_FOR
  - core/crates/ployz-client/src/deploy/machine_calls.rs: Observer, poll_routes, read_live_routes, answer_of
  - core/crates/ployz-client/src/deploy/machine_calls/route_watch.rs: RouteWatch, Place
  - core/crates/ployz-client/src/deploy/machine_calls/transport.rs: watched_routes_once, resolved
  - core/crates/ployz-decide/src/route_rounds.rs: Rounds, Ticket, Step, Rounds::join, Rounds::step, Rounds::step_beside_out, Rounds::send, Rounds::answer, Rounds::leave
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify route watch

The model in `core/crates/ployz-verify/src/route_watch.rs` explores every interleaving of up to three waiters, each reading one of two Services through one of two observers (an owner and the entry). A waiter joins its observer's open round, wakes and steps, leads a round nobody leads once no earlier read of its observer is out, sleeps until the round's start, sends it, and has its read answered. The clock ticks only while a leader sleeps toward its start. Up to two waiters are dropped at any point: waiting, leading before the send, or with the read out, as a cancel does, and as `wait_unlisted_or_cut_off` does when it starts its wait again. Every decision is the real `ployz_decide::route_rounds` (`join`, `step`, `send`, `answer`, `leave`); the model re-states only the tokio waiting around it, as the module doc says.

The properties, in one sentence each:

- Every answer a waiter takes came from a read sent after that waiter asked.
- Every answer comes from a read through the waiter's observer that named its Service.
- One observer's reads go out at least `ACK_POLL` apart.
- An observer has at most one read out.
- No read goes out unless a waiter still waits on a Service it names.
- An observer's lane reads a proxy only while one of its waiters has a read out.
- While any waiter is still waiting, some step other than a join or a drop is open to it, so nobody waits forever.

Each `sometimes` is reached: a waiter whose leader was dropped mid-send takes a later read's answer, a round whose first leader was dropped before sending is led by another waiter and answered, two waiters share one read, and both observers have a read out at once.

## Run it

```
cd core && cargo test -p ployz-verify route_watch -- --nocapture
```

Green means the shipped model keeps every property and reaches every `sometimes`, and each mutation test breaks its property:

- `the_leader_waits_for_its_start`: the leader sends as soon as it leads, so two reads go out within `ACK_POLL`.
- `a_waiter_leads_only_once_the_read_out_is_answered`: a waiter leads the round open now while its observer's earlier read is still out (`Rounds::step_beside_out`, behind ployz-decide's `verify-mutations` feature), so one observer has two reads out.
- `a_lane_stops_reading_once_its_polls_return`: a lane keeps reading after its observer's last read was answered, as a lane that outlived its wait would.
- `a_dropped_waiter_leaves_its_round`: a dropped waiter leaves nothing, as a future without `Place`'s `Drop` would, so a dropped leader strands its round.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against `route_watch.rs` and `route_rounds.rs`. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

Three waiters, two observers, two Services, two drops, `ACK_POLL` as two clock ticks. Four waiters run out of memory in the checker. Out of scope: what a read returns (the answer is the read's number), the observer's own lanes to each proxy (one read in flight, its floor and its silence, which `verify-published-acks` models), read errors (one answer reaches every waiter alike; `wait_routes` in deploy/cleanup.rs reads again after one that went unanswered, until `UNANSWERED_READS_FOR`), and the `Notify` wiring and the `yield_now` before a send, which `route_watch_tests.rs` covers on the tokio clock.
