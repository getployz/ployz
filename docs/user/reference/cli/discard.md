---
title: ployz discard
description: "Undo staged Service, Volume, Config or Setting changes"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz discard

Undo staged Service, Volume, Config or Setting changes

```sh
ployz discard [OPTIONS] [path]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<path>` | SERVICE, SERVICE.SETTING, volumes.VOLUME, configs.CONFIG or a `ployz diff` row [default: everything]. |
| `--target <target>` | Head resets deploy changes; saved abandons draft reversals; review returns everything to the latest save [default: head, or saved for a path only saved lists]. One of `head`, `saved`, `review`. |

See [services/settings.md](../../services/settings.md).
