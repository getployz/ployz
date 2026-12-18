---
title: ployz cloud
description: "Manage Cloud"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz cloud

Manage Cloud

```sh
ployz cloud [OPTIONS] [COMMAND]
```

## ployz cloud reset

Give up your Organization's founding that never finished, so the next ployz server add founds the Cluster again. Stop or erase the founding Server first. Needs `ployz login`.

```sh
ployz cloud reset [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `-y, --yes` | Confirm the founding Server is stopped or erased. |
