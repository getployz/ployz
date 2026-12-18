---
name: verify-published-acks
description: Model-check how a Deploy, LastIn and the boot pass learn which copies each Ingress Proxy routes by asking each proxy live (the proxy's RouteEvidence answer, the reader's lanes with one read in flight, the floor and the question a read must cover, the membership sample's Down set, and the fenced-retirement skip's Asked::Every read through fenced_retry_has_nothing_stale), against two proxies and an entry with lagging replicas, a rolling Deploy that keeps, adds, removes or never has an Ingress Hostname, proxy and entry daemon restarts, a proxy reported Down that rejoins, reads that go unanswered, loads in doubt, and a stray copy the plan never saw, with the Stateright model in core/crates/ployz-verify/src/published_acks.rs. Use when a change touches publishes_hostname_anywhere or ResolvedServiceSpec::publishes_hostname in ployz-core, RouteEvidence in ployz-decide's caddy_load.rs, fenced_retry_has_nothing_stale or PlannedCopies in ployz-decide's fenced_skip.rs, ployzd's live_routes.rs (Watch, Lane, Waits::read and read_out), read_live_routes or read_routed_copies in machine_api/local.rs, Ackers::must_ack in route_acks.rs, routed or last_in in machine/local_machine/rotation.rs, the boot pass's route reads in boot_pass.rs, Copy::publishes, Listed or the wait_* functions in ployz's deploy/cleanup.rs, proxy_wait in deploy/exec/mod.rs, the group Outs in deploy/exec/publish.rs, or the dependency wait (Schedule::dependent_servers_of, cleanup::wait_in_on, containers_in_own_store).
covers:
  - core/crates/ployz-client/src/deploy/cleanup.rs
  - core/crates/ployz-client/src/deploy/exec/mod.rs
  - core/crates/ployz-client/src/deploy/exec/publish.rs
  - core/crates/ployz-client/src/deploy/machine_calls.rs
  - core/crates/ployz-client/src/deploy/schedule.rs
  - core/crates/ployz-core/src/rpc/ingress.rs
  - core/crates/ployz-core/src/service/serving.rs
  - core/crates/ployz-decide/src/caddy_load.rs
  - core/crates/ployz-decide/src/fenced_skip.rs
  - core/crates/ployz-model/src/domain/spec.rs
  - core/crates/ployzd-api/src/machine_api/local.rs
  - core/crates/ployzd-core/src/boot_pass.rs
  - core/crates/ployzd-core/src/live_routes.rs
  - core/crates/ployzd-core/src/machine/local_machine/rotation.rs
  - core/crates/ployzd-core/src/route_acks.rs
sync:
---

# Verify published acks

The model in `core/crates/ployz-verify/src/published_acks.rs` explores one Service with an old copy C0 on proxy P1 and a new copy C1 on proxy P2, read through the entry E, which runs no proxy. Each Machine reads its own replica of the Container rows, which takes each row's newest value independently and at any time. Start states fix whether C0 and C1 publish an Ingress Hostname (a rolling Deploy that keeps the hostname, adds it, removes it, or never has one); for a hostname removal, the entry may also start without C0's row. When C1 publishes nothing, a start state may add a dependent that starts on P1.

There are no ack rows. Each proxy's daemon answers from its `RouteEvidence`: a pass that settles sets it to what Caddy and the Caddyfile route, a load in doubt widens it (a copy either config routes may be In), and a daemon restart leaves it unknown while Caddy keeps dialing what it loaded. The model calls the real `RouteEvidence::settled`, `widened` and `answer`.

Readers ask the proxies over lanes: E has a lane to each proxy, P1 has a lane to P2 and reads its own proxy in memory. A lane has one read in flight. Its answer is the proxy's answer at the send, and it arrives later, or gets no answer. A reader (E's waits; P1's listed wait; LastIn, floored when the run first asks the Out, where `read_out` floors a fresh reader at each ask, which only narrows what counts; P1's boot pass) counts a lane's newest read only if it was sent at or after the reader's floor and asked at least the reader's question. A daemon restart drops that Machine's lanes. A proxy may be reported Down, and rejoin later. A read lists a Down proxy with no answer, as the wire does: every reader leaves it out at its judgment, and none counts it as a confirmation. Judgments call `RoutesRead::unacked` with `routes_all` and `routes_none` over the answers, and the entry wait's confirmations come from `RoutesRead::acked`.

The run is publish.rs's start-first path: create C1, bring it In, wait at E for C1 routed (or give up on the proxies still silent once one confirms, which ends the run with C0 kept In beside the gap, as the `STRAGGLER_WAIT` gap does), wait at P1 for C1 routed, send C0 Out (LastIn needs C1 In on its owner and, while C0 publishes, every proxy not Down answering LastIn that it routes C1 In; a refusal is asked again), wait at E for C0 routed nowhere, stop C0, remove its row. A wait or guard reads the proxies only when the copy it is about publishes. In the fenced start state the plan fenced C0's retirement, and C2, an earlier run's stopped copy that P1 set Out, is still In in P2's view, so P2 routes it, while the plan's snapshot never had it. After the Out the run reads every copy at E and calls the real `fenced_retry_has_nothing_stale`; when it covers retries the run stops C0 without the unlisting.

