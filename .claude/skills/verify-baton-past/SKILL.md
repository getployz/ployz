---
name: verify-baton-past
description: Model-check a Server an earlier Data Loss Confirmation went past (listed in a holder's skipped list) as the target of a later failover from a Mirror or a Start anyway, and as its own supervisor sees it after a reboot or a crash (the peers' ask, the hold at its own record's number, the start gate), against Retire, hand-overs that bring the line back to it and Servers away, with the Stateright model in core/crates/ployz-verify/src/baton_past.rs. Use when a change touches past_closed in core/crates/ployz-core/src/domain/baton.rs, target_past_closed in core/crates/ployz-core/src/authority/confirmation.rs, the held-back ask and hold in ployzd's baton/held_back.rs, or which failover choices the CLI marks blocked.
---

# Verify a Server gone past

The model in `core/crates/ployz-verify/src/baton_past.rs` starts with X holding the Baton and running the Service, with Y and Z empty. Servers go away and come back, reboot (the copy stops and the daemon forgets its ask and hold), and a copy crashes under a running daemon. While the newest holder is away, a person's Confirmation goes past it in one of two ways. A failover from a Mirror on another Server carries the holder's skipped list, and names the holder at its current number or, from a stale stamp, at the number it first held on its line. A Start anyway on the Server that handed the holder its number carries that Server's own skipped list. The target checks each listing of itself against its own record with the real `past_closed`, then takes and starts with the real `take` and `admit_start`. Retire passes a listed Server's number to nobody and leaves its Container, as a failed remove would. Its signed step may arrive again later, and the Server refuses it once its record is on another line than the step names. A Deploy passes the newest line to itself or hands it to another Server through the real `begin_pass`, `end_pass` and `take`, so a later branch can reach a number an older one already used. The supervisor's first restart after a daemon start asks the answering peers. It holds back at its own record's branch and number while a branch holder lists it at a number that record leaves open, and marks the line passed over, a mark a reboot keeps. Every restart goes through the start gate. A Deploy may run on any Server holding a line. While the mark holds for that line, the real `mark_holds` and `passed_over` ask the peers first: a listing refuses, no answer refuses, and answers with no listing end the mark. A failover may take the line without starting it. A person may then drop it, retiring that unstarted holder, or start anyway on an already-retired Server past it. Retire of the copy still running is refused while that failover answers and never started.

The properties:

- `two copies run only where a newer branch went past one of them`.
- `a copy Retire stopped never runs again`.
- `after a daemon start, the supervisor never restarts a copy an answering holder on a newer branch lists at its number or an older one`.
- `the supervisor holds back only a copy a newer branch went past`.
- `a Retire stops only a copy a newer branch went past`.
- `once a Server learned a newer branch went past it, a deploy never starts a copy there that an answering holder lists`.
- `a deploy on a Server gone past is refused only while a holder lists it or no peer answers`.

The rows it must reach: a retired Server takes over from a Mirror of the new line; a Server that took the line again takes over from a Mirror, or is started anyway; a target still holding the copy it was listed at is refused; the start gate refuses a retired copy that the peers' answer let through; a Retire arriving after this Server took the line back is refused; a new copy restarts while a holder still lists the old one; a new copy restarts even though the old one was held back; a deploy on a Server gone past is refused while a holder lists it, and while no peer answers; a failover that never started is dropped, and the Server gone past deploys again; a Retire of the running copy is refused while the failover never started; a retired Server starts anyway past a failover that never started.

## Run it

```
cd core && cargo test --release -p ployz-verify baton_past -- --nocapture
```

Green means about 14,300,000 states keep all seven properties and reach every row. It also means each cut leaves its rows unreached: with `RefuseAnyListedTarget` (the old ban on any listed target), no gone-past Server takes over; with `ListingIgnoresOwnRecord`, no new copy restarts while the old one is listed; with `HoldForBirth`, no new copy restarts after the old one's hold. Each mutation test must break its property:

- `the_start_gate_alone_keeps_a_retired_copy_down`: with the gate off, a retired copy restarts once the peers' answer lets it through. With the ask finding no listing at all, the retired copy still never runs and the copies stay one live.
- `a_listed_copy_stays_down_while_its_record_leaves_the_listing_open`: the ask that finds no listing restarts an old copy that an answering holder lists.
- `a_late_retire_names_the_line_it_was_signed_for`: a Retire matched by number alone, sent again after the Server took the line back at the same number, stops the recovered copy.
- `a_deploy_on_a_server_gone_past_asks_its_peers_first`: with the gate ignoring the mark, a deploy starts a copy an answering holder lists.
- `the_passed_over_mark_survives_a_reboot`: with a reboot clearing the mark, a deploy before the next ask starts a listed copy.
- `the_passed_over_mark_ends_once_no_answering_holder_lists_it`: with a mark that never clears, a deploy is refused although peers answered and none lists it.
- `a_hold_ends_once_a_newer_branch_reaches_the_same_number`: a hold keyed by number alone, made after a stale-stamp failover, still holds back the copy that took the line back at the same number.

## Bounds and blind spots

4 passes, 2 Confirmations, 3 aways, 1 reboot, 1 crash, no Volumes and no data. `verify-baton-mesh` checks `handing_to` and data. With the target check taken out, every property still holds: `take` refuses a target still holding or passing its old copy (OtherBranch, Holds). The daemon's check refuses that target up front with a reason, before anything lands. A restart after a crash doesn't ask again, so a gone-past copy that was already running comes back after a crash. The model leaves that case out of the third property.
