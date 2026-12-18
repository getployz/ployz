---
title: ployz get
description: "Show Settings: every Service, one Service, or one Setting"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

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

See [services/settings.md](../../services/settings.md).
