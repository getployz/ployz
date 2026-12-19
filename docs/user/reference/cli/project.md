---
title: ployz project
description: "Manage Projects"
---

## ployz project

Manage Projects

```sh
ployz project [OPTIONS] [COMMAND]
```

## ployz project ls

List the Projects the Servers run or this computer stages

```sh
ployz project ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

See [cli/overview.md](../../cli/overview.md).

## ployz project new

Create a Project with its Default Environment, production

```sh
ployz project new [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `<name>` | The new Project's name, unique in the Organization. |

Needs `project:create`. See [account/try-without-an-account.md](../../account/try-without-an-account.md).

## ployz project rename

Rename a Project; its running Environments keep their Namespaces

```sh
ployz project rename [OPTIONS] <project> <name>
```

| Argument | What it does |
| --- | --- |
| `<project>` | The Project to rename. |
| `<name>` | Its new name, unique in the Organization. |

Needs `project:edit`.

## ployz project restore

Restore a Project someone removed, while it is in Trash, with every Environment it had. Deploy them to run their Services again.

```sh
ployz project restore [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `<name>` | The Project to restore. |

Needs `changes:deploy`. See [environments/environments.md](../../environments/environments.md).

## ployz project rm

Remove a Project. Each Environment that ran is taken off the Servers by a removal Deployment, Branches before their Parents and the Default Environment last, deleting their deployed Volumes; then the Project waits in Trash, where ployz project restore brings it back, until its configuration and history go for good. It lists what goes and asks first; without a terminal, pass --yes. If a removal doesn't apply, the same command finishes it.

```sh
ployz project rm [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<name>` | The Project to remove. |
| `-y, --yes` | Remove without asking. |
| `--expect-version <VERSION>` | Refuse unless this is still the reviewed version; a data-loss refusal names it. |
| `--events <FILE>` | Also write progress to FILE as NDJSON. |
| `--detach` | Return the queued Deployment at once instead of following it. |

Needs `project:delete`. See [cli/overview.md](../../cli/overview.md).
