---
name: verify-published-acks
description: Check the proxy answers that let a rolling Deploy, LastIn, a dependency or boot cleanup advance. Use for changes to Ackers, RouteEvidence, live_routes, the proxy reads, fenced retirement, copy rotation, the publish and cleanup waits, or the choice of which copies publish a hostname.
covers:
  - core/crates/ployz-client/src/deploy/cleanup.rs: wait_listed_until, wait_none_listed, wait_unlisted, wait_routes, wait_in_on, still_waiting, Unconfirmed::only_silent, send_out_retrying_last_in, routed_elsewhere, retire_listed, retire, ProxyWait::skips
  - core/crates/ployz-client/src/deploy/exec/mod.rs: PlanFacts::proxy_wait, PlanFacts::publishes_hostname
  - core/crates/ployz-client/src/deploy/exec/publish.rs: publish_group, owner_sees_no_proxy_routing, gaps_still_routing, leave_for_gaps, route_new, wait_new_routes
  - core/crates/ployz-client/src/deploy/exec/stop_first.rs: remove_container
  - core/crates/ployz-client/src/deploy/machine_calls.rs: read_live_routes, listed_copies
  - core/crates/ployz-client/src/deploy/schedule.rs: ServiceGroup::publishing_service, ServiceGroup::dependencies
  - core/crates/ployz-core/src/rpc/ingress.rs: Asked, Routed, RoutesRead, routes_all, routes_none, Unacked
  - core/crates/ployz-core/src/service/serving.rs: serving_containers, carried_in_view, proxy_routes, publishes_hostname_anywhere
  - core/crates/ployz-decide/src/caddy_load.rs: RouteEvidence, RouteEvidence::settled, RouteEvidence::widened, RouteEvidence::answer
  - core/crates/ployz-decide/src/fenced_skip.rs: PlannedCopies, fenced_retry_has_nothing_stale
  - core/crates/ployz-decide/src/route_acks.rs: Ackers, Ackers::listed, Ackers::complete, Ackers::unacked, Ackers::holding_back
  - core/crates/ployz-model/src/domain/spec.rs: publishes_hostname
  - core/crates/ployzd-api/src/machine_api/local.rs: read_live_routes
  - core/crates/ployzd-core/src/boot_pass.rs: SETTLE, pass, judge
  - core/crates/ployzd-core/src/live_routes.rs: LiveRoutes, Heard::routes_in, covers, read_out
  - core/crates/ployzd-core/src/machine/local_machine/rotation.rs: routed, last_in, guard_reads
  - core/crates/ployzd-core/src/mesh_peer.rs: PeerError::is_silence, peer_service_copies, peer_inventory
  - core/crates/ployzd-core/src/owners/refresh.rs: fetch
  - core/crates/ployzd-core/src/route_acks.rs: Membership, required_ackers
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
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

Each reader's Machine list can be complete, missing one proxy, or unread. A Machine that is off stays listed under its assigned name, so its proxy reads as silent, not missing. The model calls the production `Ackers::listed`, `complete` and `unacked` decisions. The wire's `down` list stays empty. A missing entry cannot confirm or excuse a route. Both the entry wait and its decision to give up need a complete list. LastIn and boot cleanup also require every required answer. A disabled proxy must answer for itself. The boot pass looks again while its view is still settling, for at most `SETTLE`. `BootPass` can fire at any point while due, so a pass that waits and then judges is one of the explored schedules, and one that gives up keeps C0 In.

## Trace the rollout

1. C0 starts on P1. The run brings C1 In on P2. Either copy can publish a hostname. The entry may initially lack C0's row. Each reader can see changes at a different time.
2. The entry waits for C1, and P1 checks its own view too. The run can report a gap if one proxy confirms and another stays silent. It then leaves C0 running, and sends a publishing C0 Out if LastIn allows that. The wait for a dependent on P1 uses P1's view.
3. LastIn checks C1 on its owner before C0 goes Out. For a publishing C0 it needs fresh answers that route C1. A route refusal requires new answers before another attempt. The model floors LastIn at the first Out request. Production starts a fresh read on each attempt. A proxy on a Server that answers nothing holds back no Out when C1 runs beside C0: a Machine's copies reach another in one scan, so that proxy hears of both together. C0 keeps running for it, and a later Deploy stops it once no proxy routes it.
4. The run waits for C0 to disappear from every proxy before stopping it. For fenced retirement, the plan may have missed a stopped copy C2 that P2 still routes. The run asks for every routed copy and calls `fenced_retry_has_nothing_stale` before skipping the wait. When the wait ends with only silent proxies left, C0 stays Out and running for a later Deploy.

## Read the result

Check every invariant and every reachability witness in each enabled bound. The runs cover restarts, silent reads, uncertain loads, one lapse of a Machine list, silence during that lapse, fenced retirement alone or with a lapse or uncertain load, and P2's Server cut off until it heals, with C1 beside C0 on P1 or on E.

- When the run stops C0 after unlisting, no public proxy dials it. When a wait confirms C1, every proxy dials it. The fenced skip cannot overlook an unplanned routed copy.
- While P2's Server is cut off, and after it heals, every proxy always dials a copy that runs. The others end on C1 alone when C1 runs beside C0. When it doesn't, C0 stays In.
- The run gives up its Out only when no other copy serves In. Boot cleanup needs every proxy to route the newest publishing sibling. A dependent needs the new copy In on its target's view.
- Once views settle, every reader has a complete list, all proxies have applied their inputs and all readers have current answers, no wait remains. A reachable trace also finishes a hostname removal after the list recovers. That trace alone says nothing about unfair schedules.

Each deliberate fault should yield a counterexample. In particular, `silence_is_never_a_confirmation` catches a wait giving up before any proxy dials C1. `a_wait_finishes_only_on_a_whole_machine_list` catches stopping C0 while P1 still dials it. `an_unread_machine_list_waives_no_proxy` catches boot cleanup sending C0 Out too soon. `an_out_past_a_silent_proxy_needs_the_new_copy_beside_it` leaves the healed proxy with nothing to dial, and `a_copy_kept_for_a_silent_proxy_keeps_running` stops C0 while P2 still dials it. The remaining controls cover the wrong view, stale answers, question coverage, retries, restarts, doubtful loads and the stray copy.

Trace a failure through the reader's list, the question, send and delivery, the proxy's actual load and the copy being retired. Compare each step with `live_routes.rs`, `machine_api/local.rs`, `route_acks.rs`, `rotation.rs`, `boot_pass.rs` and the client's deploy waits. Correct impossible model steps and retain the property. A reproducible production step that violates it is a product finding.

## Limits

Two proxies, one entry, one run, two copies and a stray. Every copy routes under one name: a rename's copies left under the old name, which the waits, the fenced skip and LastIn read under the name each routes, are out. LastIn's local-sibling read (a copy leaving there too, or not serving) is out. Each enabled restart has one occurrence per role. One lapse can hide one proxy or the entire list. Each reply is an observation at one instant. The model abstracts the stream, timers, reader sharing, stop-first deploys, rollbacks, `ployz service restart`, drains and health beyond running or stopped. A stop-first hold and the removal of a failed new copy wait through `wait_unlisted_or_cut_off`, which passes over a cut-off Server's proxy, so they are out. It assumes an entry eventually learns the copies.

Use `route_watch` for shared rounds and the paused-clock lane tests for timing and address changes. Use `caddy_load::serving_bound` for the live DNS and Caddy check, including the conditions for a DNS-only answer. This model consumes `Routed::confirmed`. It does not simulate DNS or a disabled proxy separately. Copies without a hostname skip the proxy wait.
