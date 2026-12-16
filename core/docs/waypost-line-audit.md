# What the Waypost migration costs today

**16 December 2026. Paused.** Across both repositories the work added **6,914 production lines** and removed **4,211**. We maintain **2,703 more lines** than before the first proof. The packaged M05 pair already accounted for 2,601 of them.

The premise behind the [previous plan](waypost-1.0.md) was that moving one caller at a time would retire enough application machinery to pay for each new boundary. The first proof did. The membership work did not. The experiment has answered that question. I would stop the sequence and try [one fresh-install replacement](waypost-only.md).

## What I counted

I compared the 0.x Ployz control `d49a0d5e8c` and Waypost before W01, `c395dc271d`, with the saved local code. A release-only count would miss both unfinished work and an unpinned Waypost change. A sum of commit statistics would count repeated edits.

| Direct comparison | Added | Removed | Net |
|---|---:|---:|---:|
| Ployz through M05, `d5d2950eec` | 4,559 | 3,761 | +798 |
| Waypost at M05, `46f78e557d` | 1,974 | 171 | +1,803 |
| **Packaged M05 pair** | **6,533** | **3,932** | **+2,601** |
| Ployz at pause, `3fb5b0b00d` | 4,769 | 4,011 | +758 |
| Waypost at pause, `ab3ee41081` | 2,145 | 200 | +1,945 |
| **Both local tips** | **6,914** | **4,211** | **+2,703** |

These are overlapping ranges. Read each pair separately. The Ployz draft pins `4036ad02f8`. Counting only that dependency gives **6,843 added, 4,208 removed, net +2,635**. The unpublished link watch beyond the pin costs another 68. Starting the Waypost count after the merged W01 proof gives **6,853 added, 4,211 removed, net +2,642** at the two tips. The first Ployz proof pair saved 73, so that first change saved 12 combined.

The Ployz draft alone removed 40 net lines after M05. Waypost grew by 142 in that interval. The combined result got 102 lines larger. No credit goes to proposed deletions. Separate 0.x branches, alternative review histories and scratch patches do not run beside these trees and are excluded.

## Why 5,218 and 8,361 are both real

| Source inventory | Original | Paused | Difference |
|---|---:|---:|---:|
| All Waypost `src/` lines | 1,611 | 5,218 | +3,607 |
| Waypost `src/` after removing tests and models | 1,611 | 3,495 | +1,884 |
| Waypost `readers/src/` production | 0 | 61 | +61 |
| Ployz `corrosion/` Rust excluding dedicated test and fake files | 8,361 | 7,830 | −531 |
| The same Rust after removing inline tests and test support | 5,859 | 5,334 | −525 |
| Corrosion production including its 54-line SQL schema | 5,913 | 5,388 | −525 |

Waypost has 962 lines in three test-only model files and 761 other test or support lines inside `src/`. Corrosion had 2,502 inline test or support lines in those 8,361 Rust lines. The two headline counts use different filters. Both point to the same engineering problem. We still own most of Corrosion.

Deleting today's entire Corrosion module with no replacement would save 5,388 lines. Against today's combined increase, that would leave **2,685 lines of headroom to break even**. The actual replacement still has to do useful work. This arithmetic is a ceiling for that cut alone, not a savings forecast.

## Where the change went

| Production area at the pause | Added | Removed | Net |
|---|---:|---:|---:|
| Ployz node lifecycle, directory, grants, withdrawals and profile subscription | 1,442 | 0 | +1,442 |
| Ployz Corrosion | 210 | 735 | −525 |
| Ployz networking and DNS | 299 | 590 | −291 |
| Other daemon core | 1,348 | 1,340 | +8 |
| Daemon entry, API and Volume plugin | 577 | 420 | +157 |
| Other Ployz crates | 661 | 778 | −117 |
| Dashboard and installer | 232 | 148 | +84 |
| Waypost admission, directory, review, repair and recovery | 945 | 0 | +945 |
| Waypost local socket and operator CLI | 507 | 51 | +456 |
| Waypost connections, owner storage and replication | 632 | 149 | +483 |
| Waypost visitor proof | 61 | 0 | +61 |

The Ployz integration, Waypost admission and socket/CLI rows together account for **+2,843**. Everything else together saved 140. Those three rows include verification, binding and recovery logic that still has to exist somewhere. Removing the directories and copying their contents under new names would fool a one-repository count.

