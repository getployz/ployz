---
title: ployz set
description: "Stage Setting values; ployz deploy ships them"
---

## ployz set

Stage Setting values; ployz deploy ships them

```sh
ployz set [OPTIONS] <PATH=VALUE>...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<PATH=VALUE>` | For example web.image=nginx:1.29-alpine, web.replicas=3, web.command='npm start' or web.env.LOG_LEVEL=info; with --secret, only web.env.KEY. |
| `--secret` | Seal the variable's value, read from stdin or a hidden prompt, to the Cluster's key. |

See [reference/service-settings.md](../../reference/service-settings.md).
