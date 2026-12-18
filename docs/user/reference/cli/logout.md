---
title: ployz logout
description: "End this device's Ployz Cloud sign-in"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz logout

End this device's Ployz Cloud sign-in

```sh
ployz logout [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--agent` | End this computer's agent login: revoke its token and stop trusting its key. |

See [account/security.md](../../account/security.md).
