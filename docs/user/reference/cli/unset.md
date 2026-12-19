---
title: ployz unset
description: "Stage removing a variable, or a start command or entrypoint back to the image's"
---

## ployz unset

Stage removing a variable, or a start command or entrypoint back to the image's

```sh
ployz unset [OPTIONS] <path>...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<path>` | SERVICE.env.KEY, SERVICE.command or SERVICE.entrypoint. |

See [services/variables.md](../../services/variables.md).
