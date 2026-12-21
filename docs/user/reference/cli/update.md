---
title: ployz update
description: "Deploy the newest image of each tag the Services run, leaving staged changes staged"
---

## ployz update

Deploy the newest image of each tag the Services run, leaving staged changes staged

```sh
ployz update [OPTIONS] [service]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Update only these Services, by name or Service ID [default: every Service]. |
| `--plan` | Show what would deploy, step by step; change nothing. Also `--dry-run`. |

Needs `changes:deploy`. See [deploy/deployments.md](../../deploy/deployments.md).
