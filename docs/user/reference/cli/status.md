---
title: ployz status
description: "Show who you are, where commands act, and what is staged, deploying or needs attention"
---

## ployz status

Show who you are, where commands act, and what is staged, deploying or needs attention

```sh
ployz status [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |

See [cli/overview.md](../../cli/overview.md).
