---
title: ployz permissions
description: "Show what you may do, what asks someone first and what's refused, and the rule behind each"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz permissions

Show what you may do, what asks someone first and what's refused, and the rule behind each

```sh
ployz permissions [OPTIONS] [COMMAND]
```

```text
Examples:
  ployz permissions --env production
  ployz permissions --as agent --env production
  ployz permissions check deploy --env production
```

See [account/permissions.md](../../account/permissions.md).

## ployz permissions check

Answer one action without running it: exit 0 when allowed, 4 when it asks first, 5 when refused

```sh
ployz permissions check [OPTIONS] <action>
```

| Argument | What it does |
| --- | --- |
| `<action>` | An action from ployz permissions, e.g. deploy or servers:remove. |
| `--destroys` | Answer for a change that destroys something, such as a deploy that drops a service. |

See [account/permissions.md](../../account/permissions.md).
