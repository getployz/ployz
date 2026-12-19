---
title: ployz trash
description: "List, restore and delete Projects and Environments in Trash"
---

## ployz trash

List, restore and delete Projects and Environments in Trash

```sh
ployz trash [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz trash rm

Delete a Project, or one of its Environments, that is in Trash for good now, instead of when its time there is up. Wait until it is off the Servers: while it is still coming off, this is refused. It can't be restored after this. It asks first; without a terminal, pass --yes.

```sh
ployz trash rm [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<name>` | What to delete, as ployz trash ls names it: a Project, as shop, or one of its Environments, as shop/staging. |
| `-y, --yes` | Delete without asking. |

Needs `trash:delete`. See [environments/environments.md](../../environments/environments.md).
