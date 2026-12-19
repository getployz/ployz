---
title: ployz events
description: "Show recent deploys, crashes, healthchecks and Servers joining or leaving"
---

## ployz events

Show recent deploys, crashes, healthchecks and Servers joining or leaving

```sh
ployz events [OPTIONS] [service]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Only this Service's crashes and healthchecks. |
| `--since <since>` | Range start: 10m, 2h, 7d, 2026-01-31, 2026-01-31T10:30:00, an RFC 3339 timestamp or Unix seconds. Default `1h`. |
| `--before <CURSOR>` | Only rows older than this, from the next: line of the page before. |

See [observe/activity.md](../../observe/activity.md).
