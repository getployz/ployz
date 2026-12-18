---
title: ployz cluster
description: "Show the Cluster, and change its name, web traffic or Private Access"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz cluster

Show the Cluster, and change its name, web traffic or Private Access

```sh
ployz cluster [OPTIONS] [COMMAND]
```

## ployz cluster name

Show or set the Cluster's name. A rename changes every Service's long private address, such as db.prod.acme.ployz.internal. Through Ployz Cloud, a rename asks yes or no first; --yes skips the ask.

```sh
ployz cluster name [OPTIONS] [name]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<name>` | The new name, such as acme. |
| `-y, --yes` | Rename without asking. |

```text
Examples:
  ployz cluster name
  ployz cluster name acme
```

See [services/private-networking.md](../../services/private-networking.md).

## ployz cluster show

Show the Cluster's name; its Cluster Domain and why it isn't ready (no Server takes web traffic, no public IP, port 80 closed or taken, or Ingress not running); where web traffic goes and any switch under way; which Doors each Server opens; and Private Access. With check true, checks the Cluster Domain again first, as the dashboard's Check again does, and waits up to about ten seconds; if domain.checking is still true, the check hasn't landed yet. Changes no setting

```sh
ployz cluster show [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--check <true|false>` | true checks the Cluster Domain again first, as the dashboard's Check again does. One of `true`, `false`. |

```text
Examples:
  ployz cluster show
  ployz cluster show --check true
```

Needs `servers:read`.

## ployz cluster web-traffic

Switch web traffic between public ports and Cloudflare. Every generated address moves with it.

```sh
ployz cluster web-traffic [OPTIONS] <TO>
```

| Argument | What it does |
| --- | --- |
| `<TO>` | Where web traffic goes: public or cloudflare. Cloudflare Tunnel must already be set up in Ployz Cloud. One of `public`, `cloudflare`. |
| `-y, --yes` | Go ahead without asking. |

```text
Examples:
  ployz cluster web-traffic cloudflare
  ployz cluster web-traffic public
```

Needs `servers:operate`.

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
