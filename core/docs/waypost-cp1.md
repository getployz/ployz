# Waypost-only checkpoint 1

**The subnet conflict is fixed. Checkpoint 1 stops here for review.** This private spike covers fresh installations only. Heavy disk writes still triggered an availability failure. Nothing was pushed, merged, published or migrated. Checkpoints 2 and 3 remain on hold. The [approved plan](waypost-only.md) defines the remaining gates.

Ployz `6ebacfcfc0bbb0c6e8887d61ef3e3c4ac20fd588` embeds Waypost `a4f6057463b4e2a7ddb8282a98f7d81808d5e280` in the daemon. We deleted the Corrosion module first, then rebuilt its callers. The 0.x install path remains separate. The later fixture, model lint and documentation edits leave the measured production code unchanged. The Waypost revision is local and a new clone cannot fetch it from the upstream remote. The [evidence index](../.verify/waypost-only/README.md) and [implementation and independent review log](../.verify/waypost-only/dispatch.md) are local to this checkout.

## Can two approvals for one subnet recover?

**Yes, in all three confirmation orders and with either choice of survivor.** A and B independently approved X and Y for the same subnet. Each approval was valid in isolation. In the failing partition test, A and B discovered the conflict after healing and withdrew both routes. That closed the ordinary inventory path X and Y needed to learn about the conflict. Both newcomers kept their old views and routes through the test timeout.

[The scoped visit](../crates/ployzd-core/src/machine/waypost/visit.rs) can still reach an approved contact after the private route disappears. A disputed caller can receive a signed warning bound to its own identity and rival. The warning stays private, persists across restart and conveys no positive authority. The caller drops ordinary links. Placement must still account for both possible holders, and cannot use either. [The admission turn](../crates/ployzd-core/src/machine/local_machine/directory.rs) checks the source, binding, local revision and signatures again. A partial reply cannot choose a winner. A complete resolution must arrive from an eligible contact that admits the survivor and satisfy [the warning and removal rules](../crates/ployz-decide/src/member_removal.rs). A removed caller may learn its own exact signed withdrawal.

* [The checked-in four-Server regression](../crates/ployz-testkit/src/subnet_conflict.rs) failed against the earlier daemon and passed on the frozen daemon. Both holders had been independently active. The two entries reported both as conflicts, the holders lost their routes and ordinary membership reads, and forgetting Y restored only X. The final A, B and X views and kernel peers agreed.
* [Two further Docker schedules](../.verify/waypost-only/tests/docker/README.md) covered concurrent and sequential confirmations. A pending holder may have no interface yet. The tests sample route and eligibility state. They cannot rule out every transient between observations. The [separate planner case](../crates/ployz/tests/deploy_plan/volumes.rs) verifies a disputed possible holder prevents a replacement. No workload was deployed onto either disputed Server.
* [A fourth Docker run](../.verify/waypost-only/tests/docker/restart/README.md) restarted X and Y while A and B were both paused. Both reopened with zero kernel peers and refused the roster when sampled. This check had no undisputed restart control. The persistence test below checks what kept the holders isolated. Both entries still showed both conflicts after resuming. B then forgot X. Only Y recovered, with the exact A, B and Y bindings and routes.
* [The Stateright model](../crates/ployz-verify/src/assignment/contested.rs) explored 1,439 states to depth 16. Twenty broken variants produced 25 failed property checks. Recovery is reachable given eventual delivery. Progress under every schedule is unproven. [In-process tests](../crates/ployzd-core/src/machine/waypost/tests.rs) covered early warnings, lost contacts, opposite withdrawals, incomplete replies, signed re-endorsement and reopen with real files and Iroh endpoints.

## What was deleted

| Compared with the original audit | Added | Removed | Net production lines |
|---|---:|---:|---:|
| Ployz | 7,086 | 21,821 | −14,735 |
| Waypost including the reader | 612 | 146 | +466 |
| Combined | 7,698 | 21,967 | **−14,269** |
| Combined counting six retained test modules as maintained code | 7,819 | 20,727 | −12,908 |
| Combined excluding all identified deferred file groups | 7,312 | 11,918 | **−4,606** |

