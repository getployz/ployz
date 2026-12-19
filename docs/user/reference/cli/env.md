---
title: ployz env
description: "Manage Environments"
---

## ployz env

Manage Environments

```sh
ployz env [OPTIONS] [COMMAND]
```

## ployz env asks

Show or change an Environment's two settings for agents. Agent deploys: every deploy an agent makes asks a person first, or runs. Destructive deploys: an agent's deploy that removes a Service or deletes Volume data asks a person first, or runs. Your own deploys and CI keys never ask. A setting the Environment doesn't set follows the Organization's; organization sets it back to that. Example: ployz env asks staging --agent-deploys allow

```sh
ployz env asks [OPTIONS] [name]
```

| Argument | What it does |
| --- | --- |
| `<name>` | The Environment [default: the Project's Default Environment]. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--agent-deploys <ask\|allow\|organization>` | Whether an agent's deploys ask a person first. One of `ask`, `allow`, `organization`. |
| `--destructive-deploys <ask\|allow\|organization>` | Whether an agent's deploys that destroy something ask a person first. One of `ask`, `allow`, `organization`. |

Needs `environments:approvals`. See [environments/environments.md](../../environments/environments.md).

## ployz env default

Make an Environment the Project's Default Environment

```sh
ployz env default [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `<name>` | The Environment to make the Default. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |

Needs `project:edit`.

## ployz env ls

List the Environments the Servers run or this computer stages

```sh
ployz env ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Only this Project's. Reads `PLOYZ_PROJECT`. |

See [cli/overview.md](../../cli/overview.md).

## ployz env new

Create an Environment. With --from, it's a copy of that Environment: its Services, Volumes, Configs, settings and plain variables arrive as staged changes to review and deploy. Secrets arrive Not set, and each copy runs its own Services with empty Volumes. Without --from, it starts empty. Example: ployz env new staging --from production

```sh
ployz env new [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `<name>` | The new Environment's name, unique in the Project. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--from <ENV>` | Copy this Environment of the Project [default: start empty]. |

Needs `environment:create`. See [environments/environments.md](../../environments/environments.md).

## ployz env pr

Show the Project's PR plans, or change one. A pull request's preview is a copy of the start-from Environment with empty data, running the pull request's commit. While previews are on, changing what they copy or where they run signs their rule again with this device's key. Turn previews on with ployz preview on.

```sh
ployz env pr [OPTIONS] [repository]
```

| Argument | What it does |
| --- | --- |
| `<repository>` | The repository, like acme/app [default: the Project's only one]. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--from <ENV>` | The Environment its previews copy. |
| `--servers <SERVER>` | The Servers previews may run on, by name [default: those they run on now, else every Server that can hold one]. |
| `--limit <N>` | How many previews may be live at once, from 2 to 12. |
| `-y, --yes` | Sign without asking. |

Needs `project:edit`. See [environments/preview-environments.md](../../environments/preview-environments.md).

## ployz env region

Set the region an Environment's Services run in: the value of a Server's region label

```sh
ployz env region [OPTIONS] <REGION>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<region>` | Run its Services on the Servers in this region, for example fsn or default. |

See [services/regions.md](../../services/regions.md).

## ployz env restore

Restore an Environment someone removed, while it is in Trash. Its configuration and history come back; deploy it to run its Services again.

```sh
ployz env restore [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `<name>` | The Environment to restore. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |

Needs `changes:deploy`. See [environments/environments.md](../../environments/environments.md).

## ployz env rm

Remove an Environment. If anything of it ran, a removal Deployment takes it off the Servers first, deleting its deployed Volumes; then it waits in Trash, where ployz env restore brings it back, until its configuration and history go for good. It lists what goes and asks first; without a terminal, pass --yes.

```sh
ployz env rm [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<name>` | The Environment to remove. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `-y, --yes` | Remove without asking. |
| `--expect-version <VERSION>` | Refuse unless this is still the reviewed version; a data-loss refusal names it. |
| `--events <FILE>` | Also write progress to FILE as NDJSON. |
| `--detach` | Return the queued Deployment at once instead of following it. |

Needs `environment:delete`. See [cli/overview.md](../../cli/overview.md).

## ployz env shutdown

Take an Environment, such as a PR Environment, off the Servers: a removal Deployment stops its Services and deletes its deployed Volumes, once you say yes. Its configuration and history stay, and pushes leave it off; `ployz deploy --env NAME` turns it back on.

```sh
ployz env shutdown [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<name>` | The Environment to take off the Servers. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `-y, --yes` | Delete its Volumes' data without asking. |
| `--expect-version <VERSION>` | Refuse unless this is still the reviewed version; a data-loss refusal names it. |
| `--events <FILE>` | Also write progress to FILE as NDJSON. |
| `--detach` | Return the queued Deployment at once instead of following it. |

See [account/organizations.md](../../account/organizations.md).

## ployz env sync

List what another Environment of the Project (--from) changed compared with this one, ask once, then stage those changes here. Nothing is removed or deployed. Sizing, domains, generated addresses, the Git branch and Volume data stay each Environment's own. A secret comes by name, Not set unless --value gives it one. A change that moved since the list stays out and is listed. Example: ployz env sync --from fix-api --env production --skip api.env.DEBUG

```sh
ployz env sync [OPTIONS] --from <ENV>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--from <ENV>` | The Environment whose changes come in. |
| `--only <ROW>` | Sync only this change (web.image), or every change under a prefix (web, web.env); repeatable. |
| `--skip <ROW>` | Leave out this change, or every change under a prefix; repeatable. |
| `--value <ROW>` | Give a new secret its value, read as one line of stdin per --value, in order; repeatable. |
| `--plan` | List the changes; sync nothing. |
| `-y, --yes` | Sync without asking. |

See [environments/environments.md](../../environments/environments.md).
