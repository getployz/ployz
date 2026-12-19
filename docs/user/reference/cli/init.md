---
title: ployz init
description: "Write ployz.ts from an Environment as it stands"
---

## ployz init

Write ployz.ts from an Environment as it stands

```sh
ployz init [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--types` | Only refresh the editor types in .ployz/. |

See [cli/ployz-ts.md](../../cli/ployz-ts.md).
