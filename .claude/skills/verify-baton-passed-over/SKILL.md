---
name: verify-baton-passed-over
description: Model-check how a Server a failover went past learns so and deploys again (the supervisor's ask and the passed-over mark it writes, a deploy's gate asking the marked holder, the mark reread under the records lock at admit) and the way back from a failover that never started (a person's read of it, retiring it, and Start anyway on a retired old writer past it), against Servers away, reboots, crashes and hand-overs, with the Stateright model in core/crates/ployz-verify/src/baton_passed_over.rs. Use when a change touches PassedOverMark, mark_answer, after_removal, listing_line, the never_started fact (fresh, end_pass, admit_start) in core/crates/ployz-decide/src/baton.rs, passed_over_gate, mark_verdict, recheck_marks or the mark write in ployzd's baton.rs, first_skip in baton/held_back.rs, start_anyway_past or failover_retired in baton/confirm.rs, or old_copies_in and start_anyway_terms in ployz's failover.rs.
---

# Verify a Server gone past deploying again

The model in `core/crates/ployz-verify/src/baton_passed_over.rs` starts with X holding the Baton and running the Service, with Y and Z empty. Servers go away and come back, a copy crashes, and a reboot stops the copy and drops the daemon's in-flight ask and deploy. While the newest holder is away, a failover takes the line on another Server, starting it or not. A deploy's hand-over passes the newest line to another Server without starting it there.

The supervisor's first restart asks the answering peers and takes every reply. Each peer whose record holds or passes a line listing it (the real `listing_line`) holds it back. The supervisor then writes a mark for every line that listed it, one per line, as its own step (`Commit`). A deploy runs as two steps. `Gate` asks each marked holder (the real `mark_answer`): a listing or no answer refuses, a line passed on moves that mark to the successor and refuses, and a retired line or a record no longer listing it clears that mark. A marked holder that was forgotten (`Forget`, at most once, of a Server away) answers nothing; the gate then asks every Server left (the real `after_removal`): one that lists this Server takes the mark, a silent one refuses, and the mark ends only once all answer and none lists it. `Recheck` is the Server's re-ask after a person's drop, clearing each mark whose listing ended without a deploy. `Admit`, under the records lock, deletes the marks the gate cleared that are still unchanged, rereads the rest, and refuses while one holds. Otherwise it passes the line to itself. `StartCopy` then starts the copy as its own step, so a reboot can land between the pass and the start.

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
- a retired Server starts again after the failover that never started is dropped: retire, drop, start anyway;
- a Retire of the old copy is refused while the failover never started;
- a drop clears the mark on a Server the line listed while its holder answers;
- a deploy past a forgotten holder goes ahead once every Server left answers and none lists it;
- a deploy past a forgotten holder that handed the line on stays refused, the mark moving to the Server holding it.

## Run it

```
cd core && cargo test --release -p ployz-verify baton_passed_over -- --nocapture
```

Green means about 21,500,000 states keep all four properties and reaches every row. It also means each cut leaves its rows unreached: without the gate (`GateIgnoresMark`) no deploy is refused by the holder's answer; with `MarkNeverClears` no Server gone past deploys again; with `AdmitSkipsReread` no admit refuses a mark that landed. Without `RetiredWriterHidesFailover`'s cut, the retire, drop, start anyway row is reached. Each mutation test must break its property:

- `the_mark_clears_only_on_the_listing_holders_answer`: clearing the mark on any peer's answer with no listing lets a deploy start while the listing holder is away.
- `the_admit_rereads_the_mark_under_the_records_lock`: a mark written after the gate passed lets the admit start a listed copy.
- `a_deploy_on_a_server_gone_past_asks_the_marked_holder_first`: a deploy that ignores the mark starts a listed copy.
- `a_server_keeps_a_mark_for_each_line_that_listed_it`: one mark slot, overwritten by a later line's listing, lets a deploy start once that later line is retired while the earlier line still lists it.
- `a_forgotten_holder_ends_the_mark_once_every_server_left_answers`: treating a forgotten holder as one that may answer later refuses forever once nothing left lists the Server.
- `forgetting_the_holder_alone_never_ends_the_mark`: clearing on the removal alone starts a copy the line still lists after the holder handed it on and was forgotten.
- `the_mark_survives_a_reboot`: a mark lost on reboot lets a deploy start a listed copy.
- `the_mark_ends_once_the_listing_ended`: a mark that never clears refuses after the line was retired.
- `only_the_takes_own_record_counts_as_never_started`: reading "never started" from empty starts and no traffic drops a line that started on another Server and was handed on.
- `the_restart_ask_marks_every_line_that_lists_it`: marking only the first listing reply lets a deploy start a copy another line still lists.
- `dropping_a_failover_needs_it_still_never_started`: a Drop signed while the failover never started, landing after a deploy started it, sidelines a line that started.
- `never_started_is_a_fact_of_the_line_not_its_owner`: reading "never started" from the take's run as owner drops or starts past a line that started before a reboot cut its deploy.
- `starting_anyway_past_a_failover_needs_its_line_retired`: starting anyway on a live read that the failover never started lets it start afterwards beside the old writer.

## Bounds and blind spots

3 passes, 2 Confirmations plus one more for a start anyway, 2 aways, 1 reboot, 1 crash, 1 forget, no Volumes and no data. Each peer answer is read atomically. The Failover target and KeepOld's newest line come from the model's global view; Report, Drop and Retire use the CLI's eligibility over answering Servers. A mark that lands after the admit, or that a crash kept from being written, is the unmarked case: the deploy proceeds as it would on a Server that never learned. `verify-baton-past` checks the listing, hold and start gate this model takes as given.