**How close are we to Uncloud?** We have the beginnings of direct calls and owner observations. We still run two replication systems, a separate node and four private listeners. The [Uncloud mesh spike](https://github.com/nick-potts/uncloud/tree/96b8d07d33fe94216a00fc4b126782af667d2c64) added 5,616 Go lines and removed 18,137, net −12,521. I checked the diff from `e8f2e378` in `cmd`, `internal`, `client` and `pkg`, excluding Go tests, generated protobuf and `internal/testwaypost`. That application-only comparison spans more changes than storage. Its useful lesson is how many decisions it stopped making twice. Ployz is still far from that outcome.

## What earns a place in a second attempt

| Decision | Keep | Leave on the paused branch |
|---|---|---|
| Reuse directly after checking the new call boundary | The connection proof, identity pinning, direct streams, link replacement and late-close fixes, owner read/empty distinction, rollback and frame-size checks | The Ployz-facing Unix protocol, extra process, publisher roles and reconnection loops. Preserve the existing standalone Waypost users' contracts separately. |
| Reuse the decision and its counterexamples | Exact customer approval and join binding, one-use settlement, sealed reply replay, irrevocable denials, treatment of allocation conflicts, stale-restore and reset guards | The host review queue, W05 allocation policy in Waypost, W06 proof pages, a second denial distribution mechanism and special recovery protocol. One Ployz fact exchange must prove the same outcomes. |
| Keep Ployz semantics | Duplicate-name refusal, explicit missing evidence, live owner reads, exact held-peer withdrawal, WireGuard plan, independent DNS, loaded routes, local approval floors and ZFS handoff | Machine SQL rows, row merge guards, the dual roster/profile view, SQL gossip health, store-start gymnastics, version barriers and replicated certificate bodies. |
| Keep as evidence | Real interrupted first start, changed-record Leave, partition and removal, lost confirmation, disputed subnet, stale peer traffic, stale DNS, session and Volume counterexamples | Transitional release builds, repeated intermediate timings and adapters used only to make mixed states work. Keep their logs. |
| Re-evaluate | M06 public profile fields and the tests for unreadable observations | Treat the draft publisher and test fixtures as unverified. Do not port the entire draft or assume multi-key peer updates are atomic. |

Two cuts have already happened. Full management calls can [dial a selected target](../crates/ployz-connect/src/cluster.rs) and [proxy acknowledgements are live](../crates/ployzd-core/src/live_routes.rs). The old `ingress_routes` table and index appear only in the schema. Removing them saves schema lines. It does not remove a second live acknowledgement path.

The [source map](../.verify/waypost-rethink/footprint/lines.tsv) makes the first row of the area table concrete. It counts `machine/waypost.rs`, the runtime files under `machine/waypost/`, `local_machine/{directory,denials}.rs` and `runtime_unit/waypost.rs`. The current [node service](../crates/ployzd-core/src/machine/waypost.rs) opens four private listeners. The Ployz directory and Waypost's admission implementation both deal with a binding. Withdrawals also travel on their own topic. Those boundaries are the first deletion targets.

## What the proof bought

The [M05 evidence](../.verify/waypost-roster/README.md) includes actual peer removal, restart, entry loss and enrollment recovery. The [PostgreSQL check](../.verify/waypost-roster/tests/guest/pg/README.md) recovered all 3,276 acknowledged IDs with zero missing and zero extras on the final package. That was a snapshot readback and a transfer withdrawal test. It does not prove every failover order is safe. The [provider record](../.verify/waypost-roster/tests/current/provider-summary.json) covered 672 distinct Boat IDs including retries. It does not attribute every start to benchmarking.

The [owner transaction](../.verify/waypost-profile/bench/w07/README.md) and [link watch](../.verify/waypost-profile/bench/wp-link/report.md) were exercised on real local links. M06 has no packaged verification. The wider API run reported five failures before the final test edits. Those edits have not been retested. The earlier roadmap is preserved byte for byte in local commit `8148d2fc33`. The [pause note](../.verify/waypost-rethink/PAUSE.md) records the exact state.

The [timing record](../.verify/waypost-roster/bench/README.md) remains open. M05 join visibility was 1.393 to 1.432 times M03a. The forwarded SDK p95 was 1.408 times M03a. The full Waypost operation was 1.292 times W01. The adjacent withdrawal comparison of 1.138 to 1.203 straddled 1.20. The forwarding control implicates transport variation. Two first-contact traces showed a stalled read and recovery on retry. Neither finding explains the entire join gap. The replacement inherits the review targets, not a claim that those regressions went away.

## Counting rules and corrections

I used each repository's direct endpoint diff without rename detection. I included comments and blank lines in runtime sources, the Dashboard, migration SQL, installer and the separate Waypost reader crate. I excluded generated files, build configuration, documentation, tests, fixtures, verification tools and models. Moving a block counts a removal and an addition. Reformatting can affect both gross counts.

The [existing counter](../.verify/waypost-roster/tools/production.py) partitions Git's line changes and uses Rust syntax trees on both sides. Two corrections matter.

1. The new `src/owners/store/owner_batch.rs` file is entirely behind `cfg(test)`. The old path list already excluded two older models. It would count 257 of this file's 294 lines as production after its inline exclusions. I excluded the whole file once.
2. Git matched five closing lines in the old runtime to identical lines inside new tests. They disappeared from production even though Git showed them as context. I charged two to Ployz and three to Waypost as removals. At M05 the corresponding count was two per repository. This explains the small difference from [the previous hunk counts](../.verify/waypost-roster/footprint/README.md).

The local evidence includes [per-file totals](../.verify/waypost-rethink/footprint/lines.tsv), [direct ranges](../.verify/waypost-rethink/footprint/ranges.tsv), [file inventories](../.verify/waypost-rethink/footprint/modules.tsv) and [the exact context lines](../.verify/waypost-rethink/footprint/boundaries.tsv). Each range's net equals its independent end size minus its start size for the affected runtime paths. Positive numbers mean growth. No new runtime or test code was written for this audit.
