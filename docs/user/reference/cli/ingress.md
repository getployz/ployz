---
title: ployz ingress
description: "Show which Doors each Server opens for web traffic"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz ingress

Show which Doors each Server with the ingress role opens: public (ports 80 and 443), tunnel (a Cloudflare Tunnel), both during a switch, or closed.

```sh
ployz ingress [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

```text
Examples:
  ployz ingress
  ployz ingress --json
```

See [services/cloudflare-tunnel.md](../../services/cloudflare-tunnel.md).

## ployz ingress use

Open the Public Door (ports 80 and 443) or the Tunnel Door (a Cloudflare Tunnel, no open port) on every Server with the ingress role. Visitors keep getting answers while the switch runs. The tunnel token leaves this device sealed to the Cluster.

```sh
ployz ingress use [OPTIONS] <door>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<door>` | public or tunnel. One of `public`, `tunnel`. |
| `--token-stdin` | Read the Cloudflare tunnel token from stdin instead of asking for it. |
| `--cloudflare-token-stdin` | Read a Cloudflare API token from stdin; Ployz Cloud creates the tunnel and its DNS record. |
| `--zone <zone>` | The Cloudflare zone generated addresses go under, such as example.com. |

```text
Examples:
  ployz ingress use public
  ployz ingress use tunnel
  ployz ingress use tunnel --token-stdin < token.txt
  ployz ingress use tunnel --cloudflare-token-stdin --zone example.com < api-token.txt
```

See [services/cloudflare-tunnel.md](../../services/cloudflare-tunnel.md).
