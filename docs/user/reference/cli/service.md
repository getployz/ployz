---
title: ployz service
description: "Manage services"
---

## ployz service

Manage services

```sh
ployz service [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz service add

Stage a new Service; ployz deploy starts it

```sh
ployz service add [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<name>` | Service name, also its Private DNS name. |
| `--image <REF>` | Container image to run, such as nginx:1.29-alpine. |
| `--replicas <COUNT>` | How many copies run, or global for one on every Server [default: 1]. |
| `--command <COMMAND>` | Start command, split as a shell would [default: the image's]. |
| `--var <NAME=VALUE>` | Set a variable; repeatable. |
| `--volume <VOLUME:/PATH>` | Mount a new Managed Volume; ployz volume add then makes it on a Server. Repeatable. |

See [account/try-without-an-account.md](../../account/try-without-an-account.md).

## ployz service inspect

Show a Service, its Settings and staged changes

```sh
ployz service inspect [OPTIONS] <service>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |

## ployz service ls

List Services and what the next Deploy does to them

```sh
ployz service ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |

See [cli/overview.md](../../cli/overview.md).

## ployz service move

Start one copy of a replicated Service on --to from the image its copy runs, switch traffic to it, then stop the old copy. --from names the Server to take the copy from, and is needed only when the Service runs on more than one. Nothing is pinned: the next deploy spreads copies as it always does, and may move this one again. Ctrl-C removes the new copy only until the move asks its Server to put it In; after that both copies can be left In, and running the move again finishes it. A Service that mounts a volume moves with its volume: mirror the volume onto --to first with ployz volume mirror.

```sh
ployz service move [OPTIONS] --to <to> <service>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `--to <to>` | Server to move the copy to. |
| `--from <from>` | Server to take the copy from, when the Service runs on several. |
| `--max-downtime <max-downtime>` | For a Service with a volume: the longest it may be down, like 60s (20s by default). |
| `--no-keep-mirror` | For a Service with a volume: don't keep a mirror of it on the old Server. |

See [services/scaling.md](../../services/scaling.md).

## ployz service port-forward

Forward a local port to a Service's container until interrupted

```sh
ployz service port-forward [OPTIONS] <service> <port>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<port>` | REMOTE, or LOCAL:REMOTE; LOCAL 0 picks a free port. |

See [services/databases.md](../../services/databases.md).

## ployz service rename

Rename a Service; its Private DNS name and references stay the same

```sh
ployz service rename [OPTIONS] <service> <name>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<name>` | The new name. |

See [services/services.md](../../services/services.md).

## ployz service restart

Stop, then start, a Service's containers; its configuration is unchanged

```sh
ployz service restart [OPTIONS] <service>...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service names. |
| `--signal <signal>` | Signal sent to stop each container [default: the Service's stopSignal]. |
| `-t, --timeout <timeout>` | Seconds to wait after the signal before killing it [default: the Service's stopGracePeriod]. |

See [services/services.md](../../services/services.md).

## ployz service rm

Stage removing a Service; it keeps running until ployz deploy removes it

```sh
ployz service rm [OPTIONS] <service>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name, or its Service ID when more than one Service has the name. |

See [services/services.md](../../services/services.md).

## ployz service start

Start a Service's stopped containers. A copy a deploy stopped to replace comes back as the old version, and that stops the deploy holding it on its Server, even if the deploy is still running.

```sh
ployz service start [OPTIONS] <service>...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service names. |

See [services/services.md](../../services/services.md).

## ployz service stop

Stop a Service's containers; they stay until started or deployed

```sh
ployz service stop [OPTIONS] <service>...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service names. |
| `--signal <signal>` | Signal sent to stop each container [default: the Service's stopSignal]. |
| `-t, --timeout <timeout>` | Seconds to wait after the signal before killing it [default: the Service's stopGracePeriod]. |

See [services/services.md](../../services/services.md).
