---
name: verify-pass-land
description: Model-check a Service Move's Baton pass, take and Mirror landing against the ZFS handoff of the copies it leaves (a pass back before or after the landing, crashes and boot, sent-again takes, departures of a landed root Docker never registered, resets that lose the Baton records, a third Server pulling and asking for a point, and a former holder promoting its own copy), with the Stateright model in core/crates/ployz-verify/src/pass_land.rs. Use when a change touches hand_pass, slots_in, hand_take or taken_by in ployzd-core's machine/local_machine/baton/hand.rs, roots_of, baton_promote_turn or the boot end of a Passing record in baton.rs, naming in docker/baton_gate.rs, mirror_land in ployzd-volplugin's volume_plugin/mirror.rs, freeze_root in volume_plugin/departure.rs, the promote mark in volume_plugin/marks.rs, own_at or copy_handoff in volume_plugin/handoff.rs, or begin_pass, end_pass, failed_steps, leaving, take, Here or unfenced in ployz-decide's baton.rs, or handoff, promote_gate or departure_owns in ployz-decide's volume_handoff.rs.
---

# Verify a Move's pass, landing and handoff

The model in `core/crates/ployz-verify/src/pass_land.rs` starts with B holding the Baton on Volume V and a writable root at point P, C holding a Mirror of P that a stamped Mirror start made, and D holding nothing. Cloud's Move run passes number 1 from B to C, naming V2 at P, and C takes it and lands its Mirror as V2's root, which stays unregistered (`ployz:promote`) since no Container starts on C. Cloud may go back instead: C passes number 2 to B, naming V at P, and B takes it. Requests arrive again at any time. A pass is two steps (Passing written, then fence and end) and a take is two (Held written, then the landing), and a crash between them lets boot end a Passing record with the real `failed_steps`. Any root departs, a reset seals the Server's roots and loses its Baton records, D pulls any Server's copy, and a Writer want on any Server passes `naming` and then `promote_gate`, asking the source's `handoff` for a pulled slot.

`Variant::Shipped` is the code at d204455054, where `departure_owns(readonly: bool) -> bool { !readonly }`:

- `roots_of` finds every root of the Volumes a pass gives, a landed root Docker never registered included;
- `hand_take` holds the records lock through its landing;
- a pass begins only when `unfenced` passes on what `slots_in` reads here: `Here::Root`, a stamped unlanded `Here::Mirror { volume: volume(from), point: at }`, or `Here::Parked` after a departure or reset;
- `freeze_root` claims its snapshot only for a writable root.

`begin_pass`, `end_pass`, `failed_steps`, `leaving`, `take`, `unfenced`, `handoff`, `promote_gate` and `departure_owns` are the real ones from ployz-decide. `naming` is restated, since ployz-verify cannot depend on ployzd-core.

The properties:

- `at most one Server holds a writable root of the data`.
- `no root a Server's Baton passed on is writable on that Server`.
- `no Server grants a point its Baton passed on, or promotes it on its own word`.

The rows it must reach:

- a pass back before the landing returns the Baton and B writes again;
- a pass back after the landing returns the Baton with C's landed root read-only;
- a take sent again after the pass back is refused as stale;
- a writer that departed is promoted again on its own word;
- a third Server takes over a departed writer's point;
- a third Server's ask for a point a Baton passed on is refused;
- a former holder's Writer want on the data it passed on is refused;
- a boot ends a pass a crash cut, and the Server keeps the Baton;
- a landed root Docker never registered departs after the pass back claiming no point.

## Run it

```
cd core && cargo test --release -p ployz-verify pass_land -- --nocapture --test-threads 1
```

Green means five tests pass:

- `every_property_holds_and_every_row_is_reached`: 1 crash, 2 departures, 1 reset. Each cut leaves its rows unreached (without `PassBack`, `Landing`, `Departure`, `Pull`, `Crash`). The former holder's refusal has no cut.
- `two_crashes_three_departures_and_two_resets_keep_every_property`.
- `the_live_run_leaves_one_writer`: cut on C after `mirror_land`, pass back after boot, B takes; only B writes and C's root is read-only and unregistered.
- `a_landed_root_docker_never_registered_claims_no_point_once_passed_back`: with `Mutation::UnregisteredOwns` (the `!readonly || cut || unregistered` at 7bfb6d7dce, with no cut), Land C, pass back, Demote C, Pull C, Writer D has C grant its passed point, and Reset C, Writer C promotes it on C's own word. The shipped model refuses both.
- `each_mutation_breaks_a_property`: `LandAfterLock` leaves C's landed root writable after its pass, `NoUnfenced` lets B and D both write, `UnregisteredOwns` grants C's passed point, and `ClaimsEvery` lets B promote its passed root after a reset.

## Bounds and blind spots

Three Servers, one Move with its two passes, up to 2 crashes, 3 departures and 2 resets. Two seams are covered by others, so dropping either stays green: `roots_of` finding a hidden landed root (without it `unfenced` sees no root and no Mirror, so the pass back is refused and the Baton stays on C, a liveness loss only), and the `Here::Parked` clause of `unfenced`, which production never reaches. A parked V2 slot on C needs V2's root, and only `mirror_land` makes that root, consuming the one stamped Mirror of V at P. Any later Mirror of V that B pulls to C, however Cloud asks for it, gets a new point from `mirror_point`, so its stamp never names P. Keep the clause as a cheap extra check, and don't add a model action that puts both on C, since that state can't happen. Not modelled: Containers starting on C (`verify-baton-mesh`), so a landed root is never registered; `ployz:cut` and a promote that crashed before `make_writable`, whose read-only roots the final `departure_owns` no longer claims; writes moving a root past P; Mirrors at another point or unstamped; a second take beside a landing; a crash between a take's unfence and its Held record; busy and unreadable answers; and other runs' passes. A reset is assumed to lose the Baton records.