The original pair is Ployz `d49a0d5e8c` and Waypost `c395dc271d`. The two actual branch points `94ccdbe807` and `c4322817` already include the 61-line Waypost reader. The combined delta from those branches is +7,637 and −21,967, net −14,330. [Counts and reproduction](../.verify/waypost-only/footprint/proof/README.md) reconcile tests, generated output, dependencies, and both definitions of the baseline.

The 14,269-line reduction includes 7,671 lines in deferred serving files and 1,992 in backup, key recovery and offline promotion files. The narrower estimate still includes mixed files. It cannot predict the final saving. The Corrosion group alone removed 5,913 classified production lines. Signed membership and the owner view added 2,231. Waypost's `src/` fell from 5,218 physical lines at the pause to 2,476. Counting production and the reader, Waypost has 2,077 lines today, versus 3,556 paused and 1,611 originally.

The Linux daemon shrank by 5,111,864 bytes. The CLI grew by 314,640 bytes and the release native SDK grew by 71,304 bytes. The normal Cargo dependency graph for both Linux binaries decreased from 582 to 570 name/version pairs. The lockfiles grew. The control SDK came from the release cache and the candidate was built locally.

### How close this is to Uncloud

The Server runs one embedded endpoint with no separate Waypost unit or four-socket handoff. The peer set comes from one local decision. A single owner observation enriches it. Runtime reads ask the owner directly. The old Machine and Docker SQL tables, SQL boot floor, learner, admission bridge, registration row and Corrosion service are gone. Waypost carries observations and authenticated streams. Ployz owns grants, denials, admission and storage decisions.

Ployz still keeps overlapping evidence. A one-use receipt can republish a settled grant after interruption. The signed history can outlive its author. The Machine checkpoint guards that history and its local restrictions still prevent replay. The owner profile enriches the signed assignment without overriding it. Machine views, direct Docker reads and SDK snapshots duplicate some inventory work. Local copy identity, durable writer records and kernel routes each describe a different resource. Dropping any of their checks requires evidence that answers the same question. The owner and transport boundary is simpler. Serving continuity, automatic deployments and recovery are still missing, so comparing this saving directly with Uncloud’s 12,521-line Go reduction would be misleading.

## What ran on real installations

All new guest tests used disposable local Incus VMs, local Cloud, Docker, kernel WireGuard and ZFS through [verify-server](../../.agents/skills/verify-server/SKILL.md). The latest instruction restricted this work to local development infrastructure. **The requested external Boat run remains open.** There were no remote hosts under test. The tests enabled service and build roles only. The default ingress follow-up can fail after successful enrollment while serving is withheld.

* **Lost answer.** One confirmed join settled before the first CLI exited with the restrictions undelivered. Both daemons and sockets stopped. Reopening the joining Server first left it pending, with no peers. [An independent packaged CLI](../.verify/waypost-only/tests/incus/resume/README.md) recovered the same binding and recipient with one receipt and unchanged trust. A [separate filesystem check](../.verify/waypost-only/tests/installation/proof.log) recovered only an explicit retry of the same unfinished initialization. A missing, truncated or foreign history failed closed.
* **A different admitting Server.** A forgot C twice during a partition. A restarted, C returned and B continued to exclude C. With A powered off and C’s daemon stopped, B admitted D. [The approval and installed peers](../.verify/waypost-only/tests/incus/members/README.md) showed A, B and D agreeing with two exact peers each after A returned. C itself recorded the removal and had zero peers. Its container ID, restart count and sentinel stayed unchanged. The test used the Server management operation. It did not remove the Cloud routing entry.
* **Single writer.** A normal agent request stopped for approval. No PostgreSQL container or managed root appeared on any of the three guests. A different new test Cluster used the seeded owner to sign the fixed workload. A wrote throughout a roughly 25-second partition. B refused replacement planning and promotion with incomplete inventory. Neither B nor C had a populated mirror. This demonstrates the refusal and the observed single writer, and leaves promotion of a populated mirror and fenced handoff unproven. [The external PostgreSQL probe](../.verify/waypost-only/tests/incus/pg/README.md) recorded 929 acknowledged writes, 637 during confirmed isolation. The writer before and after the read and an independent network-isolated ZFS clone returned the same IDs 1 through 929. Guest Docker events and storage observations showed one writer. This was a quiesced exact snapshot readback. It did not test a product backup restore.

### In-flight Volume transfers

