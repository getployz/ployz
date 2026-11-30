# Ployz Relay

The Ployz-hosted [iroh relay](https://github.com/n0-computer/iroh/tree/main/iroh-relay) that
the management transport uses when a Machine sits behind NAT. It runs as one Compose service
behind Caddy at `https://relay.ployz.dev`, the compiled default relay URL in the core crate.
Access is open; the relay's per-client receive limit in `iroh-relay.toml` (16 MiB/s sustained,
64 MiB burst) is the abuse control. It is sized so deploy traffic across many Machines never
waits on it. Add an allowlist only if abuse appears.

The image is pinned to `n0computer/iroh-relay:v1.2.0`, matching the iroh 1.2 dependency of
the client and daemon crates. Bump both together.

## One-time setup

Create the dataset that backs the config volume:

```sh
ssh root@5.9.85.203 zfs create -o quota=10G data/ployz-relay
scp iroh-relay.toml root@5.9.85.203:/volumes/ployz-relay/iroh-relay.toml
```

Point `relay.ployz.dev` at the host. Caddy obtains the certificate on first request.

## Deploy

Deploy `compose.yaml` to the host with `uc deploy -f compose.yaml -y ployz-relay`. Its `x-caddy`
block routes `relay.ployz.dev` to port 80 through Caddy, which terminates TLS. The block sets
`stream_close_delay` so relay websockets survive the Caddy reload that every deploy or health
change in the cluster triggers; deploy from this file so that setting stays.

Config changes: copy `iroh-relay.toml` to `/volumes/ployz-relay/` again and redeploy with
`--recreate`, since the Compose spec itself is unchanged.

Relay traffic is end-to-end encrypted between endpoints; the relay never sees RPC payloads.
QUIC address discovery is off because it needs the relay to terminate TLS itself on a UDP
port Caddy cannot front; enable it with a `[tls]` section if hole punching becomes necessary.