The guarantees are observation-time: each answer is one proxy's statement at its own instant, and each judgment holds for the proxies the reader's membership sample didn't report Down. A proxy reported Down that rejoins may still dial what it dialed until its next pass.

The properties, in one sentence each:

- G2-public: when the run stops the old copy after its unlisting, no proxy the unlisting didn't see Down dials it on a public listener.
- G3-public: when a wait of the run reads a new publishing copy routed, every proxy it didn't see Down dials it.
- Once replication settles, every proxy is Up and has passed, and every reader has heard each proxy's current answer, no wait of the run is left waiting, its Out included.
- The run gives up its Out only when no other copy is In and serving.
- The restart Out rule sets a publishing copy Out only once every proxy not Down dials its newest publishing sibling.
- A dependent starts only once its target's view lists the new copy In.
- When the run stops the old copy without its unlisting, no proxy the skip didn't see Down routes a copy the plan never saw.
- The run's wait gives up on silent proxies only once a proxy not Down dials the new copy.

Each `sometimes` is reached where its bound is on: a hostname removal and a hostname add each finish, a wait whose copies publish nothing finishes without reading, a hostname removal finishes from an entry that started without C0's row, a dependent of an unpublished Service starts, a read sent before a reader's floor arrives after it and doesn't count for it, the boot pass sets the old copy Out, a hostname removal finishes past a proxy it saw Down, a proxy the unlisting saw Down rejoins still dialing the stopped copy, the entry wait gives up on a silent proxy once another confirms, a fenced run skips the unlisting, and a fenced run that read the stray copy routed finishes through its unlisting.

## Run it

```
cd core && cargo test --release -p ployz-verify published_acks -- --nocapture --test-threads=1
```

The shipped checks each turn on one bound: proxy and entry restarts, reads that go unanswered, loads in doubt, a proxy reported Down, the fenced start, and the fenced start with a Down proxy or with loads in doubt. In release on codex-vm they explore from about 99k (silence) to 1.5M states (restarts), about 3 minutes together, and the mutations take about 6 more, most of it the restart and doubt mutations. The fenced start with both a Down proxy and loads in doubt explores 9.5M states in about 13 minutes, so it is not a test. Green means each keeps every property and reaches every `sometimes`, and each mutation test breaks its property:

- `a_wait_judges_its_copies_not_the_view`: waits, LastIn and the boot pass that decide whether to read by what the reader's view publishes, rather than by the copies they are about, let a hostname removal stop C0 from an entry that holds no row of it while P1's Caddy still dials it.
- `the_run_asks_a_refused_out_again`: a run that takes LastIn's first refusal gives up an unpublished Deploy's Out whose owner has not yet seen C1 In, though C1 serves.
- `a_dependency_gate_reads_the_targets_view`: a dependency gate that reads the entry's view instead of the dependent target's starts the dependent before P1's view lists C1.
- `a_restarted_proxy_answers_unknown`: a restarted daemon that answers it routes nothing lets the run stop C0 while that proxy's Caddy still dials it.
- `a_load_in_doubt_answers_both_configs`: a load in doubt that answers what it tried to load lets the run stop C0 while Caddy, which never took the load, still dials it.
- `a_reader_counts_only_reads_it_asked_for_since_its_floor`: a reader that counts any newest read takes an answer to another question, which leaves C0 out because it never asked about it, as C0 routed nowhere.
- `a_refused_out_waits_for_new_answers`: a run that sends an Out LastIn refused for its routes again while LastIn's answers are unchanged.
- `last_in_judges_only_reads_sent_after_the_out_was_asked`: LastIn that keeps the reads it had before the Out was asked, as a reader kept per copy would, lets the Out through on a read of P2 sent before the Out was asked.
- `a_down_proxy_is_never_a_confirmation`: an entry wait that counts every listed proxy it isn't waiting on as a confirmation, the Down one included, gives up on P2 while P2 doesn't dial C1 and P1 is Down.
- `a_fenced_skip_needs_every_routed_copy_known`: a fenced read that takes every routed copy as one the run brought in skips the unlisting while P2 still routes C2.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against the code the description names. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

Two copies and a stray, two proxies, one entry, one run. Each bound allows one event: one proxy daemon restart and one entry restart, one Down, and any number of unanswered reads or loads in doubt. A read stays one step in flight: the lane's relay, its bounds and its timers, the `REFRESH` and `POLL` spacing, wait tokens and the `RouteWatch` rounds are out of scope (`verify-route-watch` covers the rounds; `live_routes_tests.rs` covers the lane timing on the tokio clock). Also out of scope: incomplete Machine lists, health beyond running or stopped, more than one run, stop-first and Drain, the client's deadlines, the `STRAGGLER_WAIT` timer and gaps on any wait but the entry's, and an entry whose replica lacks a copy for that copy's whole life. Internal DNS isn't modelled: an Out on an internal-only Service waits on no proxy.
