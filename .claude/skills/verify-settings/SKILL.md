---
name: verify-settings
description: Model-check one signed Cluster setting kept as changes on up to four Servers (admission that waits for what a change replaces, conflicting heads that block until a write names them, a withdrawal's witness, a departed author's change taken only as history, reads that fail closed, approvals whose Device loses trust, the installed bucket record) through lossy, reordered, repeated delivery, with the Stateright model in core/crates/ployz-verify/src/settings.rs, which calls ployz_decide::settings. Use when a change touches core/crates/ployz-decide/src/settings.rs (heads, settled, counted, vouched, admit, next, next_counted), admit_setting, tentative, vouched, setting_next, witnesses, bucket_approval or Counts::counts in core/crates/ployzd-core/src/machine/waypost/setting.rs, accept_settings or withdraw in machine/local_machine/directory.rs, write_setting in machine/store.rs, or raise_held_bucket in machine/local_machine/backup.rs.
covers:
  - core/crates/ployz-decide/src/settings.rs: Change, Admission, Conflict, heads, settled, counted, vouched, admit, next, next_counted
  - core/crates/ployzd-core/src/machine/waypost/setting.rs: admit_setting, speaks, tentative, vouched, setting_next, witnesses, bucket_approval, Counts, Counts::counts
  - core/crates/ployzd-core/src/machine/local_machine/directory.rs: accept_settings, withdraw
  - core/crates/ployzd-core/src/machine/store.rs: write_setting
  - core/crates/ployzd-core/src/machine/local_machine/backup.rs: raise_held_bucket
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify settings

The model in `core/crates/ployz-verify/src/settings.rs` keeps one Cluster setting as signed changes on up to four Servers. Every rule is the real `ployz_decide::settings`, called the way the daemon calls it; the module doc names the daemon function each step copies.

- **Writes** go through `next_counted` and the writer's own `admit`, as `write_setting` does over `setting_next`.
- **Offers.** Any change ever signed reaches any live Server at any moment, alone or in a batch walked in either order, any number of times or never. A batch is vouched, admitted to a fixpoint and pruned as `accept_settings` does. A Server keeps only what it admitted, so a later offer is the retry.
- **Withdrawals** commit, beside the Deny, the withdrawer's witness of every positive head it counts whose author is leaving or has left (`witnesses`). Each other Server learns the Deny when it arrives.
- **Reads** are `counted` over `Counts::counts`: a head that no longer counts fails closed.
- **Approvals.** In the bucket slices `Set(1)` is an approval from a Device that may lose trust. Trust decides only whether it counts when read. A Server installs the lone approval it reads (`raise_held_bucket`), and that exact record keeps counting in its reads (`bucket_approval(installed)`). A held rule (`Value::Rule`) counts by its signer's current trust the same way and is never installed, so the `Bucket` slice stands for it.

Four scenarios (`Scenario`) each get a test: `Original` (A and B write, C reads, A may withdraw B), `TwoRemovals` (A withdraws B and C withdraws A, in either order, D reads and restates), `Bucket` (approvals, Device 1 may lose trust) and `Installed` (approvals that A and B install).

## Properties

Each line is the property, then the harm when it breaks.

- A Server holds every change a held change replaces. Otherwise a gap in history lets a later read skip a change.
- A Server reads only changes nothing it holds replaces. Otherwise an old value, such as a repeated clear, comes back.
- Different concurrent heads block until a write names them all. Otherwise two Servers settle on different values.
- A Server takes a widening change from an author it saw leave only as history of a change that counts. Otherwise a removed Server keeps widening the setting.
- A Server refuses no change its author may still supply. Otherwise a departed author's clear, or an offer a Server already took, is lost.
- No Server reads a departed author's change it took after the Deny unless an active Member witnessed it.
- A Server's own withdrawal leaves its read unchanged, and a Deny alone changes no read unless its target witnessed what the read rests on. Otherwise removing a Server flips a live setting.
- A write leaves its Server reading what it wrote. Otherwise a write over a head that stopped counting does nothing and the setting stays blocked.
- A joiner reads what the last withdrawer reads once both hold every fact. Otherwise a new Server reads a different value from the Cluster.
- Bucket slices: a Server reads an approval from a Device it no longer trusts only as the record it installed, and a Server offered every approval reads their heads when they all count. Otherwise a removed Device's approval still steers backups, or a trusted successor waits forever.
- Installed slice: a Server reads the record it installed while that is its only head, and installs an approval only while its Device is trusted. Otherwise removing a Device strands backups, or a Server installs an approval from a Device already gone.

