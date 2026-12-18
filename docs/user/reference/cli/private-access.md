---
title: ployz private-access
description: "Show which Servers run the Private Access router"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz private-access

Show which Servers run the Private Access router.

```sh
ployz private-access [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

```text
Examples:
  ployz private-access
  ployz private-access --json
```

See [services/private-networking.md](../../services/private-networking.md).

## ployz private-access off

Remove the Tailscale router and its auth key from every Server.

```sh
ployz private-access off [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

```text
Examples:
  ployz private-access off
  ployz private-access off --json
```

See [services/private-networking.md](../../services/private-networking.md).

## ployz private-access on

Run a Tailscale router on every Server so devices on your tailnet reach Services at their private addresses. The auth key is sealed to the Cluster. Approve the route in the Tailscale admin console once. On Linux, run `tailscale up --accept-routes` on each device.

```sh
ployz private-access on [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--auth-key-stdin` | Read the Tailscale auth key from stdin instead of asking for it. |

```text
Examples:
  ployz private-access on
  ployz private-access on --auth-key-stdin < auth-key.txt
```

See [services/private-networking.md](../../services/private-networking.md).
