---
title: ployz ctx
description: "Show where commands act, or manage local contexts"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz ctx

Show where commands act, or manage local contexts

```sh
ployz ctx [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

See [cli/overview.md](../../cli/overview.md).

## ployz ctx ls

List contexts

```sh
ployz ctx ls [OPTIONS]
```

## ployz ctx rm

Remove a local context

```sh
ployz ctx rm [OPTIONS] <context-name>
```

| Argument | What it does |
| --- | --- |
| `<context-name>` | The context to remove. |

## ployz ctx use

Select a context and optionally its default connection

```sh
ployz ctx use [OPTIONS] [context-name]
```

| Argument | What it does |
| --- | --- |
| `<context-name>` | The context to select; the current one when omitted. |
| `--connection <connection>` | Connection label or 1-based index in the selected context. |

See [cli/overview.md](../../cli/overview.md).
