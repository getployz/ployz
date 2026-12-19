---
title: ployz get
description: "Show Settings: every Service, one Service, or one Setting"
---

## ployz get

Show Settings: every Service, one Service, or one Setting

```sh
ployz get [OPTIONS] [path]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<path>` | SERVICE, SERVICE.SETTING or SERVICE.env.KEY. |
| `--all` | Include Settings at their default across the Environment. |

See [reference/service-settings.md](../../reference/service-settings.md).
