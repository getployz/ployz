---
title: ployz discard
description: "Drop staged changes: everything, or one Service's"
---

## ployz discard

Drop staged changes: everything, or one Service's

```sh
ployz discard [OPTIONS] [service]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | The Service whose staged changes to drop, by name or Service ID [default: everything]. |

See [reference/service-settings.md](../../reference/service-settings.md).
