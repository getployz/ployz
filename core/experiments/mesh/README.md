# Supervised Ployz 1.0 lab

Run this experiment on disposable data only. It has a separate Cargo workspace.
The production daemon has no dependency on this experiment.

From `core/`, stage the local Waypost revision and run the visitor tests.

```sh
experiments/mesh/prepare "$HOME/waypost"
cargo test --manifest-path experiments/mesh/Cargo.toml --locked --test access
```

The test enrolls a founder, trusts a test passkey, approves a device through
the Ployz verifier and opens a Waypost read with a Ployz client proof. It
withdraws the device during the read. A second case stages a Cloud key,
checks negotiation, activates it and clears it. The watch reads the
Machine record directly. No second access list exists.

The software authenticator signs a disposable test prompt. This exercises
the verifier, record owner and network protocol. It does not test a browser
or a physical key.

## A supervised switch on copies

First build the binary, then exercise the journal in separate processes and in
a two-Machine Stateright model. From `core/`, run

```sh
cargo build --locked --manifest-path experiments/mesh/Cargo.toml
cargo test --locked --manifest-path experiments/mesh/Cargo.toml --test cutover --test cutover_model
python3 experiments/mesh/verify.py "$VERIFY_CLUSTER_MANIFEST"
```

The Python driver accepts only a disposable two-Machine Incus run from
`scripts/verify-cluster`. It makes a SQLite backup on each Machine and works on
the backup. It never writes to the original database. The test keeps temporary
data inside the disposable VMs until the verify run is torn down.

The operator and each Machine generate separate keys. The supervised local
channel pins the operator public key, the roster, and one fresh mesh key per
Machine. No existing Machine key leaves its owner. The import keeps the local
cluster rows, certificate bodies, Machine declarations and withdrawals. It
derives a service address list with Ployz's serving and signed-name predicates.
Each participant builds and validates the catalog before signing. It imports
redacted container rows and volume observations. A listed volume with the
0.x empty-object marker remains incomplete. Any other unreadable volume
blocks preparation while the operator can still abort. Historical ingress
routes and CRDT bookkeeping stay in the recovery database.
The existing Machine record, local databases, keys and datasets stay in place.

Each Machine signs after the copy is durable. The receipt binds the prepared
bytes to the original file, local authority digest and plan. The operator
requires an exact signed set with matching shared facts and withdrawals.
The operator writes one commit or abort decision. An accepted commit allows
only forward recovery. Repeating installation checks the same content and
survives a lost reply. The original DB remains available after either outcome.

The model assumes an exclusive customer journal and a durable write freeze
from preparation. The rehearsal simulates that freeze with private snapshots.
It does not fence live 0.x writers, revoke old binaries, import an actual
customer, or handle restoring a lost journal. A real switch needs an enforced
freeze through reboot, supervised reconciliation of any disagreement and a
recovery procedure if an identity or the decision journal is lost. No
production process opens the lab database.

## Shadow DNS

Use a verify-server lab with a project named `lab`, environment `production`
and an nginx service named `web` with a replica on each Machine. With the
lab CLI, use `project new lab`, `service add web --image nginx:1.29-alpine`,
`set web.replicas=2` and `deploy --yes`. The rehearsal starts two shadow
processes, compares fully qualified A answers with the live container
resolver, stops one daemon, checks HTTP directly to each workload and
partitions the VMs. It kills the receiving mesh process while isolated,
reconnects, restarts the sender after withdrawal and restores the observation.
Finally it restarts the daemon and stops both shadow processes.

Waypost binds one endpoint per fresh identity. The lab publishes the
container ID, namespace, service, address and signed admission flag. It
keeps observed name protections locally and republishes them. No
observation grants trust. Each change wakes a rebuild of a small answer
table. A local SIGHUP reads a new observation file. An incomplete listing
retains a listed key, and a complete omission withdraws it.

This experiment serves only on `127.0.0.1:15153`. It demonstrates replication,
local persistence and the ownership boundary. It has no production DNS
listener, caller-relative names, route carry, reachability filter, Caddy
configuration writer, certificate channel or live Docker publisher. The
withdrawal stimulus uses an observation copy so it never removes a workload.
A missing initialized store needs supervised recovery. An older copy of
the same store with reused sequence numbers requires separate detection.

## Can each writer refresh its own mirrors?

Run this read-only check on a frozen verify-server project before testing
the removal of the Cloud refresh job.

```sh
python3 -B experiments/mesh/check_mirrors.py "$VERIFY_CLUSTER_MANIFEST"
python3 -B -m unittest discover -s experiments/mesh -p 'test_mirrors.py'
```

It compares the live roster with the lab manifest and reads metadata from
every guest. A mirror needs a read-only slot, the original request mark,
a distinct writer at its recorded WireGuard address and a matching hold on
that writer. The hold names the target Machine and the slot's ZFS GUID.
Several held snapshots may describe the same slot. An old copy after a
move has a different role and does not count as a mirror.

A mismatch needs supervised investigation. The check never creates a
slot, adopts an unmanaged copy or changes any data. It assumes every pool
is imported and the topology stays frozen during the scan. Verify the last
successful point and confirm a fresh pull independently before retiring a
scheduler. This check cannot prove the contents agree.

## Catalog for a fixed group of Machines

The same rehearsal also calls `provision` twice on each copy. It imports the
frozen inventory into a separate live SQLite catalog. Repeating the operation
checks the binding to the operator decision. It cannot replace later writes.
Only the shadow DNS code above runs a network service on this branch.

`replication::serve` is the adapter for an independent DNS process on a
converted Machine. It binds a separate mesh key to UDP port 7570 on each
Machine's WireGuard address. An approved peer receives that owner's changed
entries. The receiver waits for a complete inventory by checking its digest
and revision, then replaces one owner's rows in a single transaction. Losing
contact ages out the path sample. It cannot delete a Machine, a signed-service
protection or a retained declaration.

The live catalog starts with identical declarations on every participant.
Later changes carry a writer and a logical counter. Each recipient keeps and
republishes the winning value or deletion. Signed names can only be added.
Session witnesses retain the earliest admission. The daemon still checks
signatures and clocks. The approved Machine group is trusted with the same
replicated certificate material as before. No CLI visitor subscribes to this
topic. Never give these peer keys to a reader or to Cloud.

The experiment fixes the group at migration. It refuses to reorder membership,
change identity, or replace a missing provisioned catalog. It detects a
mismatch between the last advertised summary and the replica store, even
after further local edits. Before advertising, the publisher durably reserves
the exact bytes. After a crash it repeats that batch before sending new edits.
A mismatched store stops replication. Restoring both stores together can rewind
both counters. In that case stop replication, reconcile
against the other Machines and use a new mesh identity under supervision.
There is no automatic recovery for such a restore, change of membership,
or rotation of recovery keys in this experiment.

Check the model and the real SQLite transactions from `core/`.

```sh
cargo test --manifest-path experiments/mesh/Cargo.toml --locked --lib --test cutover --test cutover_model -- --nocapture
```

The publication model reorders owner changes, disconnects, withdraws a copy,
and restarts with a partial view. Its controls disable the hash, forget the last
version or drop a protection on disconnection. Tests also reopen old catalogs,
redeliver withdrawals, race two declarations and resume after process death.
The restart model interleaves four edits with one rollback of either store.
It checks that a sequence never names different data. Rebuilding an interrupted
batch from current rows or checking only the counters breaks that property.
