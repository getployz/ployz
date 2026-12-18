---
title: ployz init
description: "Write ployz.ts from an Environment as it stands"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz init

Write ployz.ts from an Environment as it stands

```sh
ployz init [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `--types` | Only refresh the editor types in .ployz/. |

See [cli/ployz-ts.md](../../cli/ployz-ts.md).
