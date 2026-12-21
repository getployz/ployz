---
name: verify-retired-fence
description: Model-check the reset fence on removed Containers' bridge addresses (Gone's arm at drain floor before stop, Held stop never arming and its restore, Retired's arm before Docker remove, disarm after failed remove, hand_out before create, rebuild from kernel PLOYZ-RETIRED at daemon start, keeper's diff-only re-apply after external flush, reboot) and proxy carried route dropping deleted rows, via core/crates/ployz-verify/src/retired_fence.rs (ployz_decide::retired_fence, ployz_core::reach::Reach). Use when a change touches core/crates/ployz-decide/src/retired_fence.rs, core/crates/ployzd-core/src/network/linux/bridge/retired.rs, stop_checked, Leaving or StopThenRemove in core/crates/ployzd-core/src/machine/local_machine/container.rs, Lifecycle::retire, create_container or join_bridge in core/crates/ployzd-core/src/docker/lifecycle.rs, install, Installed::reapply, owned_writer, write_retired or rebuild_retired in core/crates/ployzd-core/src/network/firewall.rs, carried_in_view or proxy_routes in core/crates/ployz-core/src/service/serving.rs, Reach::pass in ployz-core service/reach.rs, or Serving::apply in ployzd-core serving.rs.
covers:
  - core/crates/ployz-core/src/service/reach.rs: Reach::new, Reach::keep, Reach::pass
  - core/crates/ployz-core/src/service/serving.rs: carried_in_view, proxy_routes, serving_containers
  - core/crates/ployz-decide/src/retired_fence.rs: arm, clear, Remove, disarms, rebuild
  - core/crates/ployzd-core/src/docker/lifecycle.rs: Lifecycle::retire, create_container, join_bridge
  - core/crates/ployzd-core/src/machine/local_machine/container.rs: stop_checked, Leaving, StopThenRemove
  - core/crates/ployzd-core/src/network/firewall.rs: install, Installed::reapply, Writer, owned_writer, write_retired, rebuild_retired, apply_firewall_rules
  - core/crates/ployzd-core/src/network/linux.rs
  - core/crates/ployzd-core/src/network/linux/bridge.rs: ensure_docker_network, hand_out
  - core/crates/ployzd-core/src/network/linux/bridge/retired.rs: Retired, Retired::rebuild, Retired::arm, Retired::disarm, Retired::hand_out
  - core/crates/ployzd-core/src/network/linux/firewall_keeper.rs: keep_firewall
  - core/crates/ployzd-core/src/serving.rs: Serving::apply
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify the retired fence

The model in `core/crates/ployz-verify/src/retired_fence.rs` explores one owner Server and a stale proxy. A bare function name below is in the file the description names for it.

- **Rotation.** The owner records each Container Pending (a landed copy), In, Held or Out. An In copy goes Out, or is Held: the owner writes Held and stops it, and never arms it. A restore brings a stopped Held copy back In and starts it. A Held copy may also go Out.
- **A Gone of a running Out copy.** At the drain's floor the owner arms the address while the copy still runs. The arm may fail, and then nothing is stopped and the copy stays Out and running. Then Docker's stop, which may fail and leave the copy running, Out and fenced until a resend or a restart. A Gone of a running Pending copy stops it without arming. A stopped Pending or Out copy then goes through `retire`.
- **The owner daemon.** `Lifecycle::retire` arms a stopped Container's address, which writes nothing when the floor already armed it, then Docker's remove ends `Removed`, `Refused` (the Container stays) or, with `remove_times_out`, `TimedOut` (the answer is `Failed` and Docker removes it anyway). A remove that answered `Failed` disarms. `create_container` takes an address under `handed`, hands it out, and Docker's create lands later. A daemon restart forgets the set and the allocator's notes, and Docker finishes the creates it was sent. The next start runs `Retired::rebuild` (the chain less every address a running or stopped Container holds) and then `apply_firewall_rules`. A reboot also deletes the chain and its hook.
- **The firewall keeper.** `Installed::reapply` rewrites PLOYZ-RETIRED from the set, under the set's lock, and puts the DOCKER-USER hook back. It writes only when a hook is displaced or the chains it owns no longer list as `Writer::written` cached them after its last write; every `write_retired` and `rebuild_retired` clears that cache (`owned_writer`), so the next re-apply writes. An external flush deletes the chain and the hook, as firewalld's reload does. With `flush_keeps_chain`, it empties both and leaves the chain declared, as `iptables -F` does. With `flush_chain_only`, it empties PLOYZ-RETIRED alone and leaves the hook, as `iptables -F PLOYZ-RETIRED` does: only the cache tells the re-apply to write. The model tracks the cache only under `flush_chain_only`; with the other flushes the hook is gone, so every re-apply the cache would skip writes what the kernel already holds.
- **The stale proxy.** It dials any address. The owner's scan shows each row arrive Pending, go In and go once the Container is gone, each with lag. The scan may go stale once, and a fresh scan ends that. The pass is the real `Reach::pass` as `Serving::apply` runs it: the route the last pass kept, the rows signed, no incomplete rows, and the owner in the stale set while its scan is.

