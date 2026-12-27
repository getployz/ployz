---
title: Uptime
description: Whether visitors can reach each service, checked from outside your servers.
---

Checking services from outside your servers isn't available for the ones you deploy now.
`ployz uptime` lists the checks an earlier release set up:

```sh
ployz uptime --project shop --env staging --from 24h
```

A check stops within minutes of its service or domain being removed. Bring the domain back within
30 days and it resumes with its history.

Meanwhile, watch [logs](logs.md) and [metrics](metrics.md), or point an outside monitor at your domain.

Next: [read your logs](logs.md).
