---
name: verify-assignment
description: Model-check a Server's signed membership assignment - a denial of C that survives reordering, lost and retried relays, a crash and an issuer leaving; two entries settling overlapping grants in a split and the excluded Server repairing only from a current holder; a joining Server publishing its exact assignment from staged evidence; and members.json surviving a crash or damage at startup - with the Stateright models in core/crates/ployz-verify/src/assignment.rs and its contested, publication and startup modules. Use when a change touches core/crates/ployz-decide/src/member_removal.rs, receive_facts or review in ployzd-core's machine/local_machine/directory.rs, Embedded::refresh in machine/waypost.rs, Request::scope or pull in machine/waypost/visit.rs, apply_directory or start_directory in machine/waypost/directory.rs, open_with_admission, install or commit_facts in machine/store.rs, or join_assignment_ready in machine/mod.rs.
covers:
  - core/crates/ployz-decide/src/member_removal.rs: merge, permits_grant, removes_member, standings, rivals, visit, releases_warning, import, ready, Standing, Visit, Import
  - core/crates/ployzd-core/src/machine/local_machine/directory.rs: receive_facts, review, accepts_withdrawal
  - core/crates/ployzd-core/src/machine/mod.rs: removes_member, merge_removals, join_assignment_ready
  - core/crates/ployzd-core/src/machine/store.rs: open_with_admission, install, commit_facts, replace_directory
  - core/crates/ployzd-core/src/machine/waypost.rs: Embedded, refresh
  - core/crates/ployzd-core/src/machine/waypost/visit.rs: Request, scope, pull
  - core/crates/ployzd-core/src/machine/waypost/directory.rs: apply_directory, read_directory, start_directory, write
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify assignment

Four Stateright models live under `core/crates/ployz-verify/src/assignment.rs`. The relay, contested and publication models call `ployz_decide::member_removal` for every membership decision; startup follows the store's write order. Each module's doc comment says what it takes as trusted input (signatures, atomic commits, authenticated bindings).

- **Relay** (`assignment.rs`). A forgets C. B can still admit C until it learns the denial, then A may leave and only B can relay to an observer. Each hop can lose its notification once, B can crash after its commit and before it sends, and a retry reads the whole snapshot. Only IDs travel.
- **Contested** (`assignment/contested.rs`). A grants X and B grants Y with overlapping bindings, in separate partitions. X visits A over its pinned address, can consult B after a warning, restarts, and gets forged, partial, stale and unrelated replies. It follows `Embedded::refresh`, `Request::scope`, `receive_facts` and `apply_directory`.
- **Publication** (`assignment/publication.rs`). C stages ENTRY's signed answer with a withdrawal of D, commits it while the validator comes and goes, loses and retries the restrictions reply, restarts, and the issuer is removed. Settlement at ENTRY is `verify-join-consumption`'s.
- **Startup** (`assignment/startup.rs`). Enrollment writes a signed empty `members.json` before it installs the Machine record. Each grant or withdrawal replaces the history before the record's checkpoint moves. One crash per run, and damage replaces a stopped installation's history.

| Model | Property | Harm when it breaks |
| --- | --- | --- |
| Relay | a local denial excludes C even through a stale pin | a removed Server is admitted again by a Server that pinned it |
| Relay | a fresh ID and key stay eligible | a new Server can't join after a removal |
| Relay | only the endpoint bound to C can be pinned | another endpoint takes C's place |
| Relay | a surviving holder can finish delivery; the observer learns the denial | the denial never reaches a Server once its author left |
| Contested | `LINKS`: disputed peers and an excluded local Machine have no normal links | both holders of one subnet route traffic |
| Contested | `VOLUMES`, `QUARANTINE`: both disputed grants, and every undenied holder, stay possible Volume holders | a Volume copy is dropped as having no other holder |
| Contested | `PRIVATE`: a disputed caller gets no ordinary inventory | a contender reads the directory it is disputed in |
| Contested | `AUTHORITY`: only a trusted holder can serve a signed denial to an admitted peer | a forged, stale or partial reply removes a live Server |
| Contested | `NOTICE`, `REVOKED`, `PROGRESS`: X can isolate on a warning, learn its own removal, and be repaired by a responsive holder | an excluded Server is never told, or never comes back |
| Publication | `VALID`: only current complete evidence publishes the exact assignment | a Server joins under a removed issuer, a wrong endpoint or another's grant |
| Publication | `DURABLE`: one learned assignment survives issuer removal and restart | a restart forgets the Server's own grant |
| Publication | `READY`: participation needs the restrictions and the assigned self | a Server serves before it knows whom to refuse |
| Publication | `WITHDRAWAL`, `PROGRESS` | a partial set drops a withdrawal; a healed join needs another crash to finish |
| Startup | `PRESERVED`, `ORDER`, `ADMISSION`, `AVAILABLE` | a lost, foreign, truncated or reverted history is accepted, an intact one is refused, or a grant lands before the Machine record exists |

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^assignment::/)'
```

Green is all seven tests passing, each in under a second:

- `denial_survives_reordering_and_relay` (relay, 228 states), `excluded_machine_repairs_only_from_a_current_holder` (contested, 1439 states), `settled_retry_repairs_publication_without_reissuing` (publication, 688 states) and `first_start_survives_an_interrupted_batch_without_resetting_history` (startup, 86 states) check the shipped model. The first three follow a named schedule to its end, and startup reaches its two witnesses. The last three also run each `Fault` in their table (21, 13 and 7 pairs) and expect the property it names to break.
- `broken_guards_have_counterexamples` does the same for the relay's six faults.
- `eligibility_checks_both_bindings_before_conflict_projection` and `denial_reserves_both_historical_keys_but_releases_the_network` call `permits_grant`, `rivals` and `standings` directly.

## Read a counterexample

A path prints as `Action -> Action -> ...`. Map each action to the code its module's doc comment names: `Forget` and `Deliver` to `merge` in a record edit, `Grant` to `permits_grant` (`review`), `ConsultB` to `releases_warning` (`accepts_withdrawal`), `Request`, `Receive` and `MembershipTurn` to a visit's `scope` and `receive_facts`' `import`. In startup, `WriteEmpty` and `Install` are `install`'s `start_directory`, `Grant`, `Forget` and `Checkpoint` are `commit_facts`, `Restart` is `open_with_admission`, and `Replace` is outside damage with no code of its own. A step the code can't take is a model error. Fix the model and say so; never weaken a property to turn a run green.

## Keep it in step

- A decision rule change in `member_removal.rs` reaches the relay, contested and publication models, since they call it.
- A new reply, fact or step in a visit or a join: add an action and a `Fault` that skips its check, with its row in the test's table.
- A change to what `install`, `commit_facts` or `open_with_admission` write or accept, and in what order: change `startup.rs`'s `next_state` by hand, and keep the old order as a `Fault`.

## Bounds and blind spots

Bounds: one removed Server, three sites, two forgets and one loss per hop (relay); two entries and two contenders (contested); one join and one restart (publication); one crash and one damage (startup).

Left out:

- signature checks, authenticated bindings and atomic directory commits, all taken as given;
- the transport and its timing: stable contact is one fresh exchange that succeeds, and refresh backoff is not modeled;
- Setting facts, which ride the same history but never pin or deny;
- more than two contenders, and conflicts among more than two entries.
