---
title: ployz unset
description: "Return Settings to their defaults"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz unset

Return Settings to their defaults

```sh
ployz unset [OPTIONS] <path>...
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<path>` | SERVICE.SETTING, or SERVICE.env.KEY to delete a variable. |
| `--expect <REVISION>` | Refuse unless Working State is still at this revision. |

See [services/variables.md](../../services/variables.md).
