---
name: verify-member-removal
description: Model-check how each Member records a removed Server and keeps it out (Forget's local denial and its delete, deletion evidence from removed_machines, the accept filter and the pin commit, a resent Register, gossip and crashes) with the Stateright model in core/crates/ployz-verify/src/member_removal.rs. Use when a change touches LocalMachine::forget or admit_removal in core/crates/ployzd-core/src/machine/local_machine/departure.rs, publish_assignment in core/crates/ployzd-core/src/machine/local_machine.rs, refuse_removed or joining_key in core/crates/ployzd-core/src/machine/local_machine/join_approval.rs, ReplicatedStore::machines, record_removed or registration_upsert in core/crates/ployzd-core/src/corrosion/store.rs, removed_machines in corrosion/store/crsql.rs, accepts_machine, removes_member or unlisted_members in core/crates/ployzd-core/src/machine/mod.rs, or remove_members and pin_machines in core/crates/ployzd-core/src/machine/store.rs.
covers:
  - core/crates/ployzd-core/src/corrosion/store.rs
  - core/crates/ployzd-core/src/corrosion/store/crsql.rs
  - core/crates/ployzd-core/src/machine/local_machine/departure.rs
  - core/crates/ployzd-core/src/machine/local_machine/join_approval.rs
  - core/crates/ployzd-core/src/machine/local_machine/register.rs
  - core/crates/ployzd-core/src/machine/mod.rs
  - core/crates/ployzd-core/src/machine/record_owner.rs
  - core/crates/ployzd-core/src/machine/store.rs
sync:
---

# Verify member removal

The model in `core/crates/ployz-verify/src/member_removal.rs` explores a Server S removed from three Members. Each Member has its own Corrosion replica of S's row and its own record, which survives a crash. M1 admits joins; M3 joined before S's row reached it. Forget, Cloud's Forget with no approval, gossip, each Member's observation (read, `record_removed`, filter, pin commit), a Register resent to M1 (its check, then its write), and a crash interleave freely, so gossip can land between the Register's check and its write. The model is a hand copy of the code; each `Action` names the function it copies.

The properties:

- **A Member that recorded S removed keeps it removed and never pins or accepts S again.**
- **No Member records S removed unless S was forgotten.** A row missing from a replica is not evidence.
- **No Member records S removed or deletes S's row unless a person approved S's removal.** Cloud's Forget with no approval is refused before the denial.
- **A Member that read deletion evidence records it before its observation filters.**
- **A replica that held S's row deleted never holds S's row again.**

## Run it

```
cd core && cargo nextest run -p ployz-verify -E 'test(member_removal)' --no-capture
```

About ten seconds. Green is seven passing tests:

- `a_removed_server_stays_out_on_every_member_that_recorded_it` checks every property and every `sometimes` on the code as it ships. A `sometimes` never reached fails it: the model lost that path, so a property passing beside it proves nothing.
- The other six each apply one `Mutation` and expect a property to fail, printing the path: the removed check dropped from filter and pin, the check made outside the pin commit, a Register that clears the denial, a Register write that inserts over a row its replica deleted after the check, removal recorded from absence, and a Forget served with no approval, as it was while Forget was an unsigned route. One going green means the guard no longer earns its keep, or the model lost the path that shows it.

## Read a counterexample

Each numbered row is one step in the code's words, then each Member's replica row (`Present(n)` or `Deleted(n)`, with cr-sqlite's causal length), whether it pins S, whether it holds S removed, and where its observation stands. Confirm every step against the function it names before calling it a bug. If a step does something the code cannot, fix the model and say so.

## Keep the model in step

When a change moves where the removed set is read or written, update the matching `Action` arm in the same PR, keep the properties as they are, and rerun. Out of scope: Servers other than S, the WireGuard peers an observation applies, Leave, and a Register at a Member other than M1.
