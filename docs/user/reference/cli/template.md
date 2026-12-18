---
title: ployz template
description: "Browse and install application templates"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz template

Browse and install application templates

```sh
ployz template [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz template install

Stage an application template into an Environment

```sh
ployz template install [OPTIONS] [template]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<template>` | Template ID, such as n8n or postgres. |
| `--file <PATH>` | Install a TemplateSpec JSON file from PATH, or - for stdin. |
| `--variant <VARIANT>` | Which variant of the template, such as queue for n8n; the default when omitted. |
| `--name <PREFIX>` | Prefix for staged Service, Volume, and Config names. |
| `--set <KEY=VALUE>` | Set a non-secret template input; repeatable (refuses secret inputs). |
| `--secret-file <KEY=PATH>` | Read a secret template input from PATH (- for stdin); repeatable. |
| `--domain <MEMBER=generated|HOST|none>` | Override a public member's domain; repeatable. |

See [cli/templates.md](../../cli/templates.md).

## ployz template ls

List application templates

```sh
ployz template ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--kind <kind>` | List only templates or only databases. One of `template`, `database`. |

See [cli/templates.md](../../cli/templates.md).

## ployz template show

Show a template's services, volumes, public routes, and inputs

```sh
ployz template show [OPTIONS] <template>
```

| Argument | What it does |
| --- | --- |
| `<template>` | Template ID, such as n8n or postgres. |
| `--variant <VARIANT>` | Which variant of the template, such as queue for n8n; the default when omitted. |

See [cli/templates.md](../../cli/templates.md).
