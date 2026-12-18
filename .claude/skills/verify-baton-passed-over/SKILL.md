---
name: verify-baton-passed-over
description: Model-check how a Server a failover went past learns so and deploys again (the supervisor's ask and the passed-over mark it writes, a deploy's gate asking the marked holder, the mark reread under the records lock at admit) and the way back from a failover that never started (a person's read of it, retiring it, and Start anyway on a retired old writer past it), against Servers away, reboots, crashes and hand-overs, with the Stateright model in core/crates/ployz-verify/src/baton_passed_over.rs. Use when a change touches PassedOverMark, mark_answer, listing_line, the never_started fact (fresh, end_pass, admit_start) in core/crates/ployz-decide/src/baton.rs, passed_over_gate, mark_verdict, recheck_marks or the mark write in ployzd's baton.rs, first_skip in baton/held_back.rs, start_anyway_past or failover_retired in baton/confirm.rs, or old_copies_in and start_anyway_terms in ployz's failover.rs.
covers:
  - core/crates/ployz-client/src/failover.rs
  - core/crates/ployz-decide/src/baton.rs
  - core/crates/ployz-model/src/baton.rs
  - core/crates/ployzd-core/src/machine/local_machine/baton.rs
  - core/crates/ployzd-core/src/machine/local_machine/baton/confirm.rs
  - core/crates/ployzd-core/src/machine/local_machine/baton/held_back.rs
sync:
---

# Verify a Server gone past deploying again

The model in `core/crates/ployz-verify/src/baton_passed_over.rs` starts with X holding the Baton and running the Service, with Y and Z empty. Servers go away and come back, a copy crashes, and a reboot stops the copy and drops the daemon's in-flight ask and deploy. While the newest holder is away, a failover takes the line on another Server, starting it or not. A deploy's hand-over passes the newest line to another Server (`HandOverPass`) without starting it there, and the take there (`HandOverTake`) can land any time later.

The supervisor's first restart asks the answering peers and takes every reply. Each peer whose record holds or passes a line listing it (the real `listing_line`) holds it back. The supervisor then writes a mark for every line that listed it, one per line, as its own step (`Commit`). A deploy runs as two steps. `Gate` asks each marked holder (the real `mark_answer`): a listing or no answer refuses, a line passed on moves that mark to the successor and refuses, and a retired line or a record no longer listing it clears that mark. A gate's moved mark is one write. `Recheck` is the Server's re-ask after a person's drop, clearing each mark whose listing ended without a deploy. `Admit`, under the records lock, deletes the marks the gate cleared that are still unchanged, rereads the rest, and refuses while one holds. Otherwise it passes the line to itself. `StartCopy` then starts the copy as its own step, so a reboot can land between the pass and the start.

Whether a line never started is a fact the line carries (`never_started`): a Confirmation's take sets it, every pass and receipt carries it, and the admission of a start clears it. A person's `Report` and `Retire` go through the CLI's eligibility (`listers`, `report_of`): the answering Servers whose records list the old writer, a retired writer included. `Drop` retires the never-started failover the report read, including past a retired writer, and the Server refuses it once a start was admitted on that line since (the real `never_started`). `Retire` stops a gone-past copy and is refused while a lister never started. `KeepOld` starts a retired Server anyway, past the newest line, only once that line is retired and never started.

The properties:

- `two copies run only where a newer branch went past one of them`.
- `once a Server learned a line lists it, a deploy there never admits a copy that line still lists, wherever the line is held and whether or not its holder answers`. "Learned" is history the model keeps, whatever the code does with the mark.
- `a deploy on a Server gone past is refused only while the marked holder doesn't answer, or answers holding the line and listing it, or passed the line on`.
- `dropping a failover or starting anyway past it never sidelines a line that admitted a start`.

The rows it must reach:

- a deploy is refused while the holder that listed it still does, and while that holder is away;
- the mark follows the line to the Server it was passed to;
- a Server gone past deploys again once the line that listed it is dropped;
- a deploy is refused when the mark lands between its gate and its admit;
- a failover that never started is dropped, and dropping it is refused once it started;
- a retired Server starts anyway once the failover that never started is retired;
- a Retire of the old copy is refused while the failover never started;
- a drop clears the mark on a Server the line listed while its holder answers.

## Run it

```
cd core && cargo test --release -p ployz-verify baton_passed_over -- --nocapture --test-threads 1
```

Each run caps how far the model goes: passes, Confirmations, aways, reboots and crashes. Green means three checks at three sizes:

- `a_server_gone_past_deploys_again_only_once_the_line_that_listed_it_ended`, at 2 passes, 2 Confirmations, 2 aways, 1 reboot and no crash: about 735,000 states keep all four properties and reach every row. Each cut leaves its rows unreached: without the gate (`GateIgnoresMark`) no deploy is refused by the holder's answer; with `MarkNeverClears` no Server gone past deploys again; with `AdmitSkipsReread` no admit refuses a mark that landed.
- `a_third_deploy_and_a_crash_keep_every_property`, at 3 passes, 2 Confirmations, 1 away, 1 reboot and 1 crash: about 829,000 states keep all four properties. One away never reaches a start anyway, so this size checks properties only.
- `a_reboot_with_two_lines_marked_keeps_every_property`, at 2 passes, 2 Confirmations, 2 aways, 1 reboot and 1 crash: it first asserts a Server reaches a reboot holding marks from two lines that still list it, then about 3,810,000 states keep all four properties.
- Each mutation test runs at 2 passes, 2 Confirmations, 2 aways, 1 reboot and 1 crash, and must break its property. `a_server_keeps_a_mark_for_each_line_that_listed_it` needs all of that and takes about 25 seconds; `the_mark_survives_a_reboot` needs the crash as well as the reboot.

The full size (3 passes, 2 aways, 1 reboot, 1 crash) is about 39,200,000 states, with cuts up to 49,000,000, and peaks near 28 GB and 23 minutes, beyond the nightly runner. It sits behind `#[ignore]`. Run it by hand on a machine with 32 GB free:

```
cd core && cargo test --release -p ployz-verify baton_passed_over::tests::every_property_holds_and_every_row_is_reached_at_full_size -- --ignored --nocapture
```

Each mutation test must break its property:

- `the_mark_clears_only_on_the_listing_holders_answer`: clearing the mark on any peer's answer with no listing lets a deploy start while the listing holder is away.
- `the_admit_rereads_the_mark_under_the_records_lock`: a mark written after the gate passed lets the admit start a listed copy.
- `a_deploy_on_a_server_gone_past_asks_the_marked_holder_first`: a deploy that ignores the mark starts a listed copy.
- `a_server_keeps_a_mark_for_each_line_that_listed_it`: one mark slot, overwritten by a later line's listing, lets a deploy start once that later line is retired while the earlier line still lists it.
- `a_moved_mark_is_one_write`: deleting the old mark before writing the moved one lets a reboot between them leave no mark while the line runs.
- `the_mark_survives_a_reboot`: a mark lost on reboot lets a deploy start a listed copy.
- `the_mark_ends_once_the_listing_ended`: a mark that never clears refuses after the line was retired.
- `only_the_takes_own_record_counts_as_never_started`: reading "never started" from empty starts and no traffic drops a line that started on another Server and was handed on.
- `the_restart_ask_marks_every_line_that_lists_it`: marking only the first listing reply lets a deploy start a copy another line still lists.
- `dropping_a_failover_needs_it_still_never_started`: a Drop signed while the failover never started, landing after a deploy started it, sidelines a line that started.
- `never_started_is_a_fact_of_the_line_not_its_owner`: reading "never started" from the take's run as owner drops or starts past a line that started before a reboot cut its deploy.
- `starting_anyway_past_a_failover_needs_its_line_retired`: starting anyway on a live read that the failover never started lets it start afterwards beside the old writer.
- `starting_anyway_needs_this_server_to_have_written_last`: starting anyway on any Server the dropped failover lists, not only the one with the highest number in its skipped list, brings back a copy older than a line that started after it.

## Bounds and blind spots

At most 3 passes, 2 Confirmations plus one more for a start anyway, 2 aways, 1 reboot and 1 crash, in the sizes above, with no Volumes and no data. Each peer answer is read atomically. The Failover target and KeepOld's newest line come from the model's global view; Report, Drop and Retire use the CLI's eligibility over answering Servers. Failover only goes from the newest holder, so a retired Server is never the last writer of a later failover's line, and retire, drop, start anyway is unreachable. A mark that lands after the admit, or that a crash kept from being written, is the unmarked case: the deploy proceeds as it would on a Server that never learned. `verify-baton-past` checks the listing, hold and start gate this model takes as given.
