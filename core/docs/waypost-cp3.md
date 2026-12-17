# Waypost-only checkpoint 3

**Checkpoint 3 stops here as a private local experiment. No hole was found in the must-hold Cloud security bar, the combined production footprint is strictly negative at -3,565 lines against the original reference pair, and every candidate comparison arm completed at the harness level (10 of 10 `result.tsv = passed 0` across `perf` and `application`, with all 5 candidate `application` arms failing the strict 1 s web-continuity check including ingress gaps on 2 of 5). Landing stays blocked by Hard Gate item 3.** Eleven rows of the 14-row safety matrix still have unexercised edges, the 5-pair comparison schedules did not complete all five legacy control pairs because of 0.x baseline failures and one server restart, and DNS convergence during path faults remains deferred from [checkpoint 2](waypost-cp2.md#availability-follow-up). Neither repository was pushed, published, or merged, and no 0.x installation was changed.

## Pinned revisions and fresh-line boundary

| Artifact | Value |
|---|---|
| Candidate Ployz commit (`spike/waypost-only-c3`) | `d66ab92e6a3720cc9f2c36361399d74455625b42` |
| Candidate Waypost commit (`spike/embedded-c3`) | `d2285ec0b0975daf4a847b9f1853189c9d33277f` |
| Original reference pair | Ployz `d49a0d5e8c68c0654e72fb7c03239b4dde009e8c`, Waypost `c395dc271d` |
| Clean spike branch points | Ployz `94ccdbe807b659ca24ac2a526d2c72cc07b6ae79`, Waypost `c4322817fbfe62f885c11af1f72dd0636d7b347d` |
| Approved checkpoint 2 base | Ployz `90ab47f5a0`, Waypost `d2285ec0b0975daf4a847b9f1853189c9d33277f` |
| Release `ployzd` (`1.0.0-beta.1`, musl amd64) | `2395f01642016f0a3aa9271df32975045bcf30db8b8a7d3c6c8eb23b98aa52da` |
| Release `ployz` (compare client, loopback relay) | `8633c2a0fd116792820d9048ef560a0e6ad9f94f44d88102ff2ab1847ff03fbd` |
| Release `ployz-sdk.node` (compare SDK, loopback relay) | `dc2a7d1eb972490011baf8288f8297dca93f9439acd636f6b9a3bd6ac0451aa8` |
| Same-line upgrade `ployzd` (`1.0.0-beta.2`, version-only) | `dc691b28612bd917c05d504373a3ecb253ada92c91eeaaf52cbbfcfb34ea8a58` (`CP3-d66ab92e6a-upgrade`) |

**Fresh-line incompatibilities.** Ployz 1.x does not migrate 0.x hosts, pools, or buckets, and earlier unpublished CP3 development snapshots are not forward-compatible with the final head. Three hard cutovers apply to any pre-cut preview installation.

1. ZFS pools must carry `comment=ployz-v1` (commit `0278c572c0`). Unmarked 0.x pools and pre-`0278c572c0` preview pools are refused before import or write.
2. Backup buckets require `"line":"v1"` on the bucket key copy and v2 backup HKDF labels (commit `863f37e7ac`). Pre-`863f37e7ac` preview buckets and 0.x buckets refuse recovery, adoption, and replacement without mutating existing objects.
3. Owner profiles dropped the unsigned `accepts_ingress` field under `deny_unknown_fields` (commit `f4ed520301`). Pre-`f4ed520301` and post-`f4ed520301` daemons refuse each other's profile frames.

## What changed since checkpoint 2

* **Signed cluster settings in the Ployz evidence directory.** Cluster name, Doors declarations and clears, Sealing public identity and rotation state, backup bucket approvals, and per-Server ingress roles live as signed facts in the existing Ployz directory beside membership joins and denials. No secrets, private keys, or backup credentials enter the directory. Witnessed removals carry surviving settings to lagging and newly joined Servers.
* **Sealing key recovery and Start over.** A lost Sealing Key recovers from an explicit recovery code or bucket copy without silent resets. Start over is now a read-only guide rather than a destructive button. Reused disks refuse a noninteractive First Key replacement, and a founder awaiting its original key reports that state cleanly so Dashboard recovery choices remain visible.
* **Direct on-disk certificate exchange and ACME.** Eligible proxies rank deterministically per normalized hostname, serve current ACME challenges across every proxy, validate chains and keys on both sides, and transfer complete pairs directly over Waypost peer streams. Commit `c590075c06` removed in-memory private-key copies (`Service.bundles` and `peer::Serving.served`), reading each pair from disk through `Installs::read` only during an authorized transfer while retaining mid-transfer withdrawal.
* **Owner profile trim and unified Up rule.** Commit `f4ed520301` removed unsigned `Profile.accepts_ingress` so ingress eligibility comes only from signed history, and unified the peer Up predicate in `ViewedMachines::up`.
* **Storage fencing, baton handback, and boot cleanup.** Power-cut testing caught and closed three writer-safety bugs. Handback now fences landed ZFS roots even before Docker registers them, recognizes an exact completed Mirror pull during handback, and returns a structured `NoTransition` refusal when Volume Release targets a parked read-only root (`c14607bbee`). Boot cleanup waits for proxy confirmations before taking replaced generations out of traffic and refuses to drop copies while a peer is offline.
* **Release-line isolation and upgrade boot fix.** The installer and volume plugin reject 0.x records, requests, binaries, unmarked ZFS pools, and 0.x backup buckets with zero disk mutation, while allowing a verified 1.x record to repair a daemon overwritten by an older line (`47416c0b8d`). Live rolling-upgrade testing on `ae20a0ebda` caught two real bugs fixed in `d66ab92e6a`. `Embedded::start` previously ran `resume_membership` through `finish_members` and `MutationGate::try_mutation()`, causing every enrolled daemon to exit 1 during `ployzd install` or `upgrade-worker` restarts. `launch_worker` failed on `/usr/local/bin/ployzd (deleted)` when `tools/rolling` replaced the binary on disk before calling `ployz server upgrade`. `resume_membership` now has a red-then-green unit test; `resolve_worker_executable` has a helper unit test plus indirect live proof in `cp3-upgrade-d66ab9` (residual noted by review: the fallback launches whatever root-owned binary is at `/usr/local/bin/ployzd` without checking its version or line, and `boot_members_claim` is not yet restricted by visibility to `Embedded::start` alone).

## Live verification campaign

Every run used three or four disposable Incus guests with real Docker, OpenZFS, WireGuard, Caddy, a local Cloud dashboard, a local management relay (`127.0.0.1:35749`), synthetic data, and verified teardown receipts (`down.json`). See the [lab index](../.verify/waypost-cp3/live/README.md) and [local issue register](../.verify/waypost-cp3/concerns.md) for raw logs and timelines.

| Campaign | Scope and observed result |
|---|---|
| [Recovery, TLS, and PostgreSQL](../.verify/waypost-cp3/live/cp3-verify-recovery-0636/README.md) | Verified approved parent-chain backup restore, issuer loss and budget backoff, manual certificate validation and transfer, UI restore, and Sealing Key recovery across three Servers. Two HTTP/1.1 requests lost responses during Caddy reloads (F2 S3). |
| [Roles, settings, and Doors](../.verify/waypost-cp3/live/cp3-verify-roles-0815/README.md) | Fourth Server joined while the settings author was powered off and recovered Cluster name, key, backup destination, and certificate status. Closed Doors held ports 80 and 443 closed across restart and refused late reopens. Measured a ~60 s HTTPS delay on role re-enable (later fixed and re-measured). |
| [Lost founder response and recovery alert](../.verify/waypost-cp3/live/cp3-verify-fresh-0946/README.md) | Interrupted founder CLI before reply, recovered the original key on all three Servers with the original code, verified byte-identical bucket key copy, and rejoined three replacement identities. Fixed the Dashboard "Needs access" bug caught in [cp3-verify-fresh-0848](../.verify/waypost-cp3/live/cp3-verify-fresh-0848/README.md). |
| [PostgreSQL power cuts repeat](../.verify/waypost-cp3/live/cp3-pg-cuts-0954/README.md) | Resumed an interrupted 16.3 MB ZFS receive via resume token, survived power cuts before and after durable handoff, fenced a hidden landed root before handback, refused Volume Release against the parked copy, and verified all 17,176 acknowledged IDs and PostgreSQL identities across writer and independent restore after reboots. Continuous single-writer observer reported one inconclusive clock offset interval during a boot with no observed PostgreSQL process. |
| [Role grant and boot cleanup](../.verify/waypost-cp3/live/cp3-verify-boot-1056/README.md) | Re-enabling ingress recovered HTTPS in 5.336 s (down from ~60 s) with zero dropped probes on the other two proxies. Boot cleanup removed replaced generations from traffic after restart when all proxies confirmed, and left all four copies in traffic when Server 3 was powered off. |
| [Drain, Forget, Trash, detached disk, Leave](../.verify/waypost-cp3/live/cp3-verify-depart-1111/README.md) | Drain refused on active Volume; passkey-approved Forget dropped kernel peers; `volume restore --from` refused without writer handoff; backup restore and approved Trash restore both verified all 1,124 rows; agent-mode Trash restore refused (`forbidden`); detached device-pool marker refused pool creation; forgotten writer return stayed isolated; failed Leave and `Leave.Prepared` power cut kept `phase=participating` until clean rejoin under a new ID. |
| [0.x pool and installer refusals](../.verify/waypost-cp3/live/cp3-upgrade-ae20a0-3/README.md) | Direct `ployzd install --software-only --version 0.4.5` refused intact (`Ployz 0.4.5 belongs to another release line`). Real unmarked 0.x ZFS pool on `machine-3` refused both imported and exported with zero dataset, backing-file SHA-256, or sentinel change. Also caught the two upgrade bugs fixed in `d66ab92e6a`. |
| [Fresh install and 3-Server rolling upgrade](../.verify/waypost-cp3/live/cp3-upgrade-d66ab9/README.md) | On `d66ab92e6a`, `line-proof` passed all three 0.x installer refusals, `server upgrade 0.4.5` refused intact (`0.671 s`), and `tools/rolling` upgraded `machine-1` (`36.6 s`), `machine-2` (`37.06 s`), and `machine-3` (`40.57 s`) to `1.0.0-beta.2` (`dc691b28...`) with `NRestarts=0` and 1-attempt mixed-version agreement across all four readers at 1/3, 2/3, and 3/3. **Scope limit:** `tools/rolling` stages `1.0.0-beta.2` over `/usr/local/bin/ployzd` by hand before running `ployz server upgrade`, so this proves restart under lock, worker launch, 30 s soak, and mixed-version agreement, not the worker's own release download, signature verification, and binary swap. |

## Release comparison benchmarks (`s6`)

Both comparison schedules ran `CP3-d66ab92e6a-compare` (`d66ab92e6a`) against `CP3-legacy-compare` (`d49a0d5e8c`, 0.4.5 with Corrosion) on fresh 3 GiB / 32 GiB local Incus clusters in alternating order (5 pairs = 10 clusters per series). Earlier driver-debug attempts `s1` through `s5` are preserved with written explanations under [bench/](../.verify/waypost-cp3/bench/) and excluded from scoring. Every arm in `s6` has a verified `down.json` (`state=="removed"`), and a post-run Incus check confirmed zero leftover projects for this worktree.

Because neither 10-arm schedule completed all five legacy control pairs, the all-or-nothing 5-pair gate score is unavailable. Following the [checkpoint 1 continuation rule](../.verify/waypost-only/bench/s1/continuation.md), every planned row ran once without replacement, failed control arms remain visible, and descriptive medians below use only completed matched pairs (plus all 5/5 candidate arms separately). Note on driver equivalence: `s6` `perf` used a setup-only `meter.py` adjustment (`ba9636bf`, 5 retries with a 2 s pause for `machine-3` setup outside all measured windows, identical for both arms, vs CP1's `cc49b752` with 3 immediate retries).

### Membership, reads, withdrawal, and idle costs (`bench/s6/`)

* **Completion:** Candidate passed **5 of 5** arms (`[1, 2, 3, 4, 5]`, all `passed 0`). Control completed **3 of 5** arms (`[1, 2, 4]`). Group 3 legacy (`cp3-s6-3-legacy`) completed `join.json` then failed `machine-3` setup with 0.x's multi-entry `ployz.machine.join-trust.v1` refusal (identical to CP1 `only-s1-3-legacy`). Group 5 legacy (`cp3-s6-5-legacy`) completed `join.json` and `idle-1..3.json` before a T3 server restart sent `SIGTERM`.
* **Descriptive medians over completed pairs `[1, 2, 4]`** ([medians.tsv](../.verify/waypost-cp3/bench/s6/descriptive/medians.tsv)):

| Measure | Control (`d49a0d5e8c`) | Candidate (`d66ab92e6a`) | Ratio | vs 1.20x |
|---|---:|---:|---:|---|
| Join to agreeing views (`agreement_ms`) | 4,923.8 to 4,928.8 ms | 1,205.1 to 1,209.4 ms | 0.245 to 0.246x | within |
| Join to both views Up (`all_up_ms`) | 5,657.3 to 5,662.3 ms | 2,084.6 to 2,090.4 ms | 0.368 to 0.370x | within |
| Join CLI elapsed (`cli_ms`) | 8,700.4 ms | 18,403.8 ms | **2.115x** | **miss** |
| Forwarded SDK read p95 (`list_ms`) | 5.47 ms | 3.22 ms | 0.590x | within |
| In-guest SDK read p95 (`guest_list_ms`) | 2.99 ms | 1.72 ms | 0.575x | within |
| Profile label CLI p95 (`profile_cli_ms`) | 1,120.1 ms | 659.9 ms | 0.589x | within |
| Profile visible on both peers (`profile_both_seen_ms`) | 1,182.1 ms | 717.1 ms | 0.607x | within |
| Partition heal to label visible (`profile_repair_seen_ms`) | 946.5 ms | 534.0 ms | 0.564x | within |
| Power-on to 4 agreeing views (`boot_ms`) | 34.19 s | 35.91 s | 1.050x | within |
| Power-on to local `ployzd` active (`active_ms`) | 26.03 s | 32.37 s | **1.244x** | **miss** |
| Heal to kernel peer removal (`withdraw_ms`) | 810.7 to 833.6 ms | 386.5 to 404.5 ms | 0.464 to 0.499x | within |
| Idle Engine CPU (`cpu_cores`) | 0.0340 cores | 0.0091 cores | 0.268x | within |
| Idle Engine PSS p95 (`pss_mib`) | 122.0 MiB | 70.8 MiB | 0.580x | within |
| Idle Engine RSS p95 (`rss_mib`) | 179.5 MiB | 119.9 MiB | 0.668x | within |
| Affected processes / listeners per Server | 5 / 15 | 4 / 6 | 0.800x / 0.400x | within |
| Idle whole-VM busy CPU / memory p95 | 0.1298 cores / 556.9 MiB | 0.0949 cores / 548.6 MiB | 0.731x / 0.985x | within |
| Idle mesh traffic (`mesh_rx`/`tx_bytes_per_s`) | 268.6 B/s | 4,849.8 B/s | **18.053x** | **miss** |
| Idle mesh packet rate (`mesh_rx`/`tx_packets_per_s`) | 1.66 pkt/s | 10.76 pkt/s | **6.475x** | **miss** |

* **CP1 regressions closed.** Both CP1 misses are resolved. Forwarded SDK reads dropped from 1.365x to 0.590x, in-guest reads dropped from 1.841x to 0.575x, and all five candidate withdrawal measurements landed between 310 ms and 635 ms with zero 16-second tails.
* **Open `perf` misses (>1.20x).**
  1. **Idle mesh traffic (18.05x bytes/s, 6.48x pkt/s; 4.85 KiB/s vs 269 B/s).** `Embedded::run` refreshes peer inventories over QUIC every 1 s (`waypost.rs:265-267`) alongside the 5 s `runtime_probe::Dialer` and IPv4 `service_paths` probes. Increasing the steady-state refresh backoff or gating the management probe is the obvious next optimization if the spike proceeds.
  2. **Join CLI elapsed (`cli_ms`, 2.115x; 18.40 s vs 8.70 s).** Even though `agreement_ms` is 4x faster and `all_up_ms` is 2.7x faster, `server add` waits for direct `ConfirmJoin` and post-join Global readiness checks before exiting.
  3. **Power-on to local active (`active_ms`, 1.244x; 32.37 s vs 26.03 s).** Total recovery to all four agreeing views (`boot_ms`) stays within target at 1.050x.

### Application workloads (`bench/s6/apps/`)

* **Completion and reliability.** All **5 of 5** candidate arms completed at the harness level (`[1, 2, 3, 4, 5]`, `result.tsv = passed 0`, 5/5 PostgreSQL `PASS`, 5/5 single-order ACME TLS adoption), while all **5 of 5** candidate web-continuity checks reported **`web: FAIL`** under the strict 1 s continuous gate (arms 2, 3, and 5 failed only on the all-`endpoints` DNS channel, matching the deferred CP2 DNS item; arms 1 and 4 also had ingress breaks of 6,136.6 ms and 4,482.8 ms). Control completed **1 of 5** arms (`4-legacy`, `web: FAIL`, whose ACME TLS test censored at 320.7 s with 3 orders and zero 3-proxy adoption). On the other **4 of 5** control arms (`1`, `2`, `3`, `5`), PostgreSQL and steady web probes passed, WireGuard healed within 26 ms of `split off machine-3`, and 0.x did not recover 3 reachable Machines within the harness's fixed 80 s window (46 `agree b-repaired` checks).
* **PostgreSQL and loaded host costs completed on all 10 arms (5 full matched pairs `[1..5]`)** ([paired_pre_repair.json](../.verify/waypost-cp3/bench/s6/apps/descriptive/paired_pre_repair.json)):

| Measure (5 full matched pairs `[1..5]`) | Control (`d49a0d5e8c`) | Candidate (`d66ab92e6a`) | Ratio | vs 1.20x |
|---|---:|---:|---:|---|
| PostgreSQL data verdict | 5/5 PASS (0 lost, 0 overlap) | 5/5 PASS (0 lost, 0 overlap) | equal | pass |
| Mirror (`mirror_ms`) | 7,433.7 ms | 8,615.4 ms | 1.159x | within |
| Live writer move (`move_ms`) | 44,287.1 ms | 45,936.2 ms | 1.037x | within |
| Longest write ack gap (`longest_ack_gap_ms`) | 8,713.1 ms | 9,227.1 ms | 1.059x | within |
| Backup upload request (`backup_request_ms`) | 864.9 ms | 1,009.8 ms | 1.167x | within |
| Backup catalog visibility (`catalog_ms`) | 0 to 1,679.2 ms | 0 to 1,795.9 ms | n/a (0 lower bound) | absolute |
| Backup restore (`backup_restore_ms`) | 2,739.5 ms | 2,795.1 ms | 1.020x | within |
| First deploy on restored copy (`restore_deploy_ms`) | 8,231.2 ms | 10,442.6 ms | **1.269x** | **miss** |
| Loaded Engine CPU (`loaded_cpu_cores`) | 0.0357 cores | 0.0090 cores | 0.252x | within |
| Loaded Engine PSS p95 (`loaded_pss_mib`) | 145.9 MiB | 85.9 MiB | 0.589x | within |
| Loaded Engine RSS p95 (`loaded_rss_mib`) | 209.5 MiB | 143.5 MiB | 0.685x | within |
| Loaded VM busy CPU / memory p95 | 0.1762 cores / 706.2 MiB | 0.1711 cores / 671.6 MiB | 0.971x / 0.951x | within |
| Loaded VM steal CPU (`loaded_vm_steal_cores`) | 0.0374 cores | 0.0483 cores | **1.290x** | **miss** (host noise) |
| Loaded mesh traffic (`loaded_mesh_rx`/`tx_bytes_per_s`) | 18.82 KiB/s | 25.62 KiB/s | **1.361x** | **miss** |
| Loaded mesh packets (`loaded_mesh_rx`/`tx_packets_per_s`) | 114.3 pkt/s | 147.2 pkt/s | **1.288x** | **miss** |

* **Web fault, repair, and ACME TLS on all 5 candidate arms vs single complete control arm (`4-legacy`)** ([full_arms.json](../.verify/waypost-cp3/bench/s6/apps/descriptive/full_arms.json)):

| Measure | Control (`4-legacy`, n=1) | Candidate (5/5 median) | Ratio vs `4-legacy` | Notes |
|---|---:|---:|---:|---|
| Web deploy (`web_deploy_ms`) | 8,336 ms | 10,769 ms | **1.292x** | miss vs single complete control |
| Steady ingress p95 (`ingress_ms`) | 5.73 ms | 8.07 ms | **1.409x** | deliberate CP2 non-pooled multi-copy dial |
| Steady DNS p95 (`dns_ms`) | 3.31 ms | 2.53 ms | 0.765x | within |
| Max HTTP ingress gap (`max_gap_ingress_ms`) | 2,203.6 ms | median **0.0 ms** (worst **6,136.6 ms** arm 1, **4,482.8 ms** arm 4; `0` on arms 2, 3, 5) | 0.000x (median) | matched arm `4-current` (4.5 s) was worse than `4-legacy` (2.2 s); 2/5 candidate arms broke ingress |
| Max DNS all-endpoints gap (`max_gap_endpoints_ms`) | 27,411.1 ms | 7,245.3 ms (range 4,232 to 14,757 ms) | 0.264x | all 5/5 candidate arms `web: FAIL` on strict 1 s gate (3 DNS-only, 2 DNS + ingress) |
| HTTP loss convergence (`http_loss_ms`) | 2,816.8 to 5,086.7 ms | 0 to 1,034.2 ms | 0 to 0.367x | within |
| DNS heal convergence (`dns_heal_ms`) | 0 to 1,103.0 ms | 866.1 to 2,563.9 ms | n/a | overlapping 0 lower bound |
| ACME order to issue (`order_to_issue_ms`) | censored (320.7 s, 3 orders) | **577.0 ms** | n/a | 5/5 single-order issuance, 0 duplicates |
| ACME issue to all 3 proxies (`issue_to_all_ms`) | censored | **854.0 to 1,710.9 ms** | n/a | live proof of `f4ed520301` + `c590075c06` |
| ACME order to all 3 proxies (`order_to_all_ms`) | censored | **1,424.0 to 2,280.9 ms** | n/a | total wall clock 6.96 to 9.40 s across 5 clusters |

* **Open `application` misses (>1.20x) and continuity failures.** `restore_deploy_ms` (1.269x) and `web_deploy_ms` (1.292x) reflect direct per-Server deploy steps and proxy-load confirmations. `ingress_ms` (1.409x; 8.07 ms vs 5.73 ms) is the cost of CP2's non-pooled 200 ms dial limit on multi-copy upstreams (`caddy.rs`). All five candidate arms reported `web: FAIL` under the 1 s continuity check, with ingress gaps on arms 1 (6,136.6 ms) and 4 (4,482.8 ms, worse than `4-legacy`'s 2,203.6 ms) and `0 ms` ingress gaps on arms 2, 3, and 5. `loaded_mesh_bytes_per_s` (1.361x) carries the same ~6 KiB/s background Waypost polling overhead measured at idle.

## Stateright model checking and focused checks

All **33 distinct** selected Stateright models in `core/crates/ployz-verify` passed (`join_consumption` ran in both sets; 477 test runs passed, 0 failures, 1 manual-only 39M-state / 28 GB test ignored by annotation in `baton_passed_over`).

* **Data, storage, TLS, serving, settings, and upgrade models (`final-data-ae20a0ebda`):** 23 models, **345 passed, 0 failed, 1 ignored** in 1,858.43 s, including `baton_local` (39.8M and 34.8M states), `volume_runs` (15.6M states to depth 112), `published_acks` (3.95M states to depth 45), `baton_past` (1.33M states to depth 17), `caddy_load` (1.20M states to depth 39; broken-control runs reach 2.30M to depth 41), `route_watch` (684k states to depth 22), `settings`, `sealing_recovery`, `backup_chain`, `acme_issuance`, `certificate_transfer`, `pass_land`, `trash_restore`, `stop_first_restore`, `volume_marks`, `volume_delete`, `copy_order`, `first_placement`, `drain_copy`, `join_consumption`, and `upgrade_attempt`, with forced counterexamples for broken guards.
* **Authorization and receipt models (`authorized-5bb1b4`):** 11 models (overlapping `join_consumption`), **132 passed, 0 failed** in 175.37 s. These ran at `5bb1b4cf09` (10 commits before `d66ab92e6a`; `ployz-verify` changed only `pass_land.rs` after that, though daemon code in `profile.rs`, `membership.rs`, `owners.rs`, `certificates/*`, and `installer/` changed).
* **Post-fix regression run (`final-fix-d66ab92e6a`):** `join_consumption` and `upgrade_attempt` re-ran on `d66ab92e6a` (**32 passed, 0 failed** in 0.56 s). Note that `upgrade_attempt` already assumed daemon startup succeeds under the installation lock, so this rerun is a regression check rather than model proof of the `resume_membership` fix.
* **Focused checks on `d66ab92e6a` and `ae20a0ebda`:** `cargo fmt --all -- --check`, `git diff --check`, `real-wait-lint`, `cargo clippy -p ployzd-core --all-targets -- -D warnings`, 27 `machine::waypost::tests::` tests, `installer::upgrade::tests::`, 53 `certificates::` tests (5 consecutive runs on `c590075c06`), 14 `ployz-connect` `context::` tests, 38 Node SDK checks (in `builds/CP3-ae20a0ebda-compare/sdk.log`), and all 9 files / 25 `dashboard` `*.static.test.ts` static-analysis tests passed. Unit and lint runs on `d66ab92e6a` ran in-session and were not separately archived under `.verify/`.

## Production source footprint and mechanisms

Using the pinned tree-sitter production classifier (`classifier.sha256`) and manual reconciliation (`audit.tsv` / `audit-branch.tsv`) across both repositories at Ployz `d66ab92e6a` and Waypost `d2285ec0b0`:

| Comparison (reconciled production lines) | Ployz added / deleted (net) | Waypost added / deleted (net) | Combined added / deleted | Combined net |
|---|---:|---:|---:|---:|
| vs Original reference (`d49a0d5e8c` & `c395dc271d`) | +22,148 / -26,223 (-4,075) | +656 / -146 (+510) | +22,804 / -26,369 | **-3,565** |
| vs Clean branch points (`94ccdbe807` & `c4322817`) | +22,148 / -26,223 (-4,075) | +595 / -146 (+449) | +22,743 / -26,369 | **-3,626** |
| vs Approved CP2 (`90ab47f5a0` & `d2285ec0b0`) | +12,014 / -6,814 (+5,200) | +0 / -0 (0) | +12,014 / -6,814 | **+5,200** |

* **Waypost shrinkage:** Waypost shrank from **3,556** production lines at the paused M06 audit (`ab3ee41081`, 3,495 `src/` + 61 `readers/src/`) to **2,121** production lines at `d2285ec0b0` (2,060 `src/` + 61 `readers/src/`), a **-1,435** line reduction.
* **Like-for-like breakdown (`review-subtract.md`):** Raw classifier groups show Corrosion removal (`-5,913`) as the sole large subtraction, offset by signed membership and owner views (`+3,571`), serving and TLS (`+1,552`; the certificate subsystem alone is ~4.1k lines, roughly 10x Uncloud's exchange branch), and Waypost (`+510`). Roughly **2,270** deleted lines come from intentionally removed offline failover (`volume failover`, `volume start-anyway`, offline Baton confirm, and their Dashboard UI). Excluding those removed features leaves a like-for-like reduction of roughly **-1,100** production lines across both repositories, compared with Uncloud's application-only -12,521 Go lines (which does not carry customer-signed approvals, retained denials, live proxy confirmations, or local ZFS writer fencing).
* **Dependencies and lockfiles (`d49a0d5e8c` -> `d66ab92e6a`, `c395dc271d` -> `d2285ec0b0`):** `core/Cargo.lock` moved from 744 to 749 entries (676 to 681 unique crates, +5: `hashlink`, `rsqlite-vfs`, `sqlite-wasm-rs`, `waypost`, `waypost-readers`; Corrosion was an external Go binary, not a Cargo crate). `waypost/Cargo.lock` moved from 380 to 405 entries (347 to 367 unique crates, +20, mostly `stateright` dev dependencies plus `waypost-readers`). `dashboard/pnpm-lock.yaml` is unchanged.

### Hard Gate item 2 mechanism audit

| Check | Status | Notes and remaining copies |
|---|---|---|
| Corrosion in source, `Cargo.lock`, packaging, testkit, runtime | **Removed (0 hits)** | Verified by `git grep` across both repos and by 60+ live guest inventories (`ployzd` on UDP 7575, 4 processes / 6 listeners vs 5 / 15). **Stale docs remain** in `docs/user/troubleshooting/servers.md:640-680,1002`, `core/DESIGN.md`, `.agents/feature-map/{observe,servers}.md`, and two skills; update in P-G before any landing. |
| Second membership writer | **None** | Signed directory history is the sole source of membership and ingress roles after `f4ed520301`. |
| Waypost policy interpreter | **None** | Waypost `src/` has no grant parser, subnet allocator, or Ployz policy logic. |
| Private socket bridge | **Present in standalone Waypost only** | Waypost keeps `src/bin/post.rs` and `src/local.rs` (214 production lines, charged in Waypost's 2,121 count) plus `go/` (~893 lines incl. tests) for standalone Waypost users (`waypost-only.md:54`). Ployz embeds the Rust library directly, never builds or ships `post`, and has zero `node.sock` references. Decide before landing whether standalone `post` stays in Waypost. |
| Shared TLS writer | **None** | `Service.installs` is the sole writer (`&mut`); `Pairs.installs` is read-only behind `Arc`; Caddy reads files only. |
| Replicated SQL floor | **None** | Only Machine-local SQLite files remain (`docker/spec_store.rs`, `machine/local_machine/consumption.rs`, `network/linux/bridge/stopped.rs`, Waypost `src/owners/store.rs` local cache, and `PLOYZ_STORE=sqlite:` test mode). |
| General remote Docker API | **None** | Byte bridges remain scoped to Full-only port-forward tunnels and Build Grant registry forwarding. |
| Replica-based permission | **None** | All authorization checks verify local signed receipts, signed history, and direct resource state. |

## Operations reconciliation and safety matrix

The independent Opus 5.5 outcome audit ([review-outcomes.md](../.verify/waypost-cp3/review/review-outcomes.md)) reconciled supported 0.x operations against 1.x. Removed operations (`volume failover`, `volume start-anyway`, offline failover UI, destructive Start fresh) are documented as 0.x-only (`ae20a0ebda`), and hand-edited multi-server SSH `config.yaml` setup is documented in `docs/user/cli/overview.md` (`ae20a0ebda`, though no CLI subcommand builds one for an existing Cluster yet, F3 S5). Two small wording nits remain open (`review-outcomes.md` F2-F4; Cloud mapping `no_transition` to generic text, F2 S2; agent-refused Trash restore leaving a Cloud draft Volume, F2 S2).

The independent Opus 5.5 security audit ([review-final-diff.md](../.verify/waypost-cp3/review/review-final-diff.md), updated below with the post-audit live runs on `d66ab92e6a`) found **zero must-hold Cloud-bar holes**. Accepted residuals from `AGENTS.md` and `waypost-only.md:199` remain unchanged (Cloud reordering or substituting work without disclosure, a tampered approval page shown during a deliberate approval, and log-masking gaps for encoded values, values under 6 bytes, and Docker's 16 KiB splits).

| # | Safety edge (`waypost-only.md:182-195`) | Status | Evidence and remaining unexercised edge |
|---|---|---|---|
| 1 | Cloud substitutes founder, recipient, address, subnet, keys, or bundle step | **PASS** | CP1 signed enrollment/replay, `approval_binding`, `join_consumption`, CP3 founder recovery (`fresh-0848`, `fresh-0946`), boxed receipt sidecars (`5bb1b4cf09`). |
| 2 | Session or CI identity attempts lasting authority | **PARTIAL** | Real handler admission matrix, Full-only recovery enroll, agent Trash restore refusal (`depart-1111`). **Open:** live CI key rollout and automatic key path. |
| 3 | Session ends early, clocks skew/roll back, or request crosses expiry | **PARTIAL** | CP2 15-minute expiry, offline issuer, in-process clock rollback, queued rule resume. **Open:** interruption during a rule mutation. |
| 4 | Receipt omitted, duplicated, wrong purpose, sibling step, or after issuer removal | **PASS** | CP2 withheld/altered/swapped/replayed receipts, bundle witness isolation, offline saved proof, explicit retry. |
| 5 | Routine build, CI rollout, delayed rule, preview, hook, or retry alters work | **PARTIAL** | `build_handoff`, `selected_commit`, `rule_end` models, CP2 rule-runner death and preview rule. **Open:** real GitHub build/hook integration. |
| 6 | Session action, relay, image swap, unsigned Service, stale name, or profile redirects data | **PARTIAL** | Signed-only serving, approved-first-writer restore binding, Full-only tunnel, `f4ed520301` profile trim. **Open:** live private registry credential isolation; on-disk Docker layer corruption after hard power cut (`concerns.md`). |
| 7 | Report arrives before restriction, reordered batch, or author disappears | **PARTIAL** | CP1 restrictions-first and reaffirmed withdrawal, `roles-0815` surviving proofs. **Design limits:** overlapping removals with no common witness (F2 S7) and 1,024-fact / 2 MiB settings ceiling (F1 S6). |
| 8 | Forget races active visit, cert send, key share, log stream, or Volume transfer | **PARTIAL** | CP1 Forget killed receive/send in 3.1 s / 0.8 s, CP2 Device revoke in 682 ms, `peer.rs` mid-send revocation watch. **Open:** live Forget racing cert send, key share, or log stream. |
| 9 | Partial journal, lost marker, stale disk, disk full, whole-disk rollback, duplicate identity | **PARTIAL (limit)** | `Leave.Prepared` power cut, detached device Pool refusal, fenced hidden root (`depart-1111`, `pg-cuts-0954`). **Design limit:** whole-installation rollback or duplicated identity has no independent detection anchor. |
| 10 | Private path fails while control stays up, proxy disappears, or DNS reloads stale state | **PASS (safety)** | CP2 one-way cuts, missing Caddy blocks switch, stale-input DNS restart, `s6/apps` median 0 ms ingress gap (worst 6.1 s arm 1, 4.5 s arm 4; `web: FAIL` 5/5). **Availability open:** DNS convergence during faults (deferred by owner) and ingress gaps on 2/5 `s6/apps` arms. |
| 11 | Old writer returns, detached disk reappears, late task lands, or two operators race | **PARTIAL** | `pg-cuts-0954` fenced hidden root + Release refusal, `c14607bbee` structured `NoTransition`, `depart-1111` forgotten writer return, `baton_*` / `volume_runs` models. **Open:** Docker restart during stop-first, two racing operators, and inconclusive clock interval on `pg-cuts-0954`. |
| 12 | Sealing rotation, recovery or a bucket change races a backup or restore | **PARTIAL** | Exact parent-chain restore (`recovery-0636`), `863f37e7ac` line separation, `bucket-persistence.md`. **Open:** interrupted key rotation racing an in-flight backup, changed recipient mid-upload. |
| 13 | Challenge, certificate, or proxy role changes during transfer | **PARTIAL** | `boot-1056` 5.34 s role recovery (ran at `d204455054`, before `f4ed520301`), `s6/apps` 5/5 single-order ACME + on-disk transfer on `d66ab92e6a` (`f4ed520301`, `c590075c06`), bad key/host refusals. **Open:** failed Caddy reload while a healthy cert serves; role re-enable retest post-`f4ed520301`; reload HTTP response loss (F2 S3). |
| 14 | Local helper crashes, old installer runs, or Cloud routes between lines | **PARTIAL** | `line-proof` on `d66ab92e6a`, `0.4.5` CLI + direct installer refusals, imported + exported unmarked 0.x ZFS pool refusals (`cp3-upgrade-ae20a0-3`), 3-Server pre-staged rolling upgrade (`cp3-upgrade-d66ab9`). **Open:** worker's own release fetch/verify/replace path (pre-staged by `tools/rolling`), live positive test of `47416c0b8d` replacing a 0.x daemon over a 1.x record, explicit helper-crash mapping. |

## Hard gate verdict and decisions for review

| Hard gate criterion (`waypost-only.md:217-219`) | Verdict | Summary |
|---|---|---|
| 1. Strictly negative combined production delta and Waypost shrinkage | **MET (with caveat)** | Combined net **-3,565** vs original pair (**-3,626** vs branch points). Waypost shrank **3,556 -> 2,121**. Caveat: ~2,270 deleted lines are removed offline failover; like-for-like saving is ~-1,100. |
| 2. Zero Corrosion and no forbidden mechanisms | **MET for Ployz; PARTIAL across both repos** | Zero Corrosion in code, `Cargo.lock`, packaging, testkit, and runtime. Stale Corrosion user/design docs remain for P-G. Waypost's standalone `post.rs`/`local.rs` private socket bridge (214 lines) + `go/` SDK still exists for non-Ployz users pending a decision. |
| 3. All campaigns and every safety case pass | **NOT MET (blocks landing)** | Candidate completed 10/10 harness arms and passed all targeted CP3 drills, but all 5 candidate `application` arms reported `web: FAIL` (2 with ingress gaps of 6.1 s and 4.5 s), 11 safety-matrix rows remain PARTIAL, 0.x baseline failures prevented full 5-pair gate scores, and DNS convergence during faults remains open. |

**Decisions needed before any landing or stack slicing:**

1. **Accept or close the PARTIAL safety-matrix edges and design limits:** decide which unexercised edges (CI key rollout, real GitHub/private registry integration, Forget vs cert/key share, Docker restart during stop-first, failed Caddy reload) must run live before slicing, and accept or redesign the two explicit limits (row 7 overlapping removals + 1,024-fact settings cap; row 9 whole-disk rollback / duplicate identity).
2. **Mesh polling and deploy latency regressions:** decide whether to tune the 1 s Waypost `Embedded::refresh` interval and always-on 5 s `runtime_probe::Dialer` (which caused the 18.05x idle / 1.36x loaded mesh traffic miss) and accept or optimize `cli_ms` (2.12x), `restore_deploy_ms` (1.27x), `web_deploy_ms` (1.29x), and `ingress_ms` (1.41x from non-pooled multi-copy dials).
3. **Product ergonomics and standalone Waypost:** decide whether to ship a CLI builder for multi-server SSH contexts (F3 S5), keep or remove Waypost's standalone `post.rs`/`local.rs` socket binary, and clean up the stale Corrosion docs and `waypost-line-audit.md` in P-G.
4. **DNS convergence during path faults:** revisit the CP2 deferred DNS release concern before any public 1.0 preview.
