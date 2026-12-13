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
