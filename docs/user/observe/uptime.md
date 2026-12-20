---
title: Uptime
description: Whether visitors can reach each service, checked from outside your servers.
---

Checking each service's public address from outside your servers, and opening an incident when a
visitor can't get through, isn't available in this release: Ployz Cloud doesn't set up checks for
the services you deploy now. `ployz uptime` lists the checks an earlier release set up, with their
status and incidents:

```sh
ployz uptime
ployz uptime --project shop --env staging --from 24h
```

Meanwhile, watch a service's [logs](logs.md), and its server's [metrics](metrics.md), or point an
outside monitor at your domain.

Next: [read your logs](logs.md).
