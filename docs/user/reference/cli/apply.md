---
title: ployz apply
description: "Stage what makes an Environment run what ployz.ts declares; ployz deploy ships it"
---

## ployz apply

Stage what makes an Environment run what ployz.ts declares; ployz deploy ships it

```sh
ployz apply [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--file <PATH>` | ployz.ts to read [default: the nearest one]. |

See [cli/ployz-ts.md](../../cli/ployz-ts.md).
