---
title: ployz ps
description: "List the Environment's containers across Servers"
---

## ployz ps

List the Environment's containers across Servers

```sh
ployz ps [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--sort <sort>` | Order the rows by Service, Server or health. One of `service`, `machine`, `health`. Default `service`. |

See [troubleshooting/deployments.md](../../troubleshooting/deployments.md).
