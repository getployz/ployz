---
name: verify-sealing-recovery
description: Model-check what a Machine's Sealing Key recovery commits to sealing.key, its record and its floors (Recover from a backup or a hand-off, Install from a Member with its floors, removals and second sender check), against two callers racing and replaying, the sender removed between steps, the key file lost, torn or planted with another key, and ployzd restarting, with the Stateright model in core/crates/ployz-verify/src/sealing_recovery.rs. Use when a change touches keep in core/crates/ployz-decide/src/sealing_recovery.rs, recover_admitted, recover_with_copy_admitted, awaited_key, keep_recovered or restore in core/crates/ployzd-core/src/machine/local_machine/sealing_recovery.rs, install_admitted, assigned or take_removals in local_machine/sealing.rs, ConsumptionLog::install_floors, or LocalMachineStore::set_sealing_key.
covers:
  - core/crates/ployz-decide/src/sealing_recovery.rs: keep, Keep, KeyFile, Conflict
  - core/crates/ployzd-core/src/machine/local_machine/sealing_recovery.rs: recover_admitted, recover_with_copy_admitted, awaited_key, keep_recovered, restore
  - core/crates/ployzd-core/src/machine/local_machine/sealing.rs: install_admitted, assigned, take_removals
  - core/crates/ployzd-core/src/machine/local_machine/consumption.rs: install_floors
  - core/crates/ployzd-core/src/machine/store.rs: set_sealing_key
  - core/crates/ployz-core/src/recovery_copy.rs: open_hand_off
sync: 5c0d402a7d42ab13f09f61509bcd3ae641aff85c
---

# Verify Sealing Key recovery

The model in `core/crates/ployz-verify/src/sealing_recovery.rs` drives one Machine through recoveries and calls the shipped decision, `ployz_decide::sealing_recovery::keep`, for every write; the steps around it are copied by hand, each named in the module doc. The record names the Cluster key the Machine enrolled under, or none. Two callers each start up to two recoveries, so a replay and a race of two different requests are both explored. A Recover (backup or hand-off) reads the file, asks `keep`, then writes. An Install opens the sender's key, asks `keep`, then installs floors, takes removals, checks the sender again and writes, each a separate step. The `Work::Whole` and `Work::Keys` claims that serialize these in production are left out, so every result holds without them.

Around them: the sender's assignment removed between any two steps, the key file deleted or torn, and one restart that drops every request in flight and may come back with another key planted in `sealing.key`.

The properties and the harm when each breaks:

- **only the Cluster's key is ever written**: otherwise the Machine seals and opens with a key no other Member holds.
- **a key file holding another key is never overwritten**: otherwise a key from another Cluster or an operator's file is destroyed.
- **a key Install wrote stands with the floors and removals sealed beside it**: otherwise a restart leaves the key without the floors, and old consumed approvals or removed Members count again.
- **no Install keeps a key from a sender removed before its last check**: otherwise a removed Member still hands out the key.
- **the record's Cluster key never changes**: otherwise a recovery rebinds the Machine to another Cluster.

Twelve witnesses show each branch is reached: recovery from a backup and from a hand-off, an Install, a torn file replaced, a replay finding the key held, a race, each `Conflict` refusal, a sender removed before and after the last check, and a retry finishing an Install cut off after its floors.

## Run it

```
cd core && cargo nextest run -p ployz-verify --all-features -E 'test(/^sealing_recovery::/)' --no-capture
```

Six tests, under two seconds each. Green means all six pass:

- `recovery_keeps_only_the_clusters_key_and_floors_land_first` checks every property and witness from all eight starts (record with or without the Cluster key, times four key files) and prints the state count.
- `a_record_with_no_cluster_key_recovers_nothing` shows no path recovers or installs without a Cluster key in the record.
- Four tests change one thing (`Broken`) and print the shortest run that breaks a property:
  - `TrustOpened`: `keep` is asked about the opened key as if it were the Cluster's, and another key is written.
  - `IgnoreFile`: `keep` is told the file is absent, and a file holding another key is overwritten.
  - `KeyBeforeFloors`: Install writes the key before its floors, and a restart leaves it standing without them (`breaks_where` demands a `Restart` on the path).
  - `NoRecheck`: Install skips its second `assigned`, and keeps a key from a sender removed in between.

## Read a counterexample

The story prints the record's Cluster key, the file, the floors and removals, whether the sender is current and each caller's flight, then each action. `Recover`, `RecoverWrite`, `InstallOpen` and `InstallNext` step a caller; `RemoveSender`, `Lose`, `Tear` and `Restart` are the world. Check each step against the function the header names. A step the code can't take is a model error; fix the model and say so. Never weaken a property to turn a run green.

## Keep the model in step

- A change to `keep` needs nothing here: the model calls it. Rerun.
- A new step between Install's open and its write, or a step reordered: change `order` and `install_next`, and give the old order a `Broken` variant.
- A new input to `keep`: give the state a fact that varies it and a `Broken` variant that drops it.
- Change a property only when the promise changed, and say why in the PR.

## Bounds and blind spots

Bounds: two callers with two starts each, one restart, one loss and one tear of the file, one removal of the sender, and two keys (the Cluster's and one other).

Left out: the crypto of a backup, a hand-off and a sealed Install (a wrong code or blob refuses before any state changes); the Operator, Cloud-routed and passkey checks before a request is admitted; Share and `wrap_recovery_copy` on the sending Member; and another program writing `sealing.key` while a recovery runs.
