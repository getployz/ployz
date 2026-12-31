# Why this copy exists

This is `netwatch` 0.19.3 as published on crates.io, from
[n0-computer/net-tools](https://github.com/n0-computer/net-tools) at
`0030e57fc70981895bb86212ff0f059cc41c8a4e`, under its MIT or Apache-2.0 licence, with two Linux changes.

## Bridge churn

In `src/netmon/linux.rs` the link-local address of a veth attached to a bridge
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

## Direct peer traffic

iroh exchanges interface addresses for QUIC hole punching, including bridge
addresses private to another Server. Filtering the initial dial hints misses
addresses learned over the relay. In `src/udp.rs` all direct QUIC sends check
the Linux route for private, shared and link-local destinations. Only an
explicit route permits the packet. A default route or a failed lookup acts
like packet loss on that path, leaving public paths and the relay available.

The lookup uses RTM_GETROUTE with FIB_MATCH and the UDP flow addresses and
ports. It runs per send so a deleted VPN route cannot stay cached. A route
can still change between lookup and send. A VPN providing only a default
route needs a more specific route for direct private connectivity. A guest
cannot tell where its gateway forwards an explicit route.

## Updating

Delete this directory and the `[patch.crates-io]` entry once a release iroh uses covers both
changes. If iroh moves to another `netwatch` version first, Cargo ignores the patch with only a
warning, and CI fails when it detects the unused patch.

To see the changes, compare with the published crate:

    diff -r vendor/netwatch ~/.cargo/registry/src/*/netwatch-0.19.3

To test it, from `core/`:

    cargo test --locked --manifest-path vendor/netwatch/Cargo.toml --target-dir target --lib netmon::linux
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="sudo -n" cargo test --locked --manifest-path vendor/netwatch/Cargo.toml --target-dir target --lib private_probes -- --ignored
