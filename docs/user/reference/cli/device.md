---
title: ployz device
description: "Approve the devices that can exec and port-forward"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz device

Approve the devices that can exec and port-forward

```sh
ployz device [OPTIONS] [COMMAND]
```

## ployz device approve

Approve a device, or a passkey of yours, on every server

```sh
ployz device approve [OPTIONS] [code]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<code>` | The code the requesting device or server printed, or your passkey's code. |
| `--this-device` | Approve this computer's own device, made now if it has none. Run it from your computer with --connect ssh://root@HOST. |
| `--join` | Approve a waiting Server join with this device's key. |
| `-y, --yes` | Approve without asking. |

```text
Examples:
  ployz device approve mmg42-klgyq-p3w7d-xa5re
  ployz device approve --this-device --connect ssh://root@HOST

A passkey's code is on Security in Ployz Cloud.
```

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz device ls

List approved devices and passkeys

```sh
ployz device ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz device pin

Reads the Sealing public key from a Server over SSH or its local socket, never through Cloud, and keeps it for the Organization you're signed in to. `ployz private-access on` and sealed variables then seal only to that key, and refuse a different key from Ployz Cloud. Run it again if your Cluster's key changes.

```sh
ployz device pin [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

```text
Examples:
  ployz device pin --connect ssh://root@203.0.113.10
  sudo ployz device pin
```

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz device rm

Remove a device or a passkey from every server

```sh
ployz device rm [OPTIONS] [code]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<code>` | The device's or passkey's code from ployz device ls, or the device's full code. |
| `--left` | Remove the passkeys and devices of everyone removed from the Organization, on every server. |

```text
Examples:
  ployz device rm mmg42klgyq
  ployz device rm --left
```

See [servers/manage-servers.md](../../servers/manage-servers.md).
