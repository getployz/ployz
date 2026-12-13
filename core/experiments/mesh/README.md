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
Raw container records, volume observations, historical ingress routes and CRDT
metadata stay in the recovery database. Runtime observations can be rebuilt.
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
