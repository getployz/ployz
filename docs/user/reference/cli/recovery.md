---
title: ployz recovery
description: "Back up the Sealing Key with a recovery code"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz recovery

Back up the Sealing Key with a recovery code

```sh
ployz recovery [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz recovery rotate

Wraps the Sealing Key under a fresh code, stores that backup in Cloud, then prints the code once. The old code stops working. Runs on the Server or over --connect; never through Cloud.

```sh
ployz recovery rotate [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--show-recovery-code` | Print the recovery code under --json. |

See [servers/recovery-code.md](../../servers/recovery-code.md).