We paused one end and the service that owned it, then removed C through A. In two separate three-Server runs we observed that the surviving endpoint’s transfer process was gone while its counterpart was still paused.

* [B’s receive process](../.verify/waypost-only/tests/incus/receiver/README.md) was gone within 3.117 seconds of starting Forget. The last positive liveness check was about five seconds before the request. The earlier snapshot remained readable, transfer progress remained recorded and A was reachable. C’s writer was still running after release.
* [A’s send process](../.verify/waypost-only/tests/incus/sender/README.md) was gone within 0.808 seconds. C’s Volume plugin and receive process were paused while its daemon stayed up. The 384 MiB setup write had already finished. PostgreSQL acknowledged 270 of 270 inserts in one session. We compared those IDs to an isolated snapshot of A’s writer. C’s interrupted mirror had received about 14.7 MB.

Both intervals include observation overhead. The observations do not identify the precise cause of exit or authorize resumption or promotion.

[The original socket-release checks](../.verify/waypost-only/tests/incus/endpoint/README.md) failed. C retained its UDP address after self-removal with zero peers. Its checkpoint and zero peers survived restart, which freed the address. An in-process Iroh test showed that a reader could retain the address after protocol shutdown and refusal of a new connection. A concurrent version of that probe stopped with an unexplained `DirectoryUnavailable`. We did not instrument protocol shutdown inside the installed daemon.

## Unresolved write stalls

**The availability check under bulk writes failed.** Each of two overlapping trials found all submitted IDs in the writer and the independent snapshot. During the setup write, 48 of 689 and 64 of 1,086 inserts committed without a client acknowledgment. The second trial flushed every 8 MiB. Both trials showed uninterrupted acknowledged progress during the actual refresh and withdrawal. A separate earlier trial could not establish which endpoint had ended the transfer. [The failed attempts](../.verify/waypost-only/tests/incus/sender/README.md) remain in the record.

[One diagnostic trial per release](../.verify/waypost-only/tests/incus/pressure/README.md) repeated that setup without any membership event. Each lost four client sessions and missed 64 replies. All rows were present at the cut. The longest gap between acknowledgments was 4.960 seconds on the original release and 8.925 on the spike. A separate SQL connection observed inserts waiting on PostgreSQL log writes or synchronization while visible progress stalled on both builds. The evidence cannot explain the difference between the two gaps. Keep the two-second stall threshold and repeat on representative storage before landing. The probe did not retransmit unanswered inserts. A client retrying a committed operation could duplicate it.

## Performance and availability for review

**The planned five-pair result is incomplete.** The third original-release cluster requested approval to enroll C and the permitted retry reported a different enrollment already installed. No replacement was run. Its successful B join and reads and the corresponding checkpoint run remain individually visible in the [attempt ledger](../.verify/waypost-only/bench/s1/attempts.tsv). The [measurement record](../.verify/waypost-only/bench/README.md) preserves the failure and the original 1.20× target.

All ten scheduled clusters were removed. Nine completed the exercise. The descriptive medians below use only the four complete pairs, groups 1, 2, 4 and 5. They do not establish a passing five-pair result.

| Measure | Original | Checkpoint 1 | Ratio |
|---|---:|---:|---:|
| Join to agreeing views | 4.523–4.529 s | 1.073–1.078 s | 0.237–0.238× |
| Forwarded SDK read p95 | 4.14 ms | 5.65 ms | **1.365×** |
| Power-on to four agreeing views | 41.48 s | 27.96 s | 0.674× |
| Heal to kernel peer removal | 777.6–797.2 ms | 8260.9–8281.0 ms | **10.362–10.649×** |
| Idle CPU per Server | 0.0366 cores | 0.0067 cores | 0.184× |
| Proportional memory p95 | 116.4 MiB | 63.1 MiB | 0.542× |
| Affected processes per Server | 5.0 | 3.0 | 0.600× |
| Distinct observed port bindings | 15.0 | 4.0 | 0.267× |

**Peer withdrawal is the main open concern.** Two paired runs removed C from B’s kernel within 0.406 seconds of healing. The other two took 16.136–16.156 and 16.869–16.890 seconds. No run took eight seconds. The median averages the two central observations. Every completed run eventually confirmed a durable denial, the exact remaining peer and a private echo from A. The clock includes delivery of the removal and kernel reconciliation. It cannot say when the local decision changed or whether any traffic passed during the interval.

