---
name: verify-retired-fence
description: Model-check the reset fence on removed Containers' bridge addresses (Retired's arm before Docker's remove, the disarm after a failed remove, hand_out before a create, rebuild from the kernel's PLOYZ-RETIRED at daemon start, the keeper's re-apply after an external flush, a reboot) and the proxy's carried route dropping deleted rows, with the Stateright model in core/crates/ployz-verify/src/retired_fence.rs, which calls ployz_decide::retired_fence and ployz_core::carried_in_view. Use when a change touches core/crates/ployz-decide/src/retired_fence.rs, core/crates/ployzd/src/network/linux/bridge/retired.rs, Lifecycle::retire, create_container or join_bridge in core/crates/ployzd/src/docker/lifecycle.rs, install, Installed::reapply, write_retired or rebuild_retired in core/crates/ployzd/src/network/firewall.rs, carried_in_view or proxy_routes in core/crates/ployz-core/src/service/serving.rs, or Reach::pass in core/crates/ployzd/src/reach.rs.
---

# Verify the retired fence

The model in `core/crates/ployz-verify/src/retired_fence.rs` explores one owner Server and a stale proxy. A bare function name below is in the file the description names for it.

- **The owner daemon.** `Lifecycle::retire` arms a Container's address, then Docker's remove ends `Removed`, `Refused` (the Container stays) or, with `remove_times_out`, `TimedOut` (the answer is `Failed` and Docker removes it anyway). A remove that answered `Failed` disarms. `create_container` takes an address under `endpoint_creates`, hands it out, and Docker's create lands later. A daemon restart forgets the set and the allocator's notes, and Docker finishes the creates it was sent. The next start runs `Retired::rebuild` (the chain less every address a live Container holds) and then `apply_firewall_rules`. A reboot also deletes the chain and its hook.
- **The firewall keeper.** `Installed::reapply` rewrites PLOYZ-RETIRED from the set, under the set's lock, and puts the DOCKER-USER hook back. An external flush deletes the chain and the hook, as firewalld's reload does. With `flush_keeps_chain`, it empties both and leaves the chain declared, as `iptables -F` does.
- **The stale proxy.** It dials any address. Its replica's rows arrive Pending, go In, lose a column (incomplete), come back whole and get deleted once the Container is gone, each with lag. `Reach::pass` carries the route through the real `carried_in_view` and `proxy_routes`.

Each change to the set is one step: the set's std `Mutex`, then `writer()`, are held across the rewrite, so nothing interleaves inside it. "Fenced" means the kernel resets a SYN: the hook is in place and the chain lists the address.

The properties:

- `NO_LIVE_FENCED` (R6): while the daemon is up, no live Container's address is fenced, except during that Container's own retire.
- `NO_FENCED_BODY`: no create body carries a fenced address.
- `STALE_DIAL_RESET`: a dial to an address, from its retire's first step until its next hand-out, gets a reset. The exceptions: a reboot came between, the daemon started while the chain was missing or emptied by an external flush the keeper had not yet re-applied, or such a flush is still waiting for its re-apply.
- `DELETED_NEVER_ROUTED`: no pass routes a copy whose row was deleted.

Each `COVERAGE` row is a `sometimes` that `as_shipped_keeps_every_property` must reach. For example, a stale dial to a removed Container's address gets a reset, a daemon start keeps that address fenced, a daemon start unfences a Container its retire left armed, and an incomplete row's copy stays carried.

## Run it

```
cd core && CARGO_TARGET_DIR=target-model2 cargo test -p ployz-verify --release retired_fence -- --test-threads=1 --nocapture
```

Use a private target dir and delete it afterwards. One test thread keeps each story under its test's name. Green means:

- `as_shipped_keeps_every_property`: every property holds and every row is reached.
- One test per `Broken` flag. Each breaks the property named here, and the printed story is its counterexample:

| Flag | Guard it removes | Breaks |
|---|---|---|
| `arm_after_remove` | arm before Docker's remove | `STALE_DIAL_RESET` (a dial between the remove and the arm); `NO_LIVE_FENCED` (the arm lands on the next holder) |
| `keeps_failed_fence` | `disarms(Failed)` | `NO_LIVE_FENCED`: a refused remove leaves the Container fenced |
| `reapply_snapshot_released` | the re-apply holding the set's lock across `install` | `NO_FENCED_BODY`, when the copy predates a hand-out; `STALE_DIAL_RESET`, when it predates an arm |
| `reapply_declares_only_when_missing` | `install` rewriting the chain on every re-apply | `STALE_DIAL_RESET`, with `flush_keeps_chain`: `iptables -F` empties the chain, and the re-apply puts the hook back in front of it empty |
| `rebuild_keeps_held` | `rebuild` subtracting held addresses | `NO_LIVE_FENCED`, after a restart between the arm and the remove |
| `carry_keeps_deleted` | `carried_in_view` | `DELETED_NEVER_ROUTED`: `proxy_routes` keeps a route whose copy is out of view while another copy is Pending |
| `hand_out_unlocked` | `hand_out` under `endpoint_creates` | Nothing, even with two creates in flight (`creates_at_once: 2`). `take` notes the address in `Handed` until Docker answers, so no other create takes it, and nothing arms an address that no Container holds. The test asserts that every property holds |

- `a_flush_that_keeps_the_chain_is_refilled`: with `flush_keeps_chain`, every property holds.
- One open finding, `finding_a_timed_out_remove_unfences_a_removed_container`, a test that expects the break and checks that the other properties hold. Docker's remove times out and completes. `retire` reads `Failed` and disarms, so the removed Container's address times out for a stale dial until its next hand-out. That is main's 500 ms dial timeout, an accepted fallback: the fence never stays on a Container that may still exist.

## Real bug or model error

Treat a counterexample as a lead. Check each step of the story against the code. A step the code can't take is a model error: fix the model and say so. If every step matches, it's a finding: keep the property and report the story.

## Keep the model in step

When a change alters the fence:

1. Change the matching `Action` arm and its `reads_as` line.
2. A new guard gets a `Broken` flag and a test naming the property it keeps.
3. A fix for a finding flips its test to assert that the property holds. Keep the test.
4. A new outcome gets a `COVERAGE` row.

## Bounds and blind spots

The bounds are two addresses, three Containers in all (one In at the start), one retire and one create in flight (two creates under `creates_at_once`), one daemon restart, one reboot, one external flush and one incomplete row. The shipped model has about 1.86 million states. The whole run takes about 5 minutes in release on codex-vm.

These are out of scope:

- `How::Departing`, which arms nothing.
- Two retires of one Container. `retire` inspects before it arms, so a second retire racing the first could arm an address that a create has since handed out. Nothing here shows that two can run at once.
- `join_bridge` and the boot's `pin_members`, which use the same `hand_out`.
- A failed Docker listing at daemon start, which fences nothing.
- An external flush while the daemon is down.
- A create that Docker lands after a restart's rebuild.
- `signed_view` and `KeptNames` in `Reach::pass`.
- Down Machines.
- Failed iptables writes.

A green model says nothing about any of these.

Sync commit: `771d89ad57`, the re-apply that rewrites PLOYZ-RETIRED from the set. Code in the description's list that changed after it has not been rechecked.
