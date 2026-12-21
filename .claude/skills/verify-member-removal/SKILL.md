---
name: verify-member-removal
description: Model-check how a Member keeps a removed Server C out (an approved Forget, a denial a surviving publisher returns on a prompted or periodic pull, a disconnect, a resent Register, a WireGuard peer plan, a grant in flight and a restart), and how a withdrawal stops a Volume pull from a removed source, with the Stateright models in core/crates/ployz-verify/src/member_removal.rs. Use when a change touches removes_member, permits_grant, standings or import in core/crates/ployz-decide/src/member_removal.rs, receive_facts, review or contact in ployzd-core's machine/local_machine/directory.rs, visit::pull or Embedded::refresh in machine/waypost, rebuild_latest in network/linux/wireguard.rs, volume_source_disconnect in core/crates/ployzd-core/src/machine/record_watch.rs, or Stop::watch_source in core/crates/ployzd-volplugin/src/volume_plugin/transfer.rs.
covers:
  - core/crates/ployz-authority/src/authority/removal.rs: verify
  - core/crates/ployz-core/src/rpc/machine.rs: ForgetRequest, RemovedMember
  - core/crates/ployz-decide/src/member_removal.rs: import, merge, permits_grant, removes_member, standings
  - core/crates/ployzd-api/src/machine_api/mesh.rs: MeshIo::incoming
  - core/crates/ployzd-core/src/machine/local_machine/departure.rs: LocalMachine::forget, admit_removal
  - core/crates/ployzd-core/src/machine/local_machine/directory.rs: receive_facts, LocalMachineRecord::review, LocalMachineRecord::contact, resume_membership
  - core/crates/ployzd-core/src/machine/local_machine/join_approval.rs: refuse_removed
  - core/crates/ployzd-core/src/machine/local_machine/mirror.rs: admission
  - core/crates/ployzd-core/src/machine/local_machine/register.rs: LocalMachine::register
  - core/crates/ployzd-core/src/machine/local_machine/turns.rs: finish_members
  - core/crates/ployzd-core/src/machine/mod.rs: accepts_machine, removes_member
  - core/crates/ployzd-core/src/machine/record_owner.rs: RecordOwner::peer_disconnect, mesh_member_at
  - core/crates/ployzd-core/src/machine/record_watch.rs: LocalMachineStore::volume_source_disconnect, load_membership
  - core/crates/ployzd-core/src/machine/store.rs: remove_members, hold_removed_grants
  - core/crates/ployzd-core/src/machine/waypost.rs: PeerUpdates::notice, Embedded::refresh, Embedded::follow
  - core/crates/ployzd-core/src/machine/waypost/directory.rs: Withdrawal::verified, Withdrawal::confirmed_by
  - core/crates/ployzd-core/src/machine/waypost/visit.rs: pull, Server::serve
  - core/crates/ployzd-core/src/network/linux.rs: NetworkPlane::start
  - core/crates/ployzd-core/src/network/linux/wireguard.rs: NetworkPlane::rebuild_latest, assigned_peers, poll_endpoints, apply_choice
  - core/crates/ployzd-core/src/owners/refresh.rs
  - core/crates/ployzd-volplugin/src/volume_plugin/mirror.rs: VolumeStorage::pull_stream
  - core/crates/ployzd-volplugin/src/volume_plugin/transfer.rs: Stop::watch_source, open_stream, receive_opened
  - core/crates/ployzd/src/main.rs
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify member removal

`core/crates/ployz-verify/src/member_removal.rs` holds two models. The module comment of each says what it abstracts and what it assumes.

**Removal.** One receiver, one live stream to C and one surviving publisher B, after A stopped once B committed C's denial. Forget, an unsigned Forget, a missing fact, a pull B or an impostor prompts, a publisher change, a disconnect, a snapshot read and apply, a stale profile, a peer plan and its apply, a grant read and publish, a Register and a restart interleave freely. The properties:

- **Only an approved Forget or a current authenticated publisher can remove.**
- **A committed denial survives and keeps C out of pins, streams and enrollment.**
- **No WireGuard application installs C after a committed denial.**
- **Applying B's full snapshot repairs a missed denial.**

**Pull (`volume_source`).** A Volume pull stalled in its stream or its receive child, while the source Server's membership is withdrawn. A withdrawal stops the pull, an unrelated edit leaves it running, and the pull reports idle only after its child is reaped.

## Run it

```
cd core && cargo nextest run -p ployz-verify -E 'test(member_removal)' --no-capture
```

Green is four passing tests:

- `removal_survives_delayed_work_and_restart` and `withdrawal_stops_a_stalled_pull` check every property and every `sometimes` on the code as it ships, then follow one named path to its end. A `sometimes` never reached fails them: the model lost that path, so a property passing beside it proves nothing.
- `broken_guards_have_counterexamples` and `broken_source_watches_have_counterexamples` each apply one `Fault` per row and expect the named property to fail. One going green means the guard no longer earns its keep, or the model lost the path that shows it.

## Not covered

Watch latency: no property bounds how long C stays connected, or keeps endpoint writes, after the commit. C's peer left in the kernel after a crash until `NetworkPlane::start` reapplies. The two-file commit (members.json, then machine.json) taken as one. `import`'s stale-revision refusal (in `assignment::publication`). Disputes, resolution visits, warned rivals and isolation (partly in `assignment::contested`). C's own side (`Visit::Refusal`, Leave, reset). A joiner taking removals from its admitting Machine (`apply_join_restrictions`).

## Read a counterexample

The story is the actions in order, joined by `->`. Confirm every step against the code it stands for before calling it a bug. If a step does something the code cannot, fix the model and say so.

## Keep the model in step

When a change moves where a denial is checked, committed or applied, where a watcher drops C's connections, or where a pull watches its source, update the matching `Action` arm in the same PR, keep the properties as they are, and rerun.
