---
title: ployz exec
description: "Run a command in a Service's container"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz exec

Run a command in a Service's container

```sh
ployz exec [OPTIONS] <service> [command]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `--container <CONTAINER>` | Which of the Service's Containers, by name or ID prefix [default: a running one]. |
| `-d, --detach` | Start the command and return without waiting. |
| `-T, --no-tty` | Don't give the command a terminal. |
| `<service>` | Service name. |
| `<command>` | The command and its arguments [default: bash, or sh without it]. |

See [services/databases.md](../../services/databases.md).