**Read latency also missed the target.** The forwarded SDK read p95 was higher in every complete pair. The in-guest diagnostic was 3.68 ms on the original release and 6.78 ms on the checkpoint build, a 1.841× ratio. Neither cause is established. The unmatched third checkpoint run had a forwarded p95 of 11.62 ms.

Earlier agreement on exact bindings did not save as much time to full readiness. Both views reported Up after 5.064–5.068 seconds versus 5.346–5.352 seconds originally. Local readiness after power-on was slower at 23.96 seconds versus 21.53, even though agreement across the four views was faster in the median. The last original cluster took 74 seconds to agree. The idle figures cover affected processes and reflect the missing DNS and serving work. The [earlier open measurements](../.verify/waypost-roster/bench/README.md) stay on the pre-landing review list.

## Authorization, safety and open gates

[Focused proof](../.verify/waypost-only/tests/core/README.md) covered the signed enrollment, Device and session boundaries, explicit withdrawal, replay, clock checks, unknown and partial inventories, admission to Docker, placement, boot and both sides of held Volume I/O. [Model counts and counterexamples](../.verify/waypost-only/tests/models/README.md) include 77 focused passes and a separate 39,194,542-state ownership run. The latter used the same production decision and model sources as the frozen pair. Counterexamples include releasing a dispute on partial evidence, accepting a stale commit, two first writers, issuing a handoff receipt too early and promoting an isolated mirror.

**Release remains blocked.** The [full matrix](waypost-only.md#open-security-and-recovery-tests) stays open until the corresponding operations are available on the final pair.

| Boundary | What is still open |
|---|---|
| Membership | A missing warning issuer can delay recovery until it returns or is withdrawn. A removal recorded before the exact endpoint was known can block access elsewhere without reaching the removed Server. A rare collision with several different bindings for one ID can keep them isolated. A join can report success or a generic retry before the operator sees the dispute. |
| Authority after loss | Existing restrictions survive loss of their issuer. A previously unseen positive grant that can no longer be proved requires renewed approval. The complete operator recovery path, exhaustion of bounded history and sustained disk failure need separate exercises. A wholly rolled-back or duplicated installation cannot establish freshness from its own files. |
| Data and placement | An exclusive first creation and initial writer must match the Server named in the signed birth. Prepare reserves capacity only. Unknown holders, conflicting views, incomplete surviving-peer responses and durable holds can block startup or restart. Multi-Server dashboard selection may require an explicit target. Rule selection can name a host with unsuitable labels or capacity. Shared writes remain an explicit exception. |
| Recovery | Offline mirror promotion and Start Anyway are unavailable. Forget changes membership without fencing a running writer. Full handoff under power loss, detached storage, recovery after total local rollback, Volume restores, old disks and upgrades remain unproved. Fresh installations have no conversion from an earlier forgotten-origin schema. |
| Cloud | A Cloud role, session or reported time cannot replace the original authorization. Portable receipts, revocation across clocks, full automatic build and key rollout paths, protected Service replay, foreign recipients and queued expiry across independent hosts still need the final matrix. An unavailable operation earns no safety credit. |
| Serving and keys | Independent DNS and ingress, loaded proxy confirmation, direct certificate exchange, Door and name changes, key rotation and recovery, backup destinations and restores remain deferred. No stopped-daemon serving or private-route guarantee follows from an open Waypost link. |

A peer may reaffirm an already signed withdrawal from an author the receiver cannot presently verify as a member. The exact current source must vouch for it, with the same power it has to issue a fresh restriction. This can preserve a denial after the original author departs. A formerly delivered byte cannot be recalled.

The accepted Cloud residuals still apply. Cloud can reorder or substitute work without disclosure, a tampered page can mislead someone approving during a breach, and log filtering can miss encoded values, values shorter than six bytes or Docker’s 16 KiB splits. Rare actions taken deliberately during a breach still require separate review. Automatic disclosure and unauthorized new signers remain blockers.

## Review boundary

Review the stricter recovery behavior, missing serving and restore features, local-provider substitution and unresolved regressions before continuing. If approved, checkpoint 2 will prioritize architectural deletion, targeted real workloads and Stateright. The [full comparative campaign](waypost-only.md#when-to-measure) waits for feature completion at checkpoint 3. No landing sequence has been cut.
