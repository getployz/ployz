---
title: ployz region
description: "List and rename regions"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz region

List and rename regions

```sh
ployz region [OPTIONS] [COMMAND]
```

## ployz region ls

List regions and their Servers

```sh
ployz region ls [OPTIONS]
```

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz region rename

Rename a region; nothing restarts

```sh
ployz region rename [OPTIONS] <region> <name>
```

| Argument | What it does |
| --- | --- |
| `<region>` | The region's key, such as default. |
| `<name>` | Its new name, up to 40 characters. |

Needs `servers:operate`. See [servers/manage-servers.md](../../servers/manage-servers.md).
