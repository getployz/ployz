---
title: ployz open
description: "Open a domain behind a Ployz login with no user header, signed in with this computer's device key"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz open

Open a domain behind a Ployz login with no user header, signed in with this computer's device key

```sh
ployz open [OPTIONS] <hostname>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<hostname>` | The domain, like grafana.acme.com. |
| `--path <PATH>` | Where on the domain to land, like /dashboards. Default `/`. |

See [services/domains.md](../../services/domains.md).
