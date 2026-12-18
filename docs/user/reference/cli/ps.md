---
title: ployz ps
description: "List the Environment's containers across Servers"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz ps

List the Environment's containers across Servers

```sh
ployz ps [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `--sort <sort>` | Order the rows by Service, Server or health. One of `service`, `machine`, `health`. Default `service`. |

See [troubleshooting/deployments.md](../../troubleshooting/deployments.md).
