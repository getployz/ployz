---
name: verify-service-path
description: Model-check when a Server's proxy routes and dials a copy on another Machine, and when its ack stands. Use when a change touches route in ployz-decide's owner.rs, ployz-core's service.rs, service/reach.rs or service/serving.rs, ployzd-core's serving.rs, or the gate that refuses a copy no proxy could confirm.
covers:
  - core/crates/ployz-decide/src/owner.rs: Route, Route::confirms, route
  - core/crates/ployz-core/src/service/reach.rs: Reach, bind, keep, update_down, update_unmeasured, pass
  - core/crates/ployz-core/src/service.rs: service_containers
  - core/crates/ployz-core/src/service/serving.rs: serving_containers, carried_in_view, proxy_routes, next_route, reachable_routes
  - core/crates/ployzd-core/src/serving.rs: Serving, run, apply
  - core/crates/ployzd-api/src/machine_api/local.rs: check_container
  - core/crates/ployzd-core/src/network/path.rs: service_paths, answered
  - core/crates/ployzd-core/src/owners.rs: ViewedMachines::reproject, ViewedMachines::project
  - core/crates/ployzd-core/src/owners/refresh.rs: ViewedMachines::route, ViewedMachines::holding_up, ViewedMachines::collisions, ViewedMachines::reconcile
  - core/crates/ployzd-core/src/machine/local_machine.rs: holding_up_routes, require_confirmable_routes
  - core/crates/ployzd-core/src/machine/local_machine/container.rs: admit_ensure
  - core/crates/ployzd-core/src/runtime_probe.rs: probe_paths
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify the service path

The model in `core/crates/ployz-verify/src/service_path.rs` runs the daemon's own routing for one Service with two signed copies: Local, on the Machine whose proxy routes, and Remote. Each pass calls `owner::route` on Remote's scan and path result, then builds a `Reach` as `Serving::apply` does (`bind`, `keep` of the last routes, `update_down`, `update_unmeasured`, `pass`) over real `ServiceContainer`s.

Around the passes, independently: Local's copy is withdrawn and returns; Remote's control link, its daemon and each direction of its service path go up and down; a scan reads whole or partial while control and the daemon answer; the feed marks a scan unread after they stop; a probe is sent, and its result arrives late, or is lost; and Remote's binding changes once (removal or a key replaced under the same ID), which drops its scan, path result and copies.

A second instance (`deploys: true`) adds deploys of Local's Service, over a Local that stays and one binding. A deploy starts its version only when `Route::confirms` allows an ack now, as `admit_ensure` checks before it creates a copy of a Service that publishes a hostname, and `check_container` before a stop-first deploy takes the old copy out, and is refused otherwise. `require_confirmable_routes` first gives a scan or probe under way `ROUTES_SETTLE` to finish; here that is a refusal and another try. One that started finishes on an ack, or gives up while no pass could give one and leaves its version serving. A deploy may be tried again at any point.

Properties, each about the last pass except `NO_STALE_ACK` and `RETRY_ADDS_NONE`, which hold in every state:

| Property | Harm when it breaks |
| --- | --- |
| `NO_UNPROVEN_ROUTE`: Remote starts a route only from a complete scan and a round trip | clients are sent to a copy nothing proved reachable, or to a replaced Machine |
| `CARRIED_STAYS`: a carried route stays while its binding holds and its path did not fail | a partial scan or a stopped daemon takes a working copy out |
| `UNREACHABLE_OUT`: while Local serves, a Remote with no reply is routed and dialed nowhere | requests time out on a dead path while a healthy copy serves |
| `CURRENT_ROUTED`: a pass that reads Remote Current routes it | a proven copy never gets traffic |
| `LOCAL_SERVES`: every pass routes and dials Local while it serves | the local copy drops out of its own proxy |
| `UNMEASURED_YIELDS`: while Local serves, an unmeasured Remote is dialed nowhere | traffic goes to an unprobed path ahead of a healthy local copy |
| `LAST_ROUTE_STAYS`: with Local withdrawn, a carried Remote whose path did not fail is still dialed | the Service goes dark while its last copy works |
| `NO_STALE_ACK`: an ack stands only for routes from a complete scan and a round trip since, or, while Local serves, without a Remote that gives no reply | a Deploy advances on routes the proxy never proved |
| `RETRY_ADDS_NONE`: while a Remote that answers pings isn't read whole, retried deploys leave no second version serving | each retry adds one more version that answers visitors |

