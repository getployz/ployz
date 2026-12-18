---
title: ployz apply
description: "Stage what ployz.ts changes in an Environment"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz apply

Stage what ployz.ts changes in an Environment

```sh
ployz apply [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `--file <PATH>` | ployz.ts to read [default: the nearest one]. |
| `--plan <PATH>` | Apply the plan ployz plan --out saved, if nothing moved since. |
| `-y, --yes` | Don't ask. A plan that removes something also needs --confirm-destructive. |
| `--confirm-destructive` | With --yes, remove what the plan removes, and its data, without asking. |
| `--show-values` | Show variable values and Config file contents instead of hiding them. |

See [cli/ployz-ts.md](../../cli/ployz-ts.md).
