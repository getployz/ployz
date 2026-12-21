---
title: ployz history
description: "Show the versions each Service's Servers keep, to roll back to"
---

## ployz history

Show the versions each Service's Servers keep, to roll back to

```sh
ployz history [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--service <SERVICE>` | Only this Service's versions [default: every Service's]. |
| `--limit <limit>` | How many of each Service's newest versions to show [default: all kept, up to 10]. |

## ployz history restore

Stage a rollback of a Service to a version its Servers keep; ployz deploy ships it

```sh
ployz history restore [OPTIONS] <service> <version>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<service>` | The Service, by name or Service ID. |

## ployz history undo

Undo one earlier version's changes. Deploy to apply.

```sh
ployz history undo [OPTIONS] <revision>
```

| Argument | What it does |
| --- | --- |
| `<revision>` | The version's number, from ployz history. |
| `--preview` | Show changes and overwritten draft fields without writing. |
| `--accept-overwrite` | Accept the reviewed draft fields being overwritten. |
| `--change <change>` | Undo only this change, by its path in ployz history, e.g. web.env.LOG_LEVEL. |
