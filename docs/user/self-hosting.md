---
title: Self-host Ployz Cloud
description: Run the Ployz dashboard on your own infrastructure with Docker Compose.
---

You can run Ployz Cloud, the dashboard at ployz.dev, on your own server with Docker Compose instead
of using ours. Your apps run on your servers either way: self-hosting moves only the dashboard. The
[operator guide](https://github.com/getployz/ployz/blob/main/dashboard/self-host/README.md) on
GitHub covers setup, upgrades and backups.

Most people should use [ployz.dev](https://ployz.dev). It's free on your own servers, we run and
upgrade it, and your apps and data stay on your servers anyway. Self-host when you need the
dashboard itself on your own infrastructure and you're happy to run Postgres, back it up and
upgrade it. A self-hosted Cloud still uses Ployz's relay to reach your servers, Ployz's DNS for
your generated domain, and Ployz's installer.

## On a self-hosted Cloud

A self-hosted Cloud has no billing, so no feature waits on a plan. It has no Ployz support access
and no uptime checks. Email, the [Ployz agent](account/agent-sidebar.md),
[analytics](observe/analytics.md), and log and metric history stay off until whoever runs it turns
them on. If one of them says it isn't set up, ask them.

## 2. Configure

Email, the Ployz agent and analytics are settings in the Cloud's `.env`. See
[2. Configure](https://github.com/getployz/ployz/blob/main/dashboard/self-host/README.md#2-configure)
in the operator guide.

## Keep logs and metrics in Cloud (optional)

Log history and search, metrics charts, and crash and disk space alerts need the Cloud's `observe`
profile. See
[Keep logs and metrics in Cloud](https://github.com/getployz/ployz/blob/main/dashboard/self-host/README.md#keep-logs-and-metrics-in-cloud-optional)
in the operator guide.
