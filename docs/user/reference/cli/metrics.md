---
title: ployz metrics
description: "Show CPU, memory, network and disk for Services or a Server"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz metrics

Show CPU, memory, network and disk for Services or a Server

```sh
ployz metrics [OPTIONS] <service|--server <NAME>>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<service>` | Service names. |
| `--server <NAME>` | A Server's totals and each Service on it. |
| `--since <since>` | Range start, for history in Ployz Cloud: 10m, 2h, 7d, 2026-01-31, 2026-01-31T10:30:00, an RFC 3339 timestamp or Unix seconds. Default `1h`. |
| `--until <until>` | Range end, for history in Ployz Cloud [default: now]: 10m, 2h, 7d, 2026-01-31, 2026-01-31T10:30:00, an RFC 3339 timestamp or Unix seconds. |
| `--by-server` | Also split each Service's history by Server, from Ployz Cloud. |

See [observe/metrics.md](../../observe/metrics.md).
