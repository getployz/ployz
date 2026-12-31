---
name: verify-caddy-load
description: Check the Caddy load, its restart file, DNS confirmation and live route answers on a Server. Use after changing Publisher, Serving, CaddyLoad, RouteEvidence, proxy_proof or confirmed.
covers:
  - core/crates/ployz-core/src/private_fs.rs: replace_file, replace_through, open_temporary, write_temporary, sync_directory
  - core/crates/ployz-decide/src/caddy_load.rs: CaddyLoad, PassOutcome, RouteEvidence, CaddyFile, Probe, Applied, Through, CaddyLoad::skip, CaddyLoad::after, CaddyLoad::claim, RouteEvidence::settled, RouteEvidence::widened, RouteEvidence::answer
  - core/crates/ployz-decide/src/caddy_load/serving.rs: ProxyProof, ProxySeen, proxy_proof, confirmed
  - core/crates/ployz-model/src/domain/ingress.rs: joined_caddy_command, caddy_ingress_admin, caddy_service_spec, caddy_container, caddy_volume_graph, ingress_certs_dir
  - core/crates/ployzd-core/src/certificates/service.rs: prune_unserved
  - core/crates/ployzd-core/src/dns/forward.rs: served_at
  - core/crates/ployzd-core/src/dns/process.rs: Follower::new, Follower::check
  - core/crates/ployzd-core/src/dns/projection.rs: Answers::install, Answers::served
  - core/crates/ployzd-core/src/dns/publication.rs: Binding::of, Sources::of, Sources::waiting, Table::of, Publication::admission, PublicationFile::write, PublicationFile::read
  - core/crates/ployzd-core/src/dns/service.rs: DnsService::publish, DnsService::publish_table, DnsService::confirmed, DnsService::converge, DnsService::floor, Publish
  - core/crates/ployzd-core/src/docker/mod.rs: runs_ingress_proxy
  - core/crates/ployzd-core/src/ingress.rs: Caddy::of, CaddyInput::serves_as, CaddyInput::files, Publisher, Publisher::apply, Publisher::recheck, Publisher::save, Publisher::restart_matches, Publisher::widen, PublishedRoutes, through_admin, through_file, name_files, settle
  - core/crates/ployzd-core/src/ingress/caddy.rs: Admin, Admin::load, Admin::marker, Admin::marker_after, Admin::listening, write_config, Marker::fresh
  - core/crates/ployzd-core/src/serving.rs: Serving, Serving::run, Serving::apply
  - core/crates/ployzd-volplugin/src/filesystem.rs: atomic_write, set_ployz_group
sync: bb9a2f35c20eb6237dc8833356ffedf2853ef2be
---

# Verify a serving change

Run both [Stateright checks](../../../core/crates/ployz-verify/src/caddy_load.rs) from the repository root

```sh
cd core
cargo test --locked -p ployz-verify --lib -- caddy_load:: --nocapture --test-threads=1
```

The check at the `sync` commit has 21 tests for the HTTP load and eight for the joint answer.
The guard tests pass when Stateright finds the intended failure in a deliberately broken variant.
Read the shortest trace to check which decision failed. The state counts below identify
the bounds of this run. They can change when a model changes.

## Can Caddy still dial a copy?

Compare [Publisher](../../../core/crates/ployzd-core/src/ingress.rs) and
[the admin client](../../../core/crates/ployzd-core/src/ingress/caddy.rs) with the
load model. Both use the [production decisions](../../../core/crates/ployz-decide/src/caddy_load.rs)
for skipping, recording, widening and settling. The model supplies the I/O outcomes.

- Check `through_admin` against the request order. Read the current marker, widen the set
  of possible routes before the load, post with the current ETag in `If-Match`, save the
  restart file after acceptance and read the marker back. A load whose reply got lost can
  still land. This includes a load sent to a configuration that had no marker.
- Compare `through_file` with a pass where no admin answers. A written file can seed a
  start. It gives no evidence that a running proxy has stopped dialing an old address.
- An In answer must hold for the live config, any pending load that could land, and the
  restart file. An omitted copy must be absent in all three. Check the first step where
  the claim and that set disagree. Reproduce the ordering against the admin or the files
  before deciding whether the trace is possible.

The certificate service prunes only pinned files outside `PublishedRoutes.certificate_files`.
`FILES_NAMED` checks that the reported files name `c` whenever the live config, a pending load
or the restart file pins it. `Publisher::apply` calls `name_files` with the pins it is handed
before any load or write. `settle` sets the files exactly after a skip through the admin or a
confirmed load. The retired pass's empty `settle` and `recheck` clearing the files are outside
the model, which keeps the role on and has no recheck. `a_pass_names_its_pinned_files_before_it_loads`
moves the naming to the record and expects the property to fail.

This model has two projections, one replacement of the local Caddy, at most one lost load
in flight and one restart or start mid-apply. The combined coverage check explored 229,210
states. Its certificate probe and quarantine branches are retained for the certificate work.
The current HTTP publisher emits `Probe::Unchanged`. Those extra branches supply no evidence
of live certificate issuance, replacement or revocation.

## Can a proxy answer now?

Compare [Serving::run](../../../core/crates/ployzd-core/src/serving.rs), `Publisher::recheck`
and [DNS](../../../core/crates/ployzd-core/src/dns/service.rs) with
[serving_bound](../../../core/crates/ployz-verify/src/caddy_load/serving_bound.rs).
The model calls [proxy_proof and confirmed](../../../core/crates/ployz-decide/src/caddy_load/serving.rs).
For each answer, check the following on the same pass.

1. The DNS helper serves the expected installation and generation. A reply from an earlier
   request cannot count. Check that the input watches remained current throughout the read.
2. With ingress enabled, one local proxy must report the matching live marker.
   Production also compares the restart file. The load model covers that file on this path.
3. With ingress disabled, require the disabled restart file and either its live marker or
   fresh confirmation that Docker has no running Caddy and no admin is listening.
   An absent role, a stopped proxy on an enabled Server or a failed Docker read cannot
   waive an acknowledgement. A retired proxy can answer for the DNS copies it still serves.

The joint check explored 1,907,270 states with two publications, retirement and re-enablement,
a late DNS reply, a late file write, restarts and removal. After a daemon restart, while the kept
publication holds the floor, a pass can wait for an owner (`Publish::WaitingForOwner`): it
publishes, loads and answers nothing. Its six broken guards cover stale
inputs, stale replies, an unchecked helper, trusting the role alone, missing file confirmation
and treating an uncertain inventory as empty. Keep the eight reachability checks possible
even under the broken variants. They demonstrate witnesses, not progress under every schedule.

The model assumes a successful publication and a stable interval between the last check and
its answer. A crash or replacement after that check requires another read. Test the actual
systemd listener handoff, Caddy file, admin socket and restart sequence on disposable Servers.
For a changed private path, run `service_path::`. For what a Deploy can remove after a proxy
answers, run `published_acks::` and `route_watch::`.

## Keep the checks in sync

For each change since the reference commit, trace the real reads and writes in order.
Update the corresponding actions and transitions. Keep every observed bad schedule as a
guard, remove one decision at a time and verify the shortest trace reaches that schedule.
Keep `every_sometimes_needs_what_it_names` sensitive to newly added outcomes. Move the
reference commit after checking the new traces, including what the model still assumes.
