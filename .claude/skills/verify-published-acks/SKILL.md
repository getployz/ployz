---
name: verify-published-acks
description: Model-check which Services get a Route Ack (ployz_core::route_acked_services and is_route_acked, judged on each proxy's replicated view) and how every barrier judges whether it needs one (the Deploy's waits and gap check judging the copies they are about by their spec, the LastIn guard and the boot pass's restart Out rule judging their own copy, ReadRoutes and ReadRoutesBatch answering rows_only with each proxy's row), against two proxies and an entry with lagging replicas, a rolling Deploy that keeps, adds, removes or never has an Ingress Hostname, a proxy restart and the published-acks gate opening, with the Stateright model in core/crates/ployz-verify/src/published_acks.rs. Use when a change touches route_acked_services, is_route_acked or ResolvedServiceSpec::publishes_hostname in ployz-core, route_acks or publish_route_acks or the own-row read back in ployzd's ingress.rs, Ackers::must_ack or Ackers::listed in route_acks.rs, service_routes in machine_api/local.rs, routed or last_in in machine/local_machine/rotation.rs, candidates or pass in boot_pass.rs, Copy::publishes, Listed or the wait_* functions in ployz's deploy/cleanup.rs, gaps_still_routing or the group Outs in deploy/exec/publish.rs, or PUBLISHED_ACKS_CAPABILITY.
---

# Verify published acks

The model in `core/crates/ployz-verify/src/published_acks.rs` explores one Service with an old copy C0 on proxy P1 and a new copy C1 on proxy P2, read through the entry E, which runs no proxy. Each Machine reads its own replica, which takes any row's newest value, Container row or ack row, independently and at any time. Five start states fix whether C0 and C1 publish an Ingress Hostname (a rolling Deploy that keeps the hostname, adds it, removes it, or never has one); for a hostname removal, the entry may also start with neither C0's row nor any ack.

The run is publish.rs's start-first path: create C1, bring it In, wait at E for C1 listed, wait at C0's owner for C1 listed, send C0 Out (a LastIn refusal is asked again), wait at E for C0 listed nowhere, stop C0, remove its row. A wait is about some copies, and it reads proxy rows only when one of them publishes; otherwise it finishes without reading. The entry's listed wait is about C1, the owner's wait about C0 (what LastIn judges), and the unlisting about C0. A proxy pass routes with the real `proxy_routes`, loads Caddy with the routed copies that publish and run, and writes or deletes its ack row from what it remembers writing, as `publish_route_acks` does. One proxy restart forgets the route and what it wrote, then reads its own rows back; P1's restart also runs the boot pass once. The gate opens at any point.

The model calls `is_route_acked`, `serving_in_view`, `proxy_routes`, `carried_in_view` and `RoutesRead::unacked`. It re-states the watcher's publish, the waits, LastIn and the restart Out rule. LastIn and the restart Out rule need every proxy's ack when C0 publishes, and otherwise only that C1 serves.

The properties, in one sentence each:

- G2-public: when the run stops the old copy, no proxy's Caddy dials it on a public listener.
- G3-public: when the run treats a new publishing copy as routed, every proxy's Caddy dials it.
- Once replication settles and every proxy has passed, no wait of the run is left waiting, its Out included.
- The owner refuses the run's Out only when no other copy is In and serving.
- The restart Out rule sets a publishing copy Out only once every proxy dials its newest publishing sibling.
- Once replication settles with the gate open, no proxy keeps an ack row for a Service its view does not ack.

Each `sometimes` is reached: a hostname removal and a hostname add each finish, an unpublished Deploy finishes with no ack row in the store, a wait whose copies publish nothing finishes without reading, the boot pass sets the old copy Out, a restarted proxy deletes a row it wrote before restarting, and a hostname removal finishes from an entry that started with neither C0's row nor any ack.

## Run it

```
cd core && cargo test -p ployz-verify published_acks -- --nocapture
```

Green means the shipped design keeps every property and reaches every `sometimes`, and each mutation test breaks its property:

- `the_writer_judges_its_view`: a writer that acks only while its own route holds a publishing copy deletes its row while a hostname removal's Out copy is still in the entry's view, so `wait_none_listed` waits on it forever.
- `a_wait_judges_its_copies_not_the_view`: waits, LastIn and the restart rule that judge publication by what the reader's view lacks, answering for each proxy without a row with the copies serving there, let a hostname removal stop C0 from an entry that holds neither C0's row nor any ack while a proxy's Caddy still dials it.
- `the_reader_skips_unpublished_services`: a wait that reads rows for copies that publish nothing waits on rows no proxy writes.
- `the_run_asks_a_refused_out_again`: a run that takes LastIn's first refusal stops an unpublished Deploy whose owner has not yet seen C1 In, though C1 serves.
- `a_restarted_proxy_reads_its_rows_back`: a restarted proxy that remembers no row never deletes the ones it wrote before.

## Real bug or model error

A counterexample is a lead. Check each step of the printed story against the code the module doc names. A step the code can't take is a model error: fix the model and say so. If every step matches, it is a finding. Keep the property.

## Bounds and blind spots

Two copies, two proxies, one entry, one run, one restart; the check explores about 1.5M states in under ten minutes. Out of scope: Down Machines, incomplete rows, health beyond running or stopped, more than one run, and an entry whose replica lacks a copy for that copy's whole life. A read without `rows_only`, as an older CLI sends, still answers a Service no copy in the reader's view publishes for each proxy without a row by the copies serving there; that path is not modelled, and an older CLI reading through an entry that lags that far can still read an old publishing copy unrouted. Internal DNS isn't modelled: an Out on an internal-only Service waits on no proxy.
