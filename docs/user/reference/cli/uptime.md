---
title: ployz uptime
description: "Without service: every Service with an uptime check in the Environment under `services`: whether visitors reach it now (up, unreachable, or pending before its first probe), its URL, its uptime percentage over the range, and its open incident with when it opened and what the check got back. Use it to find which Services are down. With service: its uptime over the range: whether visitors reach it now, its uptime percentage, each region's latest result and last error, its response time in ms, and its incidents with what each region saw. The response time is `series`: all regions together first, then each region, one value per step of series_step_seconds from series_from (the first step starts at series_from, later ones on whole steps), at most 60 values, null where no probe passed. With service and check true: checks its public address right now from every region, waits up to about ten seconds, then answers its status and each region's verdict, HTTP answer and response time under `results`. If answered is false, results are still coming in. Changes no setting"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz uptime

Without service: every Service with an uptime check in the Environment under `services`: whether visitors reach it now (up, unreachable, or pending before its first probe), its URL, its uptime percentage over the range, and its open incident with when it opened and what the check got back. Use it to find which Services are down. With service: its uptime over the range: whether visitors reach it now, its uptime percentage, each region's latest result and last error, its response time in ms, and its incidents with what each region saw. The response time is `series`: all regions together first, then each region, one value per step of series_step_seconds from series_from (the first step starts at series_from, later ones on whole steps), at most 60 values, null where no probe passed. With service and check true: checks its public address right now from every region, waits up to about ten seconds, then answers its status and each region's verdict, HTTP answer and response time under `results`. If answered is false, results are still coming in. Changes no setting

```sh
ployz uptime [OPTIONS] [SERVICE]
```

| Argument | What it does |
| --- | --- |
| `<SERVICE>` | The Service's name, e.g. web. Fails if it has no public address, since nothing checks it. Leave it out to list every checked Service in the Environment. |
| `--check <true|false>` | true to check the Service's public address now from every region and answer that round instead. Needs service. One of `true`, `false`. |
| `--env <ENVIRONMENT>` | The Service's Environment, by name, e.g. staging. Defaults to the Project's Default Environment. |
| `--from <FROM>` | Start of the range: how far back from now, e.g. 15m, 6h or 7d, or a UTC instant, e.g. 2026-10-11T14:00:00.000Z (default 1h). |
| `--project <PROJECT>` | The Service's Project, by name, e.g. shop. Leave it out when the Organization has only one Project. |
| `--to <TO>` | End of the range: now, or an offset or UTC instant like from (default now). |

```text
Examples:
  ployz uptime
  ployz uptime web --from 6h
  ployz uptime web --check true
  ployz uptime --project shop --env staging
```

Needs `project:read`.
