---
title: ployz logs
description: "Show Service logs; every Service of the Environment when none is named"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz logs

Show Service logs; every Service of the Environment when none is named

```sh
ployz logs [OPTIONS] [SERVICE[:CONTAINER]]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `-f, --follow` | Keep streaming new lines. |
| `-m, --machine <machine>` | Only these Servers. |
| `--since <since>` | Lines after this time: 10m, 2h, 7d, 2026-01-31, 2026-01-31T10:30:00, an RFC 3339 timestamp or Unix seconds. |
| `-n, --tail <tail>` | Lines from the end of the log; all for everything. Default `100`. |
| `--until <until>` | Lines before this time: 10m, 2h, 7d, 2026-01-31, 2026-01-31T10:30:00, an RFC 3339 timestamp or Unix seconds. |
| `--utc` | Show times in UTC. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<SERVICE[:CONTAINER]>` | A Service, or one of its Containers by name or ID prefix. |
| `--deployment <ID>` | Only the containers this Deployment created, in its Environment, running or not. |
| `--history` | Read the lines Ployz Cloud stored, up to 30 days, instead of asking the Servers. |
| `--grep <TEXT>` | With --history, only lines holding TEXT, ignoring case; Ployz Cloud searches them. |
| `--level <LEVEL>` | Only lines at these levels: error, warn, info or debug. One of `error`, `warn`, `info`, `debug`. |
| `--build` | The Deployment's build logs instead: its Git Services' builds, or those named. |

```text
Read from your Servers, each line goes to stdout or stderr, as the container wrote it. Many images log to stderr; add 2>&1 to pipe every line:
  ployz logs web 2>&1 | grep error
Logs read through Ployz Cloud, and --build, print every line on stdout.
```

See [observe/logs.md](../../observe/logs.md).
