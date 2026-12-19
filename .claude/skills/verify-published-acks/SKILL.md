---
name: verify-published-acks
description: Check the proxy answers that let a rolling Deploy, LastIn, a dependency or boot cleanup advance. Use for changes to Ackers, RouteEvidence, live_routes, the proxy reads, fenced retirement, copy rotation, the publish and cleanup waits, or the choice of which copies publish a hostname.
covers:
  - core/crates/ployz-client/src/deploy/cleanup.rs
  - core/crates/ployz-client/src/deploy/exec/mod.rs
  - core/crates/ployz-client/src/deploy/exec/publish.rs
  - core/crates/ployz-client/src/deploy/machine_calls.rs
  - core/crates/ployz-client/src/deploy/schedule.rs
  - core/crates/ployz-core/src/rpc/ingress.rs
  - core/crates/ployz-core/src/service/serving.rs
  - core/crates/ployz-decide/src/caddy_load.rs
  - core/crates/ployz-decide/src/fenced_skip.rs
  - core/crates/ployz-decide/src/route_acks.rs
  - core/crates/ployz-model/src/domain/spec.rs
  - core/crates/ployzd-api/src/machine_api/local.rs
  - core/crates/ployzd-core/src/boot_pass.rs
  - core/crates/ployzd-core/src/live_routes.rs
  - core/crates/ployzd-core/src/machine/local_machine/rotation.rs
  - core/crates/ployzd-core/src/route_acks.rs
sync: 82df973110b11891b210faa8f46e10506e2f9541
---

# Verify published acknowledgements

Run the [Stateright model](../../../core/crates/ployz-verify/src/published_acks.rs) from the repository root.

```sh
cd core
cargo test --locked --release -p ployz-verify --lib -- published_acks:: --nocapture --test-threads=1
```

The membership and read decisions were checked against the `sync` commit above. Compare changes since that revision to the assumptions below before relying on a passing run.

## What a reader can know

The entry E and the owner P1 ask the proxies P1 and P2 for live answers. A remote lane has one read in flight. Its answer describes the proxy at send time. Delivery may lag or fail. A reader can count a reply only if the question covered its copies and the send followed its read floor. A daemon restart discards its lanes. P1 reads its own proxy locally.

The model calls `RouteEvidence::settled`, `widened` and `answer`. A settled load describes what Caddy and its restart file route. An uncertain load includes both possible configurations. A restarted daemon knows nothing until it checks again, even if Caddy keeps serving.

Each reader's Machine list can be complete, missing one proxy, or unread. The model calls the production `Ackers::listed`, `complete` and `unacked` decisions. The wire's `down` list stays empty. A missing entry cannot confirm or excuse a route. Both the entry wait and its decision to give up need a complete list. LastIn and boot cleanup also require every required answer. A disabled proxy must answer for itself. The boot pass looks again while its view is still settling, for at most `SETTLE`. `BootPass` can fire at any point while due, so a pass that waits and then judges is one of the explored schedules, and one that gives up keeps C0 In.

## Trace the rollout

1. C0 starts on P1. The run brings C1 In on P2. Either copy can publish a hostname. The entry may initially lack C0's row. Each reader can see changes at a different time.
2. The entry waits for C1, and P1 checks its own view too. The run can leave C0 In and report a gap if one proxy confirms and another stays silent. The wait for a dependent on P1 uses P1's view.
3. LastIn checks C1 on its owner before C0 goes Out. For a publishing C0 it needs fresh answers that route C1. A route refusal requires new answers before another attempt. The model floors LastIn at the first Out request. Production starts a fresh read on each attempt.
4. The run waits for C0 to disappear from every proxy before stopping it. For fenced retirement, the plan may have missed a stopped copy C2 that P2 still routes. The run asks for every routed copy and calls `fenced_retry_has_nothing_stale` before skipping the wait.

## Read the result

Check every invariant and every reachability witness in each enabled bound. The runs cover restarts, silent reads, uncertain loads, one lapse of a Machine list, silence during that lapse, and fenced retirement alone or with a lapse or uncertain load.

- When the run stops C0 after unlisting, no public proxy dials it. When a wait confirms C1, every proxy dials it. The fenced skip cannot overlook an unplanned routed copy.
- The run gives up its Out only when no other copy serves In. Boot cleanup needs every proxy to route the newest publishing sibling. A dependent needs the new copy In on its target's view.
- Once views settle, every reader has a complete list, all proxies have applied their inputs and all readers have current answers, no wait remains. A reachable trace also finishes a hostname removal after the list recovers. That trace alone says nothing about unfair schedules.

Each deliberate fault should yield a counterexample. In particular, `silence_is_never_a_confirmation` catches a wait giving up before any proxy dials C1. `a_wait_finishes_only_on_a_whole_machine_list` catches stopping C0 while P1 still dials it. `an_unread_machine_list_waives_no_proxy` catches boot cleanup sending C0 Out too soon. The remaining controls cover the wrong view, stale answers, question coverage, retries, restarts, doubtful loads and the stray copy.

Trace a failure through the reader's list, the question, send and delivery, the proxy's actual load and the copy being retired. Compare each step with `live_routes.rs`, `machine_api/local.rs`, `route_acks.rs`, `rotation.rs`, `boot_pass.rs` and the client's deploy waits. Correct impossible model steps and retain the property. A reproducible production step that violates it is a product finding.

## Limits

Two proxies, one entry, one run, two copies and a stray. Each enabled restart has one occurrence per role. One lapse can hide one proxy or the entire list. Each reply is an observation at one instant. The model abstracts the stream, timers, reader sharing, stop-first deploys, drains and health beyond running or stopped. It assumes an entry eventually learns the copies.

Use `route_watch` for shared rounds and the paused-clock lane tests for timing and address changes. Use `caddy_load::serving_bound` for the live DNS and Caddy check, including the conditions for a DNS-only answer. This model consumes `Routed::confirmed`. It does not simulate DNS or a disabled proxy separately. Copies without a hostname skip the proxy wait.
