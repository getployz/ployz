---
title: Activity
description: See what changed across your Organization in one list, newest first.
---

**Activity** lists what happened in your Organization, newest first:

- **Deploys**: when a deployment started and how it ended (finished, failed or cancelled), with who started it.
- **Crashes**: a container that exited on its own, with its exit code, or that ran out of memory.
- **Healthchecks**: a container whose healthcheck started failing, turned unhealthy, or passed again.
- **Servers**: a server that joined the Organization or was removed.

Each row says when it happened, which server saw it, and the Environment, service and deployment
number it belongs to. Ployz Cloud builds Activity from records it already keeps. Crashes and
healthcheck changes come from your servers, so they need a server that can reach Ployz Cloud.

## See Activity in the dashboard

Click **Activity** in the sidebar. **Show more** loads older rows.

## See Activity in the terminal

```bash
ployz events                          # the last hour
ployz events --since 24h              # the last day
ployz events --project shop --env production
ployz events web --since 30m          # one service's crashes and healthchecks, and its Environment's deploys
ployz events --since 1h --json        # for scripts and agents
```

`ployz events` prints a table of the time (UTC), the kind of row, where it happened, and what
happened. It shows the newest 200 rows, then the `--before` cursor for the next 200:
`ployz events --since 7d --before <cursor>`. In a
folder linked to an Environment, it shows that Environment unless you add `--project` and `--env`.

Activity is in Ployz Cloud, so `ployz events` needs you signed in with `ployz login`.

## Ask an agent

The [Ployz agent](../account/agent-sidebar.md) and `ployz mcp` read Activity through
`deployment_list` with `activity`: `environment` for one Environment's rows, or one service's with
`service`, and `organization` for the whole Organization's, server rows included. Each answer ends with the call that
reads older rows.

## Who sees what

Reading Activity takes the **metrics** read permission, which every member has. A token held to
some Environments sees only their rows, and no server rows. Server rows show only when you don't
narrow the list to an Environment or a service.
