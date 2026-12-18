---
title: ployz events
description: "Show recent deploys, crashes, healthchecks and Servers joining or leaving"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz events

Show recent deploys, crashes, healthchecks and Servers joining or leaving

```sh
ployz events [OPTIONS] [service]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<service>` | Only this Service's crashes and healthchecks. |
| `--since <since>` | Range start: 10m, 2h, 7d, 2026-01-31, 2026-01-31T10:30:00, an RFC 3339 timestamp or Unix seconds. Default `1h`. |
| `--before <CURSOR>` | Only rows older than this, from the next: line of the page before. |

See [observe/activity.md](../../observe/activity.md).
