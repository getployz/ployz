---
title: ployz get
description: "Show Services as the Servers run them, with staged changes on top"
---

## ployz get

Show Services as the Servers run them, with staged changes on top

```sh
ployz get [OPTIONS] [path]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<path>` | SERVICE, SERVICE.SETTING or SERVICE.env.KEY. |

See [reference/service-settings.md](../../reference/service-settings.md).
