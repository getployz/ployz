# Ployz Relay

The Ployz-hosted [iroh relay](https://github.com/n0-computer/iroh/tree/main/iroh-relay) that
the management transport uses when a Machine sits behind NAT. It serves
`https://relay.ployz.dev`, the compiled default relay URL in the core crate, from its own host
and terminates TLS itself. Access is open; the relay's per-client receive limit in
`iroh-relay.toml` (16 MiB/s sustained, 64 MiB burst) is the abuse control. It is sized so deploy
traffic across many Machines never waits on it. Add an allowlist only if abuse appears.

The binary is pinned to iroh-relay v1.2.0 (the release's x86_64 musl build, checked against its
sha256 in `setup.sh`), matching the iroh 1.2 dependency of the client and daemon crates. Bump
both together.

## Host

| | |
|---|---|
| Server | `ployz-relay-1`, Hetzner Cloud project `ployz`, type CX23 (2 vCPU, 4 GB), location fsn1, Ubuntu 24.04 |
| DNS | `relay.ployz.dev` A and AAAA in Cloudflare, DNS-only (never proxied: the relay needs raw TCP and UDP), TTL 60 |
| Service | `iroh-relay.service` under systemd, as the `iroh-relay` system user with only `CAP_NET_BIND_SERVICE` |
| Files | `/usr/local/bin/iroh-relay`, `/etc/iroh-relay/iroh-relay.toml`, certificate cache in `/var/lib/iroh-relay/acme` |

The relay runs as the release binary under systemd rather than the Docker image: the host then
needs no container runtime, host networking is the default, and systemd already gives restart,
logs (`journalctl -u iroh-relay`) and sandboxing.

### Ports and firewall

The Hetzner Cloud firewall `ployz-relay` is attached to the server and admits only:

| Port | From | Purpose |
|---|---|---|
| TCP 80 | anywhere | captive-portal probe (`/generate_204`) |
| TCP 443 | anywhere | relay HTTPS/WebSocket, and ACME TLS-ALPN-01 renewal |
| UDP 7842 | anywhere | QUIC address discovery (QAD) |
| ICMP | anywhere | |
| TCP 22 | the operator's egress address only | SSH |

Everything else inbound is dropped. To change who may SSH in, edit the firewall's port 22 rule
(`hcloud firewall describe ployz-relay`).

## Config

`iroh-relay.toml` differs from the old Caddy-fronted setup in two ways:

- A `[tls]` section: the relay serves HTTPS on 443 itself, with `cert_mode = "LetsEncrypt"`.
- `enable_quic_addr_discovery = true`: the relay answers QUIC on UDP 7842 with each client's
  observed public address. Clients and Machines learn their NATed address from it, which is
  what lets iroh hole-punch a direct path between a CLI behind NAT and a Machine behind NAT
  instead of carrying all management traffic through the relay. It needs the relay to
  terminate TLS, which is why the relay no longer sits behind Caddy.

`access = "everyone"`, `enable_metrics = false` and the `[limits]` values are unchanged.

## Deploy and update

From `core/relay/`, with SSH access to the host:

```sh
./setup.sh root@relay.ployz.dev
```

It installs the pinned binary, the config and the unit, and restarts the relay only when one of
them changed. Config changes are the same command. A restart drops relay connections for a
moment; clients and Machines reconnect on their own.

## Certificates

The relay gets and renews its certificate itself through Let's Encrypt TLS-ALPN-01 on port 443,
caching it in `/var/lib/iroh-relay/acme`. It renews once two thirds of the certificate's lifetime
has passed and keeps serving the cached one meanwhile. No DNS or Cloudflare credential lives on
the host.

TLS-ALPN-01 only works once `relay.ployz.dev` points at the host, so a new host gets its first
certificate by DNS-01 before cutover:

```sh
./setup.sh root@<new host IP>            # installs the relay, leaves it stopped without a cert
./bootstrap-cert.sh root@<new host IP>   # issues by DNS-01 and starts the relay
```

`bootstrap-cert.sh` runs lego with itself as the exec hook, setting the `_acme-challenge` TXT
record through the `cf` CLI, then writes the certificate into the relay's ACME cache in the
format iroh-relay's ACME client reads, so the relay serves it at once and later renews it like
one it issued. Check the result before moving DNS:

```sh
curl --resolve relay.ployz.dev:443:<new host IP> https://relay.ployz.dev/ping
```

To check renewal later: `echo | openssl s_client -connect relay.ployz.dev:443 -servername relay.ployz.dev 2>/dev/null | openssl x509 -noout -dates`
shows the served certificate, and `journalctl -u iroh-relay | grep -i acme` shows renewal
errors. iroh-relay logs ACME events at debug level, so a quiet log is normal.

## Moving the relay

1. Bring up the new host with the two commands above.
2. Lower the records' TTL if it's above 60 and wait out the old TTL.
3. Point the A and AAAA records at the new host, DNS-only.
4. Watch connections leave the old host and arrive on the new one
   (`ss -tn state established '( sport = :443 )'`); Machines reconnect when their relay
   connection drops or the old relay goes away.
5. Stop the old relay.

Relay traffic is end-to-end encrypted between endpoints; the relay never sees RPC payloads.
