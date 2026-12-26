# Why this copy exists

This is `netwatch` 0.19.3 as published on crates.io, from
[n0-computer/net-tools](https://github.com/n0-computer/net-tools) at
`0030e57fc70981895bb86212ff0f059cc41c8a4e`, under its MIT or Apache-2.0 licence, with one
change in `src/netmon/linux.rs`: the link-local address of a veth attached to a bridge
coming or going is not a network change.

Docker attaches each container to a bridge through a new veth, and the kernel gives that
veth an `fe80::` address. Published `netwatch` calls it a network change, so every
container restart made iroh reread every interface and rebind the daemon's UDP ports.

The copy also listens to the kernel's link messages, which say whether an interface is such
a port. It asks the kernel nothing. An address on an interface no message has called a port,
one reported before the interface became a port, and one left when it stops being a port all
count as changes. When the kernel drops messages, the copy opens a new socket and reports a
change once it listens.

It misses one case: an uplink that is itself a veth, as inside another container, gains or
loses a link-local address while attached to a bridge. An address reported before it joined
still counts.

Delete this directory and the `[patch.crates-io]` entry once a release iroh uses has the
change. If iroh moves to another `netwatch` version first, Cargo ignores the patch with only a
warning, and the CI step that runs this copy's test fails instead.

To see the change, compare with the published crate:

    diff -r vendor/netwatch ~/.cargo/registry/src/*/netwatch-0.19.3

To test it, from `core/`:

    cargo test --locked --manifest-path vendor/netwatch/Cargo.toml --target-dir target --lib netmon::linux
