---
name: verify-service-path
description: Model-check when a Server's proxy routes and dials a Service's copy on another Machine - only from a complete scan and a round trip on the service path, never on the control link's word, carrying a route while a scan is partial or a daemon stops, dropping it when the path fails or the Machine's binding changes, an unmeasured copy yielding to Local, and the ack a pass gives - with the Stateright model in core/crates/ployz-verify/src/service_path.rs. Use when a change touches route or Route in core/crates/ployz-decide/src/owner.rs, Reach (bind, keep, update_down, update_unmeasured, pass) in core/crates/ployz-core/src/service/reach.rs, service_containers, serving_containers or carried_in_view in ployz-core's service.rs and service/serving.rs, or Serving::run and apply in core/crates/ployzd-core/src/serving.rs.
covers:
  - core/crates/ployz-decide/src/owner.rs: Route, route
  - core/crates/ployz-core/src/service/reach.rs: Reach, bind, keep, update_down, update_unmeasured, pass
  - core/crates/ployz-core/src/service.rs: service_containers
  - core/crates/ployz-core/src/service/serving.rs: serving_containers, carried_in_view
  - core/crates/ployzd-core/src/serving.rs: Serving, run, apply
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify the service path

The model in `core/crates/ployz-verify/src/service_path.rs` runs the daemon's own routing for one Service with two signed copies: Local, on the Machine whose proxy routes, and Remote. Each pass calls `owner::route` on Remote's scan and path result, then builds a `Reach` as `Serving::apply` does (`bind`, `keep` of the last routes, `update_down`, `update_unmeasured`, `pass`) over real `ServiceContainer`s.

Around the passes, independently: Local's copy is withdrawn and returns; Remote's control link, its daemon and each direction of its service path go up and down; a scan reads whole or partial while control and the daemon answer; the feed marks a scan unread after they stop; a probe is sent, and its result arrives late, or is lost; and Remote's binding changes once (removal or a key replaced under the same ID), which drops its scan, path result and copies.

Properties, each about the last pass except `NO_STALE_ACK`, which holds in every state:

| Property | Harm when it breaks |
| --- | --- |
| `NO_UNPROVEN_ROUTE`: Remote starts a route only from a complete scan and a round trip | clients are sent to a copy nothing proved reachable, or to a replaced Machine |
| `CARRIED_STAYS`: a carried route stays while its binding holds and its path did not fail | a partial scan or a stopped daemon takes a working copy out |
| `UNREACHABLE_OUT`: while Local serves, a Remote with no reply is routed and dialed nowhere | requests time out on a dead path while a healthy copy serves |
| `CURRENT_ROUTED`: a pass that reads Remote Current routes it | a proven copy never gets traffic |
| `LOCAL_SERVES`: every pass routes and dials Local while it serves | the local copy drops out of its own proxy |
| `UNMEASURED_YIELDS`: while Local serves, an unmeasured Remote is dialed nowhere | traffic goes to an unprobed path ahead of a healthy local copy |
| `LAST_ROUTE_STAYS`: with Local withdrawn, a carried Remote whose path did not fail is still dialed | the Service goes dark while its last copy works |
| `NO_STALE_ACK`: an ack stands only for routes from a complete scan and a round trip since | a Deploy advances on routes the proxy never proved |

Eleven `COVERAGE` rows show the branches are reached, among them a one-way failure taking Remote out while control answers, a lost result keeping Remote carried but undialed, an unmeasured Remote as the last route, routing again under a new binding, and an ack.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features --config 'profile.dev.package.ployz-core.opt-level=3' -E 'test(/^service_path::/)'
```

Green is all six tests passing. `shipped_holds_every_property` explores the whole space (1,260,512 states, about 30 seconds with ployz-core at opt-level 3) and checks every property and coverage row. The other five each apply one `Mutation` and expect the shortest path that breaks a property to end on a pass:

- `control_never_stands_in_for_the_path`: `ControlAsPath` breaks `NO_UNPROVEN_ROUTE`.
- `unknown_is_never_down`: `UnknownAsDown` breaks `CARRIED_STAYS`.
- `a_stale_scan_starts_no_route`: `FreshOnStale` breaks `NO_UNPROVEN_ROUTE` and `NO_STALE_ACK`.
- `a_binding_change_withdraws_the_carried_copy`: `CarryAcrossBinding` breaks `NO_UNPROVEN_ROUTE`.
- `an_unmeasured_remote_yields_to_local`: `UnmeasuredServes` breaks `UNMEASURED_YIELDS`.

## Read a counterexample

Each step prints what is true (local, control, daemon, the path's two directions), what the Machine holds (binding, scan, path result, routed copies), and the ack, then the action. `Pass` is one `Serving::apply`. Confirm the other actions against what feeds `apply`: the view's rows and `service_paths`, and the record's assignments. A step the code can't take is a model error. Fix the model and say so; never weaken a property to turn a run green.

## Keep it in step

- A new input to `route` or to `Reach::pass`: give the state a fact that varies it and pass it the way `apply` does.
- A change in which Machines `apply` puts in `pending`, `missing` or `unmeasured`: change `pass`'s sets to match.
- A new way to drop or keep a carried route: add a `Mutation` that takes it out and a test that expects its counterexample.

## Bounds and blind spots

Bounds: one Service, Local and one Remote, one copy each, two bindings.

Left out:

- more Remotes or copies; Held, Pending or stopped copies;
- a pass with no view at all, where `apply` marks every Machine pending and nothing is in view to carry;
- DNS publication, the Publisher's Caddy load and certificates, and the proxy's own load;
- probe timing: a missing reply is a result of `Some(false)`.
