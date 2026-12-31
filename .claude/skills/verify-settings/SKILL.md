---
name: verify-settings
description: Model-check a signed Cluster setting's changes across Servers, through conflicts, withdrawals and lost trust. Use when a change touches ployz-decide's settings.rs, ployzd-core's waypost/setting.rs, accept_settings, write_setting, raise_held_buckets, latest or held_rule.
covers:
  - core/crates/ployz-decide/src/settings.rs: Change, Admission, Conflict, heads, settled, counted, vouched, admit, next, next_counted
  - core/crates/ployzd-core/src/machine/waypost/setting.rs: admit_setting, departed, speaks, tentative, vouched, setting_next, witnesses, one_counted, latest, held_rule, rule_heads, bucket_approval, Value::clears, Counts, Counts::counts
  - core/crates/ployzd-core/src/machine/local_machine/directory.rs: accept_settings, withdraw
  - core/crates/ployzd-core/src/machine/local_machine/settings.rs: publish_bucket
  - core/crates/ployzd-core/src/machine/store.rs: write_setting
  - core/crates/ployzd-core/src/machine/local_machine/backup.rs: raise_held_buckets, raise, take_installed
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify settings

The model in `core/crates/ployz-verify/src/settings.rs` keeps one Cluster setting as signed changes on up to four Servers. Every rule is the real `ployz_decide::settings`, called the way the daemon calls it.

- **Writes** go through `next_counted` and the writer's own `admit`, as `write_setting` does over `setting_next`.
- **Offers.** Any change ever signed reaches any live Server at any moment, alone or in a batch walked in either order, any number of times or never. A batch is vouched, admitted to a fixpoint and pruned as `accept_settings` does. A Server keeps only what it admitted, so a later offer is the retry.
- **Withdrawals** commit, beside the Deny, the withdrawer's witness of every positive head it counts whose author is leaving or has left (`witnesses`). Each other Server learns the Deny when it arrives.
- **Reads** come in three kinds (`HeadRead`). `Agreed` is `counted` over `Counts::counts`, for Doors, a bucket, a certificate and an ingress role: a head that no longer counts fails closed. `Latest` copies `latest`, for the name and a registry login: the newest head that counts. `Rule` copies `held_rule`: the newest head, but only while every head counts.
- **Approvals.** In the bucket slices `Set(1)` is an approval from a Device that may lose trust. Trust decides only whether it counts when read. A Server installs the lone approval it reads (`raise_held_buckets`), and that exact record keeps counting in its reads (`bucket_approval(installed)`). A held rule (`Value::Rule`) counts by its signer's current trust the same way and is never installed, so it runs on the `Bucket` slice with the `Rule` read.

Four scenarios (`Scenario`) each get a test: `Original` (A and B write, C reads, A may withdraw B), `TwoRemovals` (A withdraws B and C withdraws A, in either order, D reads and restates), `Bucket` (approvals, Device 1 may lose trust) and `Installed` (approvals that A and B install).

## Properties

Each line is the property, then the harm when it breaks.

- A Server holds every change a held change replaces. Otherwise a gap in history lets a later read skip a change.
- A Server reads only changes nothing it holds replaces. Otherwise an old value, such as a repeated clear, comes back.
- `Agreed`: different concurrent heads block until a write names them all. Otherwise two Servers settle on different values.
- `Latest` and `Rule`: Servers that hold and count the same heads read the same one. Otherwise two Servers pull with different logins, or deploy by different rules.
- `Rule`: a head whose Device lost trust blocks the rule until a write names it. Otherwise removing a Device puts another rule in force that nobody chose.
- A Server takes a widening change from an author it saw leave only as history of a change that counts. Otherwise a removed Server keeps widening the setting.
- A Server refuses no change its author may still supply. Otherwise a departed author's clear, or an offer a Server already took, is lost.
- No Server reads a departed author's change it took after the Deny unless an active Member witnessed it. Otherwise a removed Server's widening reads again on its own.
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

Twenty-eight tests. Green means all pass. The seven shipped tests, each with every property held and every `sometimes` row reached:

| Test | Scenario, read | States | Time |
| --- | --- | --- | --- |
| `retained_changes_hold_across_loss_reordering_and_departure` | Original, Agreed | 311,298 | 16 s |
| `witnessed_changes_hold_across_two_removals` | TwoRemovals, Agreed | 202,818 | 7 s |
| `approvals_count_only_while_their_device_is_trusted` | Bucket, Agreed | 549,547 | 28 s |
| `an_installed_approval_alone_outlives_its_device` | Installed, Agreed | 100,779 | 4 s |
| `the_latest_change_reads_the_same_across_a_removal` | Original, Latest | 311,298 | 29 s |
| `the_latest_change_reads_the_same_across_two_removals` | TwoRemovals, Latest | 202,818 | 23 s |
| `servers_that_took_different_rules_read_the_same_one` | Bucket, Rule | 549,547 | 49 s |

Twenty-one tests each change one rule (`Control`) and print the shortest run that breaks the property named in the test. `a_repeated_old_clear_erases_its_successor_when_reads_follow_delivery` (`StaleClear`) explores the whole Original world and takes a few minutes. The rest take seconds. Each `Control` variant's doc comment says what it takes out.

## Read a counterexample

Each line is one action, then what every live Server reads after it. `writes #n` names the new change's ID, generation and the changes it replaces. `is offered [ids] with the Deny of [..]` is one batch in the order walked, and `holds` is what the Server kept. Replay each step against the function the header names before you call it a bug. A step the code cannot take is a model error.

## Keep the model in step

- A new rule in `admit_setting`, `vouched` or `Counts::counts`: change `Settings::admit`, `vouched` or `counts` to call the decide function the same way, and add a `Control` that takes the rule out, with a test that expects its counterexample.
- A new setting kind whose count depends on something other than authorship and trust: give it a scenario.
- A change to how `latest` or `held_rule` picks: change `Settings::newest`, which copies both by hand.
- A failure on shipped code: replay it, and if every step is real, report the bug with the commit that introduced it. Never weaken a property to turn a run green.

## Bounds and blind spots

Bounds: three settings signed (two in TwoRemovals), two to four Servers, at most two withdrawals, one Device losing trust.

A Volume's backup (`Value::Backups`) is left out: every change held is read rather than the heads, and `ployz_decide::backup::stands` picks the highest generation, so arrival order can't matter. `backup_tests.rs` covers it. Each bucket's address is a setting of its own, and the `Bucket` slices model one.

The module doc lists what it leaves out: the settings budget (`Directory::share` and `SettingRoom`: a change that finds no room is dropped, and a later offer is its retry) and the Directory's room, witness parts, a removed Server that keeps writing, removal by anything but a Deny, and the installed generation floor. Also out: what a value means. A kind's own validity check in `admit_setting` (Doors it knows, a rule that `fits` and `supersedes` its heads, an ingress role only from its own Member) is decided per change and taken as passed. So is what a rule's end needs to count, which is trust in its signer: the model's clear always counts. `held_rule` ranks heads by the generation and time inside the signed rule, and the model by the change's own generation, so it shows Servers agree on a rule, not that the pick is the one signed last. A setting of a kind this release can't read is never held (`offered_fact` in waypost/visit.rs), and a bucket a person removed is never installed (`Choices::removed_at_or_after`).