Each change to the set is one step: the set's std `Mutex`, then `writer()`, are held across the rewrite, so nothing interleaves inside it. "Fenced" means the kernel resets a SYN: the hook is in place and the chain lists the address.

The properties:

- `NO_LIVE_FENCED` (R6): while the daemon is up, no Pending, In or Held Container's address is fenced, except during that Container's own retire. An Out copy may be fenced from its arm.
- `NO_FENCED_BODY`: no create body carries a fenced address.
- `STALE_DIAL_RESET`: a dial to an address, from its arm until its next hand-out, gets a reset. For a Gone of a running Out copy the arm is the one at the drain's floor; otherwise it is the retire's first step. The exceptions: a reboot came between, a daemon restarted while a Container still held the address (a running or stopped copy between its arm and its remove; the resent Gone re-arms it), the daemon started while the chain was missing or emptied by an external flush the keeper had not yet re-applied, or such a flush is still waiting for its re-apply.
- `DELETED_NEVER_ROUTED`: no pass routes a copy whose row was deleted.

Each `COVERAGE` row is a `sometimes` that `as_shipped_keeps_every_property` must reach. For example, a stale dial to a removed Container's address gets a reset, a daemon start keeps that address fenced, a daemon start unfences a Container its retire left armed, a stale scan keeps its copy carried, the re-apply refills a chain flushed under its hook (under `flush_chain_only`), a failed arm at the floor stops nothing, a failed stop leaves a fenced running Out copy, and a Held copy restored In is never fenced.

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
| `keeps_failed_fence` | `disarms(Failed)` | `NO_LIVE_FENCED`: a refused remove leaves a Pending Container fenced |
| `reapply_snapshot_released` | the re-apply holding the set's lock across `install` | `NO_FENCED_BODY`, when the copy predates a hand-out; `STALE_DIAL_RESET`, when it predates an arm |
| `reapply_declares_only_when_missing` | `install` rewriting the chain on every re-apply | `STALE_DIAL_RESET`, with `flush_keeps_chain`: `iptables -F` empties the chain, and the re-apply puts the hook back in front of it empty |
| `rebuild_keeps_held` | `rebuild` subtracting held addresses | `NO_LIVE_FENCED`, after a restart between a Pending copy's arm and its remove |
| `arms_held_stop` | a Held stop never arms | `NO_LIVE_FENCED`: the restore brings the Held copy back In with its address fenced, so every remote proxy gets a reset |
| `arm_at_remove_only` | the arm at the drain's floor, before the stop (stage 2 armed only in `retire`) | `STALE_DIAL_RESET`: a dial between the stop and the remove times out |
| `carry_keeps_deleted` | `carried_in_view` inside `Reach::pass` | `DELETED_NEVER_ROUTED`: `proxy_routes` keeps a route whose copy is out of view while another copy is Pending |
| `owned_write_keeps_cache` | `owned_writer` clearing `Writer::written` (with `flush_chain_only`) | `STALE_DIAL_RESET`: an arm after the last re-apply, then `iptables -F PLOYZ-RETIRED`, and the re-apply finds the chain as it cached it and writes nothing |
| `hand_out_unlocked` | `hand_out` under `handed` | Nothing, even with two creates in flight (`creates_at_once: 2`). `take` notes the address in `Handed` until Docker answers, so no other create takes it, and nothing arms an address that no Container holds. The test asserts that every property holds |

- `a_flush_that_keeps_the_chain_is_refilled`: with `flush_keeps_chain`, every property holds.
- `a_flush_of_the_chain_alone_is_refilled`: with `flush_chain_only`, every property holds.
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

The bounds are two addresses, three Containers in all (one In at the start, each with one recorded rotation), one retire and one create in flight (two creates under `creates_at_once`), one daemon restart, one reboot, one external flush and one stale scan. The whole module takes about 140 s of wall time under the nightly `models` command with `--test-threads 4` on codex-vm; `arms_held_stop`, `arm_at_remove_only`, `a_flush_of_the_chain_alone_is_refilled` and the open finding each take 70 to 85 s.

These are out of scope:

- `How::Departing`, which arms nothing.
- `own_proxy_dropped` and the drain's wait on this Server's own Ingress Proxy. Its unit tests cover the predicate; whether what the proxy published matches what Caddy runs belongs to verify-caddy-load.
- A landed copy going In, and a `Stopped` want. The first Container carries every In, Held and Out path, and a Held stop is the stop that never arms.
- The proxy replica's row reading Held or Out. The stale proxy dials any address regardless.
- A Held stop's own steps: the Held write, the drain and the stop are one step here, since none of them touches the fence.
- Two retires of one Container. `retire` inspects before it arms, so a second retire racing the first could arm an address that a create has since handed out. Nothing here shows that two can run at once.
- `join_bridge` and the boot's `pin_members`, which use the same `hand_out`.
- A failed Docker listing at daemon start, which fences nothing.
- An external flush while the daemon is down.
- A create that Docker lands after a restart's rebuild.
- `Reach::bind`, unmeasured Machines and `reachable` in `Reach::pass`; every row is signed.
- Down Machines.
- Failed iptables writes.

A green model says nothing about any of these.

The header's `sync:` commit is the main this model was checked against. Code in the description's list that changed after it has not been rechecked.
