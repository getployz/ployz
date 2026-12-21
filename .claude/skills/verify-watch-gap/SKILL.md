---
name: verify-watch-gap
description: Model-check how a Server reads one side of another owner's observation from the Waypost owner map and a direct fetch (a generation of binding, link and scan digest; a reply installed only whole and while still announced; a held value kept stale, or dropped on removal or a key reset) through lost map deliveries, link replacements, reboots, late and cut replies and timeouts, with the Stateright model in core/crates/ployz-verify/src/watch_gap.rs, which calls ployz_decide::owner::read and install. Use when a change touches core/crates/ployz-decide/src/owner.rs (Read, read, install), ViewedMachines (reconcile, generation, request, install), visible, install, Request (read, fetch) or run in core/crates/ployzd-core/src/owners/refresh.rs, Generation, matching or stamp in owners/inspection.rs, read_profile, ViewedMachines::announcement or MachineView::start in owners.rs, or the observed scan answer in list_containers and listed_volumes in core/crates/ployzd-api/src/machine_api/local.rs.
covers:
  - core/crates/ployz-decide/src/owner.rs: Read, read, install
  - core/crates/ployzd-core/src/owners/refresh.rs: ViewedMachines::reconcile, ViewedMachines::generation, ViewedMachines::request, ViewedMachines::install, visible, install, Request::read, Request::fetch, run
  - core/crates/ployzd-core/src/owners/inspection.rs: Inspection, Generation, Loaded, stamp, matching
  - core/crates/ployzd-core/src/owners.rs: read_profile, ViewedMachines::announcement, MachineView::start
  - core/crates/ployzd-api/src/machine_api/local.rs: list_containers, listed_volumes
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify watch gap

The model in `core/crates/ployz-verify/src/watch_gap.rs` follows one reader of one side of one owner's observation. Every decision is the real `ployz_decide::owner`: `read` on each map delivery, reply and timeout (`visible` and `request`), and `install` on each reply (`ViewedMachines::install`). The generation is the owner's link and scan digest, its ID fixed, as `Generation` is the owner binding, subscription and stamp.

- **The owner** rescans up to twice (a scan may be unread or empty), may be withdrawn, replaces its key once while keeping its ID, and reboots once, losing calls it had not answered.
- **The link** is dropped and reconnected or replaced, up to three links. The owner's call handler goes down and up on its own.
- **The map** (`watch_key`) delivers the owner's whole row, late or never. A delivery repairs any lost update.
- **Fetches.** Two can be out: the current one and the one it replaced, whose reply can land late. The owner answers the asked digest whole or cut, or refuses because its scan changed (`list_containers` and `listed_volumes` with `observed`). A fetch times out. A failed fetch is retried while the announcement stands, as `run` clears `missed` on its retry tick.

## Properties

- **Authorized.** A held value is from the owner binding the reader authorizes. When it breaks, a reset or removed owner's old rows still show as its own.
- **Inspected.** A held digest is a scan the owner made, so an unread side never reads as empty. When it breaks, a Server that could not read its containers looks like it runs none, and the routes and moves that read it act on nothing.
- **Complete.** A held value is a whole verified reply. When it breaks, a cut list stands for the owner's rows.
- **Fresh.** A value marked current is the live announcement, fetched over its link. When it breaks, a value from a replaced link or an older scan is labelled current.
- **Recovers.** From every reachable state, once the handler answers, the network reconnects and the map is delivered, the reader converges on the owner's scan without another owner edit. When it breaks, a reader stays stale until the owner happens to rescan.

## Run it

```sh
cd core && cargo nextest run -p ployz-verify --all-features --locked -E 'test(/^watch_gap::/)'
```

Eleven tests take about four seconds together. Green means all eleven pass:

- `the_reader_is_safe_and_converges_everywhere` checks the shipped decisions over 1,191,486 states, depth 22, from a start with a scan and one without.
- `broken_controls_have_shortest_counterexamples` takes out one control at a time (`Fault`) and prints the shortest run that breaks its property:
  - `UnreadAsEmpty` breaks "inspected": an unread side is taken as an empty scan.
  - `AcceptStale` breaks "fresh": a reply installs against the generation it asked for, not the live one.
  - `AcceptPartial` breaks "complete": a cut reply installs.
  - `KeepAcrossReset` breaks "authorized": a key reset that reuses the ID counts as the same binding.
  - `IgnoreLink` breaks "fresh": the generation leaves out the link.
  - `NoRetry` breaks "recovers": a failed fetch waits for the announcement to change.
- Nine scripted runs pin one story each: a late reply from a replaced link is refused, a lost update is repaired by the next map, a withdrawal drops the value and refuses the reply in flight, a reset owner starts from nothing, a reboot with the same digest is fetched again, an unread scan keeps the stale value until an empty scan replaces it, an owner that never read shows nothing, network progress alone never makes a value current, and a cut reply is fetched again.

## Read a counterexample

Each line is one state and the action that leaves it: the owner's key, membership, scan, link and handler, then the reader's map entry, held value, fresh flag and fetches. `Answer(i, complete)` is the owner replying to fetch slot `i` (0 is current, 1 the one it replaced), and `Receive(i)` the reader taking that reply. Replay each step against `visible`, `request`, `install` and `run` before you call it a bug. A step the code cannot take is a model error.

## Keep the model in step

- A new input to the generation (`Generation`, `ViewedMachines::generation`): add it to `Gen` and give it a `Fault` that leaves it out.
- A change to when the reader fetches, retries or drops (`request`, `run`'s `missed`, `reconcile`): change `settle` or `send`.
- A change to what the owner answers for an `observed` scan: change `Answer`.
- A failure on shipped code: replay it, and if every step is real, report the bug with the commit that introduced it. Never weaken a property to turn a run green.

## Bounds and blind spots

Bounds: one owner, one side, two rescans, one key reset, one reboot, three links, two fetches out.

The model leaves these out: the stamp's hash and serde codec, Waypost's own gap detection, the `inspection::containers` and `volumes` row checks (taken as part of a complete reply), the certificate hints the report carries, the `READS` limit and the `DEADLINE` timeout (a timeout is `Timeout`), and the service path verdict `owner::route`, which `service_path.rs` models.
