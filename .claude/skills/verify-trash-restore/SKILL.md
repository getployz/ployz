---
name: verify-trash-restore
description: Model-check restores of a deleted Volume's root from a Server's Trash (`ployz volume trash restore`, with or without --replace), each pinning its entry, asking every member of the frame it fetched after the pin for its copy and pins, then sending a promote that may land late, against restores on other Servers, a Server joining mid-restore and `trash empty`, with the Stateright model in core/crates/ployz-verify/src/trash_restore.rs. Use when a change touches restore_trash, pin, promote, replace, admit_promote or pinned_entries in core/crates/ployzd-volplugin/src/volume_plugin/trash.rs, prove_copy in volume_plugin/inspect.rs, proven in core/crates/ployz-client/src/volume/trash.rs, restore_here in core/crates/ployz/src/handlers/volume/trash.rs, or restore_one in core/crates/ployz-client/src/sdk/trash.rs.
covers:
  - core/crates/ployzd-volplugin/src/volume_plugin/trash.rs: restore_trash, pin, promote, replace, admit_promote, pinned_entries
  - core/crates/ployzd-volplugin/src/volume_plugin/inspect.rs: prove_copy
  - core/crates/ployz-client/src/volume/trash.rs: proven
  - core/crates/ployz/src/handlers/volume/trash.rs: restore_here, restore_replacing
  - core/crates/ployz-client/src/sdk/trash.rs: restore_one
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify Trash restores

The model in `core/crates/ployz-verify/src/trash_restore.rs` is a hand-written copy of a restore; it calls none of the code. The Volume has three root entries in the Trash: E1 and E3 on Server A, E2 on Server B. Each entry has one restore, run as the CLI and the SDK run it: connect, pin the entry under its Server's lock, fetch the runtime frame, ask each member for its copy and the pins it holds, then send the promote. The promote may land at any later moment and refuses unless the entry still carries its own pin, its Server holds no root of the Volume, and no other entry of the Volume there is pinned. A restore with `--replace` (`Mode::InPlace`) passes over a copy on its own Server only, and its promote moves that copy into the Trash before promoting. `trash empty` or the 7-day sweep destroys an entry at any moment.

The property, from DESIGN.md bet 6:

- **one writer**: no two entries are ever both a root of the Volume. The harm: two Servers each run the Volume as its writer, and its data splits.

Witnesses: a restore lands, and with `replace` on, a restore lands in place of its Server's copy.

Switches: `direct` lets a caller send the promote right after its pin, skipping the reads. `late_join` makes B join the Cluster at any moment, and B's restore starts only then. `replace` offers each restore with `--replace` too.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^trash_restore::/)' --no-capture
```

Four tests, well under a second each. Each checks the shipped world, then takes one guard out (`Broken`) and prints the shortest run that breaks one writer:

- `restores_on_one_server_leave_one_writer` (A only, `direct`): with `NoLocalRootCheck`, a promote sent without reads lands beside the other entry's root.
- `a_server_that_joins_before_the_pin_is_asked` (`late_join`): with `FrameBeforePin`, a restore asks the frame it took at connect, misses B, and both land.
- `restores_across_servers_leave_one_writer_through_the_pins_in_each_answer`: with `AnswersWithoutPins`, a restore whose promote is in flight is invisible to the other's reads, and both land.
- `a_restore_in_place_of_its_servers_copy_leaves_one_writer` (`replace`, both Servers, and A only with `direct`): with `ReplacePassesOverOtherServers`, a replacing restore on B passes over A's root and lands beside it.

## Read a counterexample

The story prints the three entries' `Held` (Trash pinned or not, Gone, Root) and whether B has joined, then each action. `Connect(entry, mode)`, `Pin`, `Read(entry, server)`, `Send` and `Promote` step one restore, and `Join` and `Empty` are the world. Check each step against the function the header names. A step the code can't take is a model error; fix the model and say so. Never weaken the property to turn a run green.

## Keep the model in step

When a change alters what a pin does, which Servers a restore asks or when it fetches them, what an answer lists, what `proven` passes over, or what the promote or `replace` refuses:

1. Change the matching arm of `next_state` (`Pin`, `Read`, `Promote`), citing the function it copies.
2. A new guard gets a `Broken` variant and a `breaks` call that expects its counterexample.
3. Change the property only when the promise changed, and say why in the PR.

## Bounds and blind spots

Bounds: two Servers, three root entries of one Volume, one restore per entry.

Left out:

- refusals that change nothing: an unreadable mark, an origin mismatch or a running Container under `replace`, a Pool without room, an older Ployz, a Pool that isn't the one every proof read;
- slots and old copies, which `land` puts back as old copies, never roots;
- a Create taking back a deleted root (`take_back`): it makes a root where the Create would make an empty one, so one writer across Servers is the Deploy's to keep; on its own Server it refuses beside a pinned entry (`admit_promote`);
- a restore into a new Volume (`restore_trash_into`), which makes another Volume's root;
- an entry put in the Trash after the start, such as the copy `replace` moves there, which the model never restores again.
