---
title: ployz plan
description: "Show what ployz.ts changes in an Environment"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz plan

Show what ployz.ts changes in an Environment

```sh
ployz plan [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `--file <PATH>` | ployz.ts to read [default: the nearest one]. |
| `--out <PATH>` | Save the plan to PATH for ployz apply --plan. |
| `--show-values` | Show variable values and Config file contents instead of hiding them. |
| `--detailed-exit-code` | Exit 6 when the plan has changes and 0 when it has none. |

See [cli/ployz-ts.md](../../cli/ployz-ts.md).
