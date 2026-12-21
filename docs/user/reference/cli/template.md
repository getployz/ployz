---
title: ployz template
description: "Browse and install application templates"
---

## ployz template

Browse and install application templates

```sh
ployz template [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz template install

Stage a template's services

```sh
ployz template install [OPTIONS] <template>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<template>` | Template ID, such as mysql or postgres. |

See [cli/templates.md](../../cli/templates.md).

## ployz template ls

List application templates

```sh
ployz template ls [OPTIONS]
```

See [cli/templates.md](../../cli/templates.md).

## ployz template show

Show what a template adds

```sh
ployz template show [OPTIONS] <template>
```

| Argument | What it does |
| --- | --- |
| `<template>` | Template ID, such as mysql or postgres. |

See [cli/templates.md](../../cli/templates.md).
