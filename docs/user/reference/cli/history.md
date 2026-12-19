---
title: ployz history
description: "Show earlier versions to undo or roll back to"
---

## ployz history

Show earlier versions to undo or roll back to

```sh
ployz history [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `--limit <limit>` | How many of the newest versions to show [default: 50]. |

See [cli/overview.md](../../cli/overview.md).

## ployz history restore

Roll back to an earlier version's settings. Deploy to apply.

```sh
ployz history restore [OPTIONS] <revision>
```

| Argument | What it does |
| --- | --- |
| `<revision>` | The version's number, from ployz history. |
| `--preview` | Show changes and overwritten draft fields without writing. |
| `--accept-overwrite` | Accept the reviewed draft fields being overwritten. |

See [cli/overview.md](../../cli/overview.md).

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

See [cli/overview.md](../../cli/overview.md).
