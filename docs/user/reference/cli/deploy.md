---
title: ployz deploy
description: "Deploy what is staged, with newer images for tags"
---

## ployz deploy

Deploy what is staged, with newer images for tags

```sh
ployz deploy [OPTIONS] [service]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Deploy only these Services, by name or Service ID [default: every Service]. |
| `--plan` | Show what would deploy, step by step; change nothing. Also `--dry-run`. |
| `-y, --yes` | Remove the Services this deploy removes without asking. |
| `--image <SERVICE=IMAGE>` | Run SERVICE from IMAGE, in this deploy alone; nothing stays staged. |
| `--var <SERVICE.NAME=VALUE>` | Set a variable of SERVICE, in this deploy alone. |
| `--start-command <SERVICE=COMMAND>` | Set SERVICE's start command, in this deploy alone. |

Needs `changes:deploy`. See [deploy/deployments.md](../../deploy/deployments.md).
