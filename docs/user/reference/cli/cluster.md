---
title: ployz cluster
description: "Show the Cluster, and change its name, web traffic or Private Access"
---

## ployz cluster

Show the Cluster, and change its name, web traffic or Private Access

```sh
ployz cluster [OPTIONS] [COMMAND]
```

## ployz cluster name

Show or set the Cluster's name. A rename changes every Service's long private address, such as db.prod.acme.ployz.internal.

```sh
ployz cluster name [OPTIONS] [name]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<name>` | The new name, such as acme. |

```text
Examples:
  ployz cluster name
  ployz cluster name acme
```

See [services/private-networking.md](../../services/private-networking.md).

## ployz cluster private-access

Turn Private Access off: every Server stops its router, so your tailnet no longer reaches private addresses. Turning Private Access on takes a Tailscale auth key: run `ployz private-access on --auth-key-stdin`, or connect it in Ployz Cloud under Servers, Private networking.

```sh
ployz cluster private-access [OPTIONS] <TO>
```

| Argument | What it does |
| --- | --- |
| `<TO>` | off. Turning it on is refused here; it takes an auth key. One of `on`, `off`. |
| `-y, --yes` | Go ahead without asking. |

```text
Examples:
  ployz cluster private-access off
```

Needs `servers:operate`.