Fourteen `COVERAGE` rows show the branches are reached, among them a one-way failure taking Remote out while control answers, a lost result keeping Remote carried but undialed, an unmeasured Remote as the last route, routing again under a new binding, an ack of both copies, an ack of Local while Remote gives no reply, a deploy refused after one failed over a silent daemon, and one that finishes once Remote gives no reply.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features --config 'profile.dev.package.ployz-core.opt-level=3' -E 'test(/^service_path::/)'
```

Green is all nine tests passing. `shipped_holds_every_property` (1,275,872 states) and `deploys_hold_every_property` (749,280 states) explore their whole spaces and check every property and coverage row, in about 12 seconds together with `--release`. The other seven each apply one `Mutation` and expect the shortest path that breaks a property to end on a pass, or on a deploy giving up:

- `control_never_stands_in_for_the_path`: `ControlAsPath` breaks `NO_UNPROVEN_ROUTE`.
- `unknown_is_never_down`: `UnknownAsDown` breaks `CARRIED_STAYS`.
- `a_stale_scan_starts_no_route`: `FreshOnStale` breaks `NO_UNPROVEN_ROUTE` and `NO_STALE_ACK`.
- `a_binding_change_withdraws_the_carried_copy`: `CarryAcrossBinding` breaks `NO_UNPROVEN_ROUTE`.
- `an_unmeasured_remote_yields_to_local`: `UnmeasuredServes` breaks `UNMEASURED_YIELDS`.
- `an_unproven_pass_is_never_acked`: `AcksUnproven` breaks `NO_STALE_ACK`.
- `a_retry_starts_nothing_the_proxy_cannot_confirm`: `StartsUnconfirmable` breaks `RETRY_ADDS_NONE`.

## Read a counterexample

Each step prints what is true (local, control, daemon, the path's two directions), what the Machine holds (binding, scan, path result, routed copies), and the ack, then the action. `Pass` is one `Serving::apply`. Confirm the other actions against what feeds `apply`: the view's rows and `service_paths`, and the record's assignments. A step the code can't take is a model error. Fix the model and say so; never weaken a property to turn a run green.

## Keep it in step

- A new input to `route` or to `Reach::pass`: give the state a fact that varies it and pass it the way `apply` does.
- A change in which Machines `apply` puts in `pending`, `missing` or `unmeasured`: change `pass`'s sets to match.
- A new way to drop or keep a carried route: add a `Mutation` that takes it out and a test that expects its counterexample.

- A new step that waits on every proxy: call `require_confirmable_routes` before what it can't take back, and give the model that step.

## Bounds and blind spots

Bounds: one Service, Local and one Remote, one copy each, two bindings.

Left out:

- more Remotes or copies; Held, Pending or stopped copies;
- a pass with no view at all, where `apply` marks every Machine pending and nothing is in view to carry;
- DNS publication, the Publisher's Caddy load and certificates, and the proxy's own load;
- a proxy whose own evidence is whole while another Server's isn't, such as a Server cut off from only some of the others: a deploy there can still start a version nobody else confirms;
- what else makes `apply` withhold an ack: a disputed member in `incomplete_ids`, a Container ID two Machines report, and Local's own scan or ingress role behind the record. `holding_up` reads none of them, so none of them alone stops a copy from starting here, and deploys of successive versions during a dispute can each leave one serving;
- probe timing: a missing reply is a result of `Some(false)`.
