---
name: verify-held-rows
description: Model-check that a Container row a Machine holds between scans never stays wrong. Use when a change touches the scan loop in ployzd-core's docker/observe.rs (watch_docker_events, sync_observations, Scope, Held, Seen) or which spec_store.rs writes republish.
covers:
  - core/crates/ployzd-core/src/docker/mod.rs: inspect_managed_run
  - core/crates/ployzd-core/src/docker/observe.rs: Scope, Held, Seen, watch_docker_events, sync_observations, retry_watch
  - core/crates/ployzd-core/src/docker/spec_store.rs: republish, republish_replaced_copy, set_rotation_from, put_created, adopt_restored, remove_keeping, release_handoff, end_handoff, replace_spec, set_stopped
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify held rows

A scan inspects the Containers Docker's events named and publishes the rest as it holds them. The model in `core/crates/ployz-verify/src/held_rows.rs` runs that loop over two Containers. It copies the loop by hand, since the loop has no pure decision to call.

A row is only whether it still matches Docker and the spec store, so changes, writes, failures and reconnects are unlimited. A change can land at any step, during a scan too, with its event sent late or never. A store write and its wake are two steps.

- **Read again.** A published row that no longer matches has something coming that reads it: its event, a wake, the scan under way, or, for a change no event announced, the 30-second full scan. When it breaks, Cloud and routing keep a dead copy as running until something else happens to that Container.
- Two `sometimes`: a named scan publishes, and a full scan replaces a stale row.

## Run it

```sh
cd core && cargo nextest run -p ployz-verify --all-features --locked -E 'test(/^held_rows::/)'
```

Both tests pass in under a second:

- `every_row_that_stopped_matching_is_read_again` checks the shipped loop.
- `each_safeguard_taken_out_leaves_a_stale_row` takes out one safeguard at a time and prints the shortest run that breaks the property: events that land during a scan stay for the next, a scan that failed an inspect holds nothing, a new event stream starts from a full scan, a store write wakes one, and the 30-second scan inspects everything.

## Read a counterexample

Each line is the published rows, the held rows and the scan under way, then the step that leaves them. `false` is a row that no longer matches. Replay it against `watch_docker_events` and `sync_observations`. A step the code cannot take is a model error. Never weaken the property to turn a run green.

## Keep it in step

- A new reason to scan, or to skip an inspect: add the action, and a `Fault` that leaves it out.
- A new spec-store write that shows on a row must republish. The model has one `Write`; the tests in `observe.rs` name each.

## Bounds and blind spots

Bounds: two Containers.

Left out, each held by a test in `observe.rs`: rows read while this Machine changes the Container, HTTP checks, doors at rest, and Containers that vanish. Also left out: a constant stream of events that never lets the debounce end, and Docker sending an event before its change can be read.