`sometimes` rows show each slice is live: a change waits and is taken later, a clear arrives late, heads block and a write settles them, a departed author's clear is taken and its widening refused, a change reads through a witness, a removed signer's witness is refused, an installed approval outlives its Device, and a trusted approval replaces one whose Device left. A shipped test fails when one is unreached.

## Run it

```sh
cd core && cargo nextest run -p ployz-verify --all-features --locked \
  --config 'profile.dev.package.ployz-core.opt-level=3' --config 'profile.dev.package.ployz-model.opt-level=3' \
  --config 'profile.dev.package.ployz-authority.opt-level=3' -E 'test(/^settings::/)'
```

Twenty-two tests. Green means all pass. The four shipped tests, each with every property held and every `sometimes` row reached:

| Test | Scenario | States | Depth | Time |
| --- | --- | --- | --- | --- |
| `retained_changes_hold_across_loss_reordering_and_departure` | Original | 311,298 | 13 | 16 s |
| `witnessed_changes_hold_across_two_removals` | TwoRemovals | 202,818 | 18 | 7 s |
| `approvals_count_only_while_their_device_is_trusted` | Bucket | 549,547 | 15 | 28 s |
| `an_installed_approval_alone_outlives_its_device` | Installed | 100,779 | 15 | 4 s |

Eighteen tests each change one rule (`Control`) and print the shortest run that breaks the property named in the test. `a_repeated_old_clear_erases_its_successor_when_reads_follow_delivery` (`StaleClear`) explores the whole Original world and takes about four minutes. The rest take seconds. The controls: `NoWait`, `StaleClear`, `LatestWins`, `DepartedWidens`, `DepartedSilenced`, `NoWitness`, `NoReattest`, `TentativeRoots`, `NoPrune`, `RemovedWitnessCounts`, `NoEarly`, `FallBack`, `PlainNext`, `TrustIgnored`, `TrustAtAdmission` (as before 864bbf1211), `InstallForgotten` (as before 72c2f73a45), `InstallByDevice` and `InstallShared`. Each one's doc comment says what it changes.

## Read a counterexample

Each line is one action, then what every live Server reads after it. `writes #n` names the new change's ID, generation and the changes it replaces. `is offered [ids] with the Deny of [..]` is one batch in the order walked, and `holds` is what the Server kept. Replay each step against the function the header names before you call it a bug. A step the code cannot take is a model error.

## Keep the model in step

- A new rule in `admit_setting`, `vouched` or `Counts::counts`: change `Settings::admit`, `vouched` or `counts` to call the decide function the same way, and add a `Control` that takes the rule out, with a test that expects its counterexample.
- A new setting kind whose count depends on something other than authorship and trust: give it a scenario.
- A failure on shipped code: replay it, and if every step is real, report the bug with the commit that introduced it. Never weaken a property to turn a run green.

## Bounds and blind spots

Bounds: three settings signed (two in TwoRemovals), three or four Servers, at most two withdrawals, one Device losing trust.

The module doc lists what it leaves out: the settings budget and the Directory's room, witness parts, a removed Server that keeps writing, removal by anything but a Deny, and the installed generation floor. Also out: what a value means. A kind's own validity check in `admit_setting` (Doors it knows, a rule that `fits` and `supersedes` its heads, an ingress role only from its own Member) is decided per change and taken as passed.
