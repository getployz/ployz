# Waypost or nothing

**The owner approved the private spike through checkpoint 3.** [The deployment report](waypost-cp2.md#availability-follow-up) records the HTTP fix and the open DNS release concern. [Checkpoint 1](waypost-cp1.md) covers membership, removal and earlier performance concerns. Stop at checkpoint 3. Keep all work local and unpublished.

Delete Corrosion in the first local change on a fresh 1.0 branch. Embed one Waypost node in `ployzd`. Give the node authenticated connections, direct visits and replaceable observations from each owner. Keep every decision about trust, placement, serving and storage in Ployz.

The [combined audit](waypost-line-audit.md) found 2,703 more production lines at the pause. The test for this proposal is whether it can do the whole job with fewer lines and fewer mechanisms across **both** repositories. A smaller Ployz paid for by a larger Waypost fails that test if their sum grows.

| Private checkpoint | What a person can do | What would stop the experiment |
|---|---|---|
| [1. Join and survive removal](#1-join-and-survive-removal) | Add and remove real Servers and run a signed database on one | Membership, trust or the database needs Corrosion or a second authority |
| [2. Deploy and keep serving](#2-deploy-and-keep-serving) | Operate through another Server during failure and roll a Service under load | A missing answer becomes permission, an outage drops the last copy or a receipt widens authority |
| [3. Recover and count](#3-recover-and-count) | Move the writer, restore a backup, replace an issuer and upgrade one Server | An unsafe recovery, an unresolved safety claim, or no net deletion |

Only a passing third checkpoint permits [review slicing](#conditional-landing-order). All three checkpoints are local experiments.

## Why stop the previous sequence

- **Attack the Premise.** We expected each early migration to retire more machinery than it introduced. The first proof saved 12 lines combined. By M05 the total had grown by 2,601. Stop paying for two live stores and two policy boundaries.
- **Redesign From First Principles.** Start each read by asking who can answer it. Ask a Server for its present state. Verify evidence locally when the answer must outlive the author. Check the actual resource again before acting.
- **Laziness Protocol.** Use direct calls, one owner feed and one small set of signed facts. Reject a second replication protocol, a general query language, a scheduler and an issuer lock. Every proposed record below needs a consumer that cannot recover it from the owner.
- **Outcome-Oriented Execution.** Permit a broken build inside the private spike. Require a working, installed product at three checkpoints. No compatibility store, temporary runtime switch, per-commit lab or publication while exploring.

## Start from a clean pair

After approval, freeze both starting commits, the installed control packages, supported operations and the same line classifier as the audit. Use the clean 0.x control and Waypost with the visitor proof, or their reviewed equivalents on the then-current trunks. Record any intervening changes separately. Apply only the fresh-install boundary, the matched proof and independently justified fixes. Do not fork the paused M06 product or import the W05 journal.

The reference pair for the full cost is Ployz `d49a0d5e8c` and Waypost `c395dc271d`. Also report the change from the actual two branch points. Debit the proof once. Check that improvements unrelated to this replacement cannot manufacture the saving.

1. Remove the entire `ployzd-core/src/corrosion/` module, schema, dependency, service, launcher, configuration, admin client, migrations, ports, release image and test fixtures upfront. Remove its baked lab image and doctor assumptions too. Keep the old control image intact elsewhere. Use compile errors as the list of decisions still missing.
2. Do not introduce a store-shaped adapter, empty success, fake membership, implicit fallback or dual write. During private development an unfinished operation is explicitly unavailable. It earns no test credit. Leave 0.x installation, upgrades, Cloud and data untouched. Reject a mixed line before claiming enrollment or writing disk.
3. Work in two local repositories. Waypost's generic transport and owner tests can proceed alongside Ployz's deletion and policy work. Pin an immutable revision at each checkpoint. Preserve the existing review stacks without changing them. No public 1.0 branch, deployment, release, stack surgery or merge follows from approving this design.

## One path for each answer

```mermaid
flowchart LR
    U["CLI or Cloud with the original approval"] -->|"Visit the selected Server"| W
    subgraph S["One Server"]
        subgraph D["ployzd"]
            W["Embedded Waypost"] -->|"Caller identity and bytes"| A["Ployz admission"]
            W -->|"Complete owner observations"| V["Local view with missing answers"]
            A -->|"Verify and commit"| F["Ployz signed facts"]
            F -->|"Active peer bindings"| W
            F -->|"Restrictions"| V
            A -->|"Recheck local authority"| L["Docker, ZFS and local records"]
            L -->|"Public observations"| W
        end
        V -->|"Atomic serving inputs"| N["Independent DNS and Caddy"]
    end
    W <-->|"Owner updates and scoped visits"| P["Other embedded nodes"]
```

**Waypost.** Start with its existing in-process node, host-supplied peers and streams. Retain the single-owner lock, pin and connection replacement checks, stream shutdown, gap detection and bounded encoding. The host supplies the exact current peer set. A changed pin invalidates held streams. A visit authenticates an endpoint and caller. Ployz checks the requested operation. No grant parser, subnet allocator, validation queue, denial channel, special recovery transport, retained-facts API or Ployz-specific topic in Waypost. The Ployz installation runs no separate Waypost unit and opens none of its four private sockets. Keep unrelated standalone users working.

**Operators.** Resolve one immutable target ID. Reuse direct connections for management, inventory, logs, deploy actions and selected image destinations. A Cloud relay or sole SSH host may carry an end-to-end bound visit. It cannot confer the entry Server's scope. A denied direct call stays denied. Preserve the distinction between peer, management, visitor and user signing identities. Never expose a general Docker socket. Return each target's observed result, refusal, failure, omission or unattempted suffix. Retry only the intended step with its original identity.

**Lifetime.** Start one embedded node when the local identity is eligible. Derive peer bindings from one committed Ployz revision. Withdraw ordinary access if self is disputed. Cancel held calls and transfers on withdrawal, and ignore late closes from replaced links. Bind a first-contact visit to an approved contact, its exact peer key and the pending join. Let another approved contact make progress if the first stalls. Leave stops publication before removing local state. A late refresh cannot overwrite Resetting or bypass the changed-record guard.

**Observations.** The owner publishes small public fields once. Keep the last complete generation across a missed read and label it stale. An inspected empty set withdraws entries. An unread key stays unknown. Stage a multi-frame generation under strict byte, item and time limits and reveal it only when complete. On disconnect, restart, owner replacement or a gap, discard the partial generation and resume from a proven cursor or a snapshot. A fresh key cannot inherit another owner's sequence. Never infer absence, death, permission or a free Volume from missing data.

**Serving during a daemon stop.** Embedding ends fresh peer updates on that host while `ployzd` is down. Keep DNS and Caddy independently running. Give them only the last validated, atomically installed serving configuration bound to this installation and generation. Use existing local reload and health mechanisms. No second Waypost reader or writable copy of the directory. Apply known withdrawals before publishing a narrower view and refuse older generations. Cold start without trusted input cannot route a remote copy. Keep safe local answers. If independent withdrawal or last-copy service cannot survive a stopped daemon, the design fails checkpoint 2.

### Challenge every replicated value

| Question or old state | Smallest proposed source | What disappears |
|---|---|---|
| Who is a member and which addresses are theirs? | Verified Ployz grants minus permanent denials, with conflicts visible and unroutable | SQL registration, Waypost assignments, the second deny topic, pin learning and mutable row identity |
| What does a Server report? | Its own labels, placement preference, public runtime and actual proxy status. Missing profile means listed, incomplete and ineligible for new placement | Machine table, profile merge guards and inferred departure |
| What runs and where? | Minimal owner observations for names, copies, service addresses and generation. Ask the owner for full Docker detail, ports, storage and logs | Full replicated Docker bodies, global census cache, duplicated fan-out and client forwarding |
| Is a route usable? | Separate control link, daemon response, actual private path and proxy-loaded generation. Query the relevant owner | Gossip suspicion, RTT parsing, SQL health sampling, route rows and push hints |
| Is a Volume safe to use? | Owner inspection, the existing local writer record, exact copy identity and authorized handoff | Any permission derived from an inventory row, missing holder or successful relay |
| Did a Server see or admit something in time? | A portable, purpose-specific receipt beside the signed work | F02 and F03 as replication systems, subject to the receipt tests below |
| Who serves a certificate? | Protected files on serving hosts, public offers and authorized direct transfer | Shared certificate bodies, distributed locking, row compare-and-set and decoder cache |
| What must survive the author? | The typed facts below | Generic cluster keys, W05, W06 host review and W10 as separate systems |
| What stays local? | Trust roots, revocations and clocks that already have local scope, consumption records, rule floors, credentials, recovery secrets, ZFS state, build and backup data | No new replication of private material, command history or desired state |

### One Ployz fact exchange

Keep a small durable set of **original evidence**, keyed by content digest, in the existing local persistence boundary. Use one serialized admission path for local writes and received evidence. A fact binds its kind, installation, subject, exact payload, author and any required predecessor or generation. Preserve the original customer approval where required. A Server attestation cannot replace it. The transport sender is never the author by implication.

On join, reconnect and a changed set digest, exchange a bounded inventory and request missing records over the same authenticated visit. Start with a flat list of digests. No event broker, per-kind protocol, arbitrary SQL, generic conflict resolver or new service. An announcement only wakes a pull. A missed last announcement needs a reconnect or bounded reconciliation check. Do not relay unverified records. Bound pending bytes, retries, disk growth and CPU. Reject an oversized local fact before spending a one-use answer.

Stage a complete advertised set and its prerequisites. Verify independently of delivery order. Recheck the sender, local trust and current revision at commit. Commit accepted facts and local replay evidence before exposing any positive effect. Apply denials and restrictions before activations. An independently verified withdrawal may narrow immediately. Missing dependencies cannot be skipped to activate a grant. A bad item must not permanently stop independent withdrawals or repair. A joining Server needs the admitting Server's exact committed prerequisites and its own confirmed binding before ordinary traffic, publication or cleanup. This proves a local snapshot, never global completeness.

| Surviving fact | Admission and merge rule |
|---|---|
| Join | Customer-approved cluster root, immutable ID, both peer keys, subnet, recipient and issuer, plus the admitting Server's settled confirmation. Verify current trust at settlement. Retry returns the same sealed result. Private bootstrap pins never replicate as grants. |
| Denial | An authorized Forget produces permanent subtractive evidence. Preserve ID and key exclusions. A subnet becomes reusable only after the applicable withdrawal. A replica's local Forget works offline. A peer report never triggers Leave, reset or deletion. |
| `signed_service` | Keep a grow-only restriction per qualified service while a weaker local create is legal. Persist it before a signed copy can be offered. Never serve a weaker copy after observing the restriction. Delete this fact only if every non-system create and route must be signed and the existing full-access workflows pass. |
| Sealing | Verify public identity and the exact recovery or rotation transition against the previous key. A stale completion cannot clear a later pending change. Conflicts block sensitive use. No private key in the set. |
| `backup_bucket` | Keep the exact approved destination, generation and supersession evidence. Recheck before upload and restore. Conflicting authorization blocks the operation. Credentials, manifests and bytes stay on the protected backup path. |
| Doors | Retain authorized declarations and explicit clears. Missing, invalid and cleared differ. Concurrent conflicting access changes cannot open access. Preserve an independently issued proxy retirement if one exists. A live proxy reports only its own state. |
| Name | A display value. Order by logical revision and stable author ID on a tie. Never use a display name as authority. Preserve duplicate Server names and require a specific ID. |

These are seven **candidates**, not a quota. Operator certificate withdrawal may require an eighth, small signed hostname policy record. A stale offer cannot prove that a manual certificate was never cleared. Do not put keys there or hide an independent policy inside Doors. If a configuration override has no supported writer, remove the lookup after proving that on the fresh line.

Keep denials, restrictions and anti-rollback evidence across restart and author loss. Verify historical evidence against its authorized origin and predecessor. Relaying bytes confers no new signing authority. A departed signer cannot issue a new positive grant. If a previously unseen positive claim cannot be distinguished from one fabricated after revocation, require renewed approval. Keep known restrictions even when the signer leaves.

Compact only with proof that an offline holder cannot resurrect a superseded value. A durable local commit and a confirmed surviving copy are different outcomes. Report which occurred. A sole lost copy cannot be reconstructed. A missing, foreign, truncated or reverted history must not bootstrap an old identity as a new founder.

### Can a 96-byte receipt replace F02 and F03?

**Yes for distribution, conditionally.** The current [session verifier](../crates/ployz-authority/src/authority/session.rs) distinguishes the signed body or bundle from the [specific version admitted](../crates/ployzd-core/src/machine/local_machine/admission.rs). Preserve two purposes and reject substitution in both directions. Witnessing a bundle never admits all its versions.

Prove a 96-byte **additional proof** consisting of a 24-byte issuer lookup hint, an 8-byte Server observation time and a 64-byte signature. Use the already approved full Server signing identity for verification. The hint is never a key, and an ambiguous match fails. The signed input includes a dedicated domain and version, purpose, full issuer binding, installation, grant digest, exact canonical signed body or bundle and the relevant step or admitted version digest. Bind all authorization scope, including the service, placement, data access and recipient where relevant. Reconstruct it from the supplied signed work and trusted local evidence. The work, grant, signer history and encoding cost extra bytes. The existing 96-byte connection proof is bound to a live channel and cannot serve this purpose.

1. The issuing Server checks its own durable clock floor, session end, trusted passkey and exact 15-minute window. A witness follows successful live verification. A version receipt follows actual recorded admission. A preview, refused step, expired replay or merely seeing a request earns no admission receipt.
2. Record the exact result durably before returning it. A lost reply can fetch the same receipt without a new timestamp. Keep it with the existing local consumption record. A Cloud workflow or offline CLI carries it alongside the original work. No replicated witness table and no dependency on Cloud when operating locally.
3. The receiving Server verifies the original authorization and the purpose-specific signature. Check applicable present-day trust, revocations, service and rule floors, build identity, recipient, local scope and replay state again. Never wind the whole verifier's clock back. Time evidence answers one question about one action. It cannot admit an unsigned sibling, revive a rule or open a session.
4. An offline but still trusted issuer can be verified. An issuer removed before first presentation could backdate a new signature. Reject an unanchored historical claim in that case. Use independently established prior evidence or request fresh customer approval. Withholding or losing a receipt can block replay. It cannot create authority. If this costs a required recovery path, the receipt design has failed. Do not silently restore F02 or F03.

### Certificates without a shared private-key store

The [Uncloud exchange](https://github.com/nick-potts/uncloud/blob/b18435e961453de4fee9170086161bbe2ec011b3/internal/machine/caddyconfig/exchange.go) moves complete bundles directly. Its [ranking](https://github.com/nick-potts/uncloud/blob/b18435e961453de4fee9170086161bbe2ec011b3/internal/machine/caddyconfig/generation.go) orders eligible hosts deterministically. Its [issuance code](https://github.com/nick-potts/uncloud/blob/b18435e961453de4fee9170086161bbe2ec011b3/internal/machine/caddyconfig/issuance.go) lets backups try later. It does **not** guarantee one global order during a partition.

Use the authorized ingress set and normalized hostname to rank candidates. Losing a link does not change rank. Prefer one issuer per agreed set. Keep renewal timing, failure budget and restart backoff local. Permit a lower-ranked rescue only under the existing issuance limits, with fresh checks for usable material. Two separated views may order twice. If a global single issuer is mandatory, accept paused renewal until authorized succession. A timeout cannot guarantee exclusivity.

Advertise only a fingerprint, generation, public challenge and attempt-scoped withdrawal. Fetch a complete matching bundle directly from a currently authorized serving peer. Check both endpoints, hostname permission, exact generation and withdrawal status before sending and installing. Validate chain and key together, correct host, validity and trust policy, including operator-provided roots. Persist atomically with restricted access. Confirm the fingerprint Caddy actually serves. An old clear cannot erase a new order. A valid clear must defeat an old offer. No account keys, private serving keys or credentials enter a topic, public certificate response, Cloud or logs.

### What a partition cannot prove

Preserve [Ployz's local authority and partial-result rules](../DESIGN.md). A reachable connection, a silent peer, an empty observation or a Cloud claim cannot prove that a writer stopped. The same applies after Forget. A still-running isolated Server can keep serving its old workload.

Keep the existing local Volume identity, birth, run floor, writer baton, copy GUID, marks, restart policy and durable step results. Recheck under the resource's local turn. A new copy remains read-only until the old writer has durably relinquished that exact generation and the authorized successor has verified the final point. Lost replies can leave no writer. They must never authorize two. Do not restart the source after an uncertain target start without proof that doing so is safe.

Refuse replacement, pruning or promotion with an unseen, disputed, unread or potentially newer holder. A first creation requires a positively authorized new identity and target. Missing history cannot turn a redeploy into a first creation. An offline source requires an independently proven fence or the operation waits. Neither a data-loss confirmation nor an epoch number alone stops a running writer.

The [current design](../DESIGN.md#6-machine-local-authority) acknowledges isolated old writers after restore, explicit shared writes, concurrent operators and a Docker restart window. Do not claim a stronger guarantee by changing a model assumption. For an exclusive Volume, any reproduced overlapping writable interval blocks the spike. Preserve the signed shared-write opt-in separately. If strict exclusion makes an existing offline failover unavailable, report the exact blocked operation for review.

## Three verification campaigns

Run one integrated campaign on an immutable pair at each checkpoint. Reuse its isolated setup for related faults. A failed gate gets a focused correction and a repeat of affected evidence. No per-slice VM matrix. No substitute proof from a previous architecture.

### Required at all three

- [ ] Record both SHAs, package and SDK digests, lockfile, provider, test data, fault timeline, commands and cleanup. Use [verify-server](../../.agents/skills/verify-server/SKILL.md) with a fresh Boat Cloud cluster of three, real Docker and ZFS, the checkout release, a local Cloud and an isolated CLI. Add a fourth Server where needed. Run doctor before and after each fault. Record actual service, process, image, port and dependency inventories showing zero Corrosion and no separate Waypost unit.
- [ ] Use production decision functions in [Stateright](../crates/ployz-verify/src/). Cover delay, duplicate, reordered and lost delivery, restart on either side of persistence, concurrent change and eventual recovery after contact resumes. Save state counts, depth, assumptions and shortest counterexamples from deliberate broken guards. A reachability example does not prove progress under every schedule. Test the concrete storage and wire assumptions separately.
- [ ] Run the real PostgreSQL `verify-cluster probe` on a managed ZFS Volume. Record acknowledged IDs independently, writer histories, snapshot GUIDs and operation outcomes. Read back through a separate isolated restore. Require every acknowledged ID through the chosen cut, no unexpected rows in a quiesced exact snapshot, no divergent committed histories and no overlapping exclusive writers. Account separately for in-flight requests and deliberate point-in-time recovery. Reject an unknown result.
- [ ] Run the [Cloud negative controls](#open-security-and-recovery-tests) on disposable fixtures with positive controls using the same operation. Observe local trust records, actual mounts, processes, installed routes and harmless sentinels. An error response alone proves nothing. An unfinished operation cannot pass a negative test. Carry unexercised cases forward explicitly. Check all of them on the final pair.
- [ ] Run focused tests, format, real-wait lint, relevant Clippy and type checks. Exercise UI changes through [verify-dashboard](../../.agents/skills/verify-dashboard/SKILL.md) with real Servers, a reload and screenshots. Use CI for the complete gate. Record line movement by repository, outstanding risks and the independent review. Tear down the labs and verify the provider receipts.

### 1. Join and survive removal

The conflict and decision checks below ran on the local pair. The [report](waypost-cp1.md) separates four-Server observations from in-process and model evidence. The overall campaign remains open. The local scope excluded hosted Boat, and the heavy-write exercise missed acknowledgments.

**Build after the initial deletion.** Connect the embedded node to existing approval, enrollment and Machine records. Implement one fact exchange, exact commit and withdrawal, pinned bootstrap, a minimal owner view, direct reads, WireGuard peers and enough real deploy and storage behavior to run the signed database. Remove the old version-floor startup gate. Fresh founders have an explicit identity. An empty view never elects a founder.

- [ ] Join B and C through A. Drop the restrictions reply and restart the CLI. Require one settlement, the same recipient and no new trust. Stop validation, interrupt initial storage creation, restart after commit and before reply, restore an older history and try a foreign identity. Only genuinely fresh, unfinished initialization can resume as fresh.
- [ ] Partition C, Forget C on A, restart A, heal and add D through B with A offline. Reintroduce C's old grant and profile. Verify exact kernel peers, no stale stream or data transfer and no cleanup on C. A new approved ID must work. Cut the last writer's connection during the PostgreSQL probe and prove that nobody promotes a replacement.
- [x] Have two entries approve the same subnet. Both contenders remain visible as possible holders. Neither routes or places. A disputed self loses ordinary links. Recovery uses a restricted visit to a pinned, still-eligible contact that already admits it. Accept only the relevant signed resolution after a local recheck. Removing the other contender restores only the right binding. Removing the caller, a stale source or two conflicting resolutions cannot grant authority.
- [x] Check `join_consumption`, `assignment` including first start and conflict, `member_removal`, `removal_marks`, `approval_binding` and the fact import and readiness transitions. Break denial precedence, allow a partial import and replay a stale commit. Each must fail. Stop if the smallest safe exchange still needs a second policy engine.

### 2. Deploy and keep serving

The [installed campaign](waypost-cp2.md) ran on three Incus guests and a local Cloud. The roll, publisher crash, daemon outages and stale-input restart kept serving. The focused repeat passed all 3,607 HTTP requests. The first item stays open for [DNS convergence during faults](waypost-cp2.md#availability-follow-up), including a daemon restart while probes cannot be sent. The owner deferred that release concern for the rest of the spike. The checked items combine installed observations, in-process tests and bounded models. Hosted Boat and the complete negative-control matrix remain unverified.

**Build on checkpoint 1.** Replace inventories and status with one owner feed. Send normal operations to their targets. Remove entry forwarding, duplicated Docker reads, route hints, query subscriptions and session SQL. Deliver the two receipt purposes, protected services, independent DNS and loaded proxy acknowledgements. Move the CLI, SDK and Dashboard onto the same explicit partial outcomes.

- [ ] Roll two versions under continuous numbered HTTP traffic and in-container DNS queries. Crash a publisher mid-generation. Stop just `ployzd`, restart DNS with stale inputs, lose an entry, and reconnect with a new link identity. Check exact eligible answers, live loaded generations and continuous service where a healthy copy exists. A disabled or missing proxy cannot silently waive a required acknowledgement.
- [x] Keep a control relay alive while cutting only the private path, including a one-way failure. Measure both independently. An open control stream cannot prove service reachability. An unknown link cannot mean Down. A stale ACK, changed target or missing required proxy must keep the last serving copy in place. Recover without restarting DNS to make the test pass.
- [x] Rename two Servers to the same name, omit a profile, interrupt the last update, and revoke a Device during a held operation. Exercise direct reads, logs, images, SSH-only access and partial deploys. Check deterministic ID selection, named failures, no privilege escalation, no false departure, no silent replacement Volume and an uninterrupted original writer. The replacement attempt was refused with an incomplete inventory. Neither peer held a populated mirror.
- [x] Run a real 15-minute expiry and a controlled clock rollback. Deliver both exact receipt kinds after expiry with the issuer offline. Withhold, alter, swap and replay them. Kill the Cloud runner and retry a rule deploy. Repeat a permitted operation without Cloud. Compare actual data-bearing effects to the exact approved work. The rule workflow resumed after its worker died while queued. A separate SDK runner died after claiming a signed Service deployment, before preparing it. An explicit retry applied that revision after expiry. A saved preview rule also ran and retried with its issuer offline. Interruption during a rule mutation remains unverified.
- [x] Check `watch_gap`, `runtime_rows`, `session_version`, `build_handoff`, `rule_end`, `service_floor`, `published_acks`, `route_watch`, `caddy_load` and owner snapshot ordering. Break the unread/empty distinction, receipt type binding and loaded-route check. Stop on a hybrid snapshot, broadened authority or loss of the last safe route.

### 3. Recover and count

**Build on checkpoint 2.** Finish direct certificate exchange, signed settings, recovery and sealing transitions, backup destinations, owner-only storage paths, boot cleanup and the fresh-install boundary. Remove remaining compatibility shims, obsolete models, duplicate fixtures, packaging hooks and old environment assumptions. Keep the behaviors and negative controls those models protected.

- [ ] Move a live PostgreSQL writer. Interrupt incremental transfer, power off either side before and after the durable handoff, lose the reply, retry and reboot both. Exercise Mirror, drain, Trash, Forget, failed Leave, interrupted reset, detached disk and forced recovery. Verify retained read-only copies and refusal on a stale generation. Restore a separately approved backup and its exact parent chain. Check every ID against the external trace.
- [ ] Stop the author after a surviving peer has the proof. Add a new Server through that peer. Exercise an interrupted key rotation, a delayed clear, a renamed Cluster, opened and withdrawn Doors and a changed backup recipient. Prove that loss of every valid holder is reported as a recovery condition. No silent reset or fallback trust.
- [ ] Use a disposable ACME service. Verify the current challenge through every proxy. Interrupt the preferred issuer, partition candidates, exhaust a retry budget, restart and renew. Verify actual TLS fingerprints after transfer, withdrawal and recipient removal. Test manual material, mismatched key and chain, stale offers, last-copy loss and a failed reload while a healthy certificate still serves.
- [ ] Check `baton_local`, `baton_mesh`, `baton_past`, `baton_passed_over`, `volume_runs`, `volume_marks`, `volume_delete`, `copy_order`, `first_placement`, `backup_chain`, `acme_issuance`, `upgrade_attempt` and the missing key recovery and retained-evidence transitions. Force counterexamples for old-writer restart, late handoff, missing backup ancestry and stale certificate clear.
- [ ] Rehearse a fresh install and a same-line rolling upgrade with a separate 0.x control. Reject cross-line enrollment, installation, restore and RPC before side effects. Run the full safety matrix. Reconcile all previous operations with real successful outcomes or explicit owner-approved product changes. Compare total production code, policy owners, writers, long-running processes, stores, loops, messages, sockets and dependencies. No release or merge.

## Open security and recovery tests

Every row is **open for the replacement**. No prior run certifies a new boundary. Assume Cloud controls routing, storage, responses, ordering and retries. Include routine pushes, automatic deployments and CI key rollout without a person present. The [project security bar](../../AGENTS.md#cloud-security-bar) is the pass criterion.

| Edge to test | Required outcome |
|---|---|
| Cloud substitutes a founder, recipient, address, subnet, peer key, management key or bundle step | Only the exact customer-approved binding settles. No redirected trust or plaintext. A duplicate issuer, ambiguous key, unsupported signer, malformed or oversized proof fails before consumption. |
| Session or CI identity attempts lasting authority | No new Server, Device, passkey or trusted key. No wider Private Access, backup, restore or key recovery. Require the exact non-session approval for the operation. A stolen Cloud session alone grants none of these. |
| Session ends early, clocks skew or roll back, or a request crosses expiry while queued | Enforce the issuing Server's durable floor and local End. No first acceptance after expiry. Earlier witnessed work retains only its allowed scope. Revoking the signer or changing a rule still has its defined effect. |
| Receipt is omitted, duplicated, supplied under another purpose, paired with a sibling step or first presented after issuer removal | No reconstructed trust from Cloud, a lookup hint, a transport proof or a reported time. No backdating. Reapproval is explicit if the original evidence cannot be verified. Test offline CLI and lost reply. |
| A routine build, CI key rollout, delayed rule, preview, hook or runner retry changes the approved work | Recheck repository, branch, selected commit, build identity, rule generation and end, image, namespace, full spec, mounts, privileges, environment, login, region and recipient. No alternative input reaches protected data. |
| A session action, relay, image swap, unsigned Service, stale name or injected profile redirects data | Only a verified branch build, passkey-approved spec or authorized full-access CLI can reach Sealed values, private registry credentials, database or Volume data. Check actual containers and destination. An admission never grants an unrestricted shell, socket, image read or backup download. |
| A report arrives before its restriction, a hostile peer reorders a batch, or the author disappears | A restriction takes effect before an offer can be used. No grant through cyclic issuer proofs. No resurrected ID, profile, route or key. Unknown dependencies remain unavailable. A failed scan cannot block a known local withdrawal. |
| Forget races an active visit, certificate send, key share, log stream or Volume transfer | Revalidate at use, close held traffic for the exact binding and refuse stale completion. An unrelated survivor stays connected. Previously delivered bytes cannot be recalled. Revoke and rotate exposed material where required. |
| Partial journal, lost marker, stale disk, disk full, rollback of every local file or two restored copies of one identity | Never infer fresh authority from a missing file. A copied or wholly rolled-back installation cannot detect itself with a colocated checksum. Require an independent recovery anchor or quarantine and re-enrollment with a new identity. No blind reactivation of a writer. |
| Private path fails while control stays up, a proxy disappears or DNS reloads stale state | Unknown is never an ACK or a Down exemption. Require the actual loaded replacement and current binding before taking the last copy out. Reject an address outside its assigned subnet. Preserve a safe last-known route without reviving a known denial. |
| Old writer returns, a detached disk reappears, a late task lands, or two operators race | A stale run, receipt or mirror cannot grant a write or authorize destruction. No empty replacement, implicit discard, unsafe promotion or second exclusive writer. Check Docker restart during stop-first and boot with missing storage. |
| Sealing rotation, recovery or a bucket change races a backup or restore | Recheck recipient and exact signed destination before transfer. Reject redirected uploads, stale key clears, incomplete ancestry and unapproved restore targets. Never replicate recovery secrets. |
| Challenge, certificate or proxy role changes during transfer | A role report cannot authorize key receipt. Reject stale generations, host substitution, partial material and removed recipients. Bound duplicate orders, retain backoff and serve the previous valid certificate on reload failure. |
| Local helper crashes, an old installer runs, or Cloud routes between release lines | No writable shared authority for DNS or the Volume plugin. No private material in projections, diagnostics or public responses. No 0.x data mutation, enroll-token consumption or upgrade through the wrong channel. |

**Explicit limits.** A disconnected Server cannot learn a new denial until it hears from a survivor. A missing author cannot guarantee a second durable copy. No embedded node can supply fresh updates while its daemon is stopped. Local checksums cannot detect whole-disk rollback. Deterministic rank cannot prevent every duplicate order. A remote claim cannot fence a running ZFS writer. Test the consequences of each. If safe refusal would remove a required operating mode, stop for a product decision.

Keep the accepted residuals separate. Cloud can reorder or substitute work without disclosure. A compromised approval page can mislead someone deliberately approving. Log masking can miss encoded values, values shorter than six bytes and Docker's 16 KiB splits. Fix small issues that need a rare deliberate action. Record larger ones once. No residual excuses automatic disclosure or a new trust grant.

## When to measure

Prioritize architectural simplification and deletion. Use Stateright to check the ordering rules and targeted real installations to verify the behavior that changes. Keep the correctness, authorization, isolation, recovery and data-safety requirements at every checkpoint. A missed acknowledgment, lost service or unavailable recovery stays open even when a timing comparison looks good.

| Checkpoint | Scope |
|---|---|
| 1 | Finish the existing five-pair series for cold boot, join to agreement, withdrawal, direct reads and idle costs. Preserve failures, censored attempts and open regressions in the [checkpoint report](waypost-cp1.md). Stop for review. |
| 2 | Focus on removing duplicate paths and proving deploy, repair and serving with real workloads and Stateright. Record visible stalls and failures during those exercises. Skip the comparative benchmark campaign. |
| 3 | Once feature complete, run the exhaustive comparison against the original releases. Include the checkpoint 1 measures, observation traffic, profile visibility, repair after a gap, DNS and route recovery, deployment, request failures, transfer and recovery time, acknowledgment gaps, restore correctness, challenge and TLS adoption, and total host costs. |

For the final comparison use matched release builds, topology, workload, clocks and data. Alternate the order over five matched groups. Use 30 samples after warmup and the median group p95 for repeatable operations. Use one event per group and the median bounded elapsed time for transitions. Keep every failure and censored attempt. Do not benchmark each intermediate implementation.

Retain the original targets and the [earlier unresolved measurements](../.verify/waypost-roster/bench/README.md) for landing review. Above 1.20 times a comparable baseline is a miss. Report uncertainty, missing equivalents and required absolute budgets. Limit the initial investigation of each performance regression to 30 minutes. Document it and continue unless it threatens availability or correctness. Avoid tuning paths scheduled for deletion.

### Hard gate before any landing work

- [ ] Both repositories together have a strictly negative production delta against the original pair and the clean spike bases, after explaining unrelated drift. Report gross additions and deletions separately. Record generated runtime logic and dependency costs beside the source count. Demonstrate that Waypost shrank from its paused 3,556 production lines including the proof crate. Reject moving the same store between repositories.
- [ ] No Corrosion at source, build, image, runtime, testkit or install time. No second membership writer, Waypost policy interpreter, private socket bridge, shared TLS writer, SQL floor, general remote Docker API or replica-based permission. List remaining copies and why each must exist.
- [ ] All three real campaigns and every safety case pass on the relevant product behavior. Preserve the final integrated evidence, missing-feature inventory, reviewer objections and performance exceptions. A failed deletion gate means re-evaluate the architecture before slicing.

The [Uncloud spike](https://github.com/nick-potts/uncloud/tree/96b8d07d33fe94216a00fc4b126782af667d2c64) removed 12,521 net non-test Go lines in the measured application paths. That is an application-only reference across different features and languages. Aim for its direct owner calls, small observations and lack of a shared certificate store. Ployz still needs independently verifiable approvals, retained restrictions, live proxy confirmations and local writer protection. The spike has not yet shown that it can afford them.

## Conditional landing order

These are provisional review boundaries. They are **not** implementation phases or existing PRs. Cut them only after the hard gate. Keep tests and the relevant model with the behavior they protect. A large cut with no independently intelligible review boundary comes back for review. Do not repair a review split by reintroducing a production fallback.

| Proposed native stack | Depends on | One review question per layer and likely files | Evidence to carry |
|---|---|---|---|
| Waypost W-A, W-B | Reviewed Waypost trunk | W-A covers connection identity, lifetime and visits in `direct` and `owners/connections`. W-B covers complete owner observations in `owners/store` and `replication`. | Replacement, gap, restart, frame boundary and real linked owner proofs from 1 and 2 |
| Ployz P-A, P-B | Clean 1.0 base. P-A can stand alone. P-B needs the reviewed Waypost revision. | P-A isolates the installer, release line and protocol. P-B embeds the node and removes the extra target hop in `ployz-connect`, management and the daemon. | Cross-line refusal, direct scope, identity and lifecycle from 1 |
| Ployz P-C, P-D, P-E | P-B and W-B | P-C covers original evidence and recovery in Machine admission. P-D covers receipt verification and its CLI, SDK and Dashboard callers. P-E covers owner views and live action checks in deploy, DNS and ingress. | Lost reply, author loss, expiry, partial deploy, route and data checks from 1 and 2 |
| Ployz P-F, P-G | P-E | P-F covers certificate transfer and recovery in ingress and storage. P-G accounts for the complete deletion in source, packaging, diagnostics and fixtures. | TLS, ZFS, boot, support boundary and final recount from 3 |

The spike deletes Corrosion on day one. The eventual review series may present the deletions beside their callers in a different order. Do not leave an installable intermediate release with two stores. Verify native GitHub stack membership and order, exact Waypost pin, tree equivalence, focused checks and CI on the review series. Repeat affected live proof when a split changes behavior. Keep the existing proof stack intact. No merge without separate owner approval.

**Stop at checkpoint 3.** The private work may cover implementation, verification and reporting through that checkpoint. Publication, migration, landing and release need separate approval.
