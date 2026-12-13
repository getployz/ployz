# Supervised Ployz 1.0 lab

Use disposable data only. This branch builds a **fixed-roster pilot**.
It uses the same binary for the command daemon and a separately supervised
DNS process. Only the latter runs the Waypost router. Run `prepare` before
any Cargo command in this checkout. Other branches build the 0.x daemon
without this lab.

From `core/`, stage the local Waypost revision and run the visitor tests.

```sh
experiments/mesh/prepare "$HOME/waypost"
cargo test --manifest-path experiments/mesh/Cargo.toml --locked --test access
```

The CLI, SDK and daemon use the same Waypost library to sign and verify
the original 96-byte connection proof. The library adds no SQLite or owner
replication dependency to the connector. Ployz still authorizes each call
and drains the response when a Device removes itself.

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
from preparation. The copy-only rehearsal simulates that freeze. The live
fixture below gates activation on the actual test Machines. Neither can
recover a lost operator journal. Reconcile any disagreement under supervision
before deciding.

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
The converted DNS process reads the catalog while the daemon is stopped.

`replication::serve` is the adapter for an independent DNS process on a
converted Machine. It binds a separate mesh key to UDP port 7570 on each
Machine's WireGuard address. An approved peer receives that owner's changed
entries. Each receiver remembers one sequence number per peer. When that
number advances it reads the peer's current entries from Waypost, checks
the digest and revision, then replaces the owner's rows in one transaction.
Missing entries keep the last complete projection until the rest arrive. Losing
contact ages out the path sample. It cannot delete a Machine, a signed-service
protection or a retained declaration.

Preparing a Machine checks the encoded size of every inventory entry against
Waypost's 4 MiB limit, including its framing. A larger inventory item blocks
the switch before the decision. Later writes check the same limit inside
their transaction. An oversized item rolls back with its batch, leaving
the last accepted view available and the next valid update free to proceed.

The live catalog starts with identical declarations on every participant.
Later changes carry a writer and a logical counter. Each recipient keeps and
republishes the winning value or deletion. Signed names can only be added.
Session witnesses retain the earliest admission. The daemon still checks
signatures and clocks. The approved Machine group is trusted with the same
replicated certificate material as before. No CLI visitor subscribes to this
topic. Never give these peer keys to a reader or to Cloud.

One SQLite file holds the live catalog and Waypost's version counters.
Waypost commits the publication receipt and changed entries in the same
transaction. A restart can publish the latest view even after a failed
attempt. A failed transaction leaves no pending batch to replay. DNS,
ingress and runtime watchers follow committed owner revisions, so a
partial delivery cannot expose half an inventory.

The experiment fixes the group at migration. It refuses to reorder membership,
change identity or replace a missing provisioned catalog. A mismatch between
the receipt and the stored publication stops replication. Restoring the
entire file can rewind both counters together. Stop replication, reconcile
against the other Machines and use a new mesh identity under supervision in
that case. The experiment has no automatic recovery for a complete restore,
membership change or recovery key rotation.

Check the model and the real SQLite transactions from `core/`.

```sh
cargo test --manifest-path experiments/mesh/Cargo.toml --locked --lib --test cutover --test cutover_model -- --nocapture
```

The publication model reorders owner changes, disconnects, withdraws a copy,
and restarts with a partial view. Its controls disable the hash, forget the last
version or drop a protection on disconnection. Tests also reopen old catalogs,
redeliver withdrawals, race two declarations and resume after process death.
The restart model interleaves four edits with a partial restore of the catalog
or the Waypost tables. Splitting the transaction or checking only the counters
allows the same sequence to name different data.

## Live Incus switch

Use a fresh, disposable checkout fixture. Start it with the original 0.x
build before switching the checkout to this branch. `run` is the absolute
manifest path printed by the project tool. Keep that file and the private
operator directory beside it on the supervisor's machine. Run from `core/`.

```sh
run=$(scripts/verify-cluster up --provider incus --machines 2 --daemon checkout)
test_cli() { scripts/verify-cluster cli "$run" -- --why "Exercise the disposable upgrade fixture" "$@"; }
test_cli project new lab
test_cli service add web --image nginx:1.29-alpine --project lab
test_cli set web.replicas=2 --project lab
test_cli domain add web mesh.ployz.test --port 80 --project lab
test_cli deploy --yes --project lab
```

A four-Machine fixture uses project `recover` with three web replicas. Leave
the hostname as shown. The probe goes directly to the tunnel origin socket
on each guest. This tests the real Caddy and nginx responses and the cluster's
private DNS. It does not involve public certificates or a hosted tunnel.

Build the pilot with the matching Waypost revision. The original CLI keeps
its own binary and test context inside the fixture.

```sh
experiments/mesh/prepare "$HOME/waypost"
cargo build --locked --manifest-path experiments/mesh/Cargo.toml
cargo build --locked -p ployzd
rehearse() { python3 -Bu experiments/mesh/verify_cutover.py "$run" "$@"; }
rehearse stage   --attempt 1
rehearse prepare --attempt 1
rehearse abort   --attempt 1
rehearse resume  --attempt 1
rehearse switch  --attempt 2 --stop-after 1
rehearse resume  --attempt 2
rehearse check   --attempt 2
rehearse restart --attempt 2
```

Use a quiet fixture. Finish deployments and transfers before preparing.
Staging pins a copy of the supervisor beside the private decision journal.
Each guest keeps its own verified candidate. Rebuilding the checkout leaves
both available for cancellation and recovery. Keep the whole directory.
The supervisor gates socket activation and the old daemon through systemd,
stops Corrosion with restart disabled and checks the frozen files again
before every activation. The first attempt proves cancellation, including
retry. The second stops immediately after installing the first participant.
Once the commit is durable, use `resume`. Reverting that decision could let
the old authority and the new authority diverge. Keep the legacy database
and original binary through the rehearsal. Use `rehearse check` to check the
active digest. The restart check repeats the simultaneous DNS and mesh
restart on every participant under continuous DNS and HTTP probes. A failed
probe prevents a new switch. Cancellation and recovery continue and report
the gap in measurements afterward. A new `verify-cluster update` would
install a different daemon.

This experiment requires a pinned group of existing servers. It refuses to
change membership, version or sealing keys. A Machine can still accept a
signed backup destination. It shares the approved record with the fixed
group. Each holder keeps its own generation floor. Removing a signer does
not revoke an already accepted destination. The staged
daemon checks every Machine's local record against its own read-only copy
before it signs. Finish any enrollment or reset, settle the same trusted
roster everywhere and complete any outstanding key distribution first.
Each Machine checks its management identity, the founder's network when
present and its local Sealing Key. The key stays on that Machine. The local
verification operator controls the guests out of band. The pilot has no
customer installer, rollback of the live database, automated recovery of the
operator identity, or enrollment path for a new server. Run
`scripts/verify-cluster down "$run"` when the disposable fixture is finished.
