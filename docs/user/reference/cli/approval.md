---
title: ployz approval
description: "List, approve, deny and follow requests waiting for a person's approval"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz approval

List, approve, deny and follow requests waiting for a person's approval

```sh
ployz approval [OPTIONS] [COMMAND]
```

## ployz approval approve

Approve a proposal with this computer's device key, which starts its first step. It shows each step and what it destroys and asks first; without a terminal, pass --yes.

```sh
ployz approval approve [OPTIONS] <proposal>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<proposal>` | The proposal's ID, from ployz approval ls. |
| `-y, --yes` | Approve without asking. |

Needs `approvals:answer`. See [account/organizations.md](../../account/organizations.md).

## ployz approval wait

Wait for a person to approve a request that stopped at its link, such as a deploy run with --no-wait or a removal an agent asked for. A deploy is then followed as deploy does; anything else runs in Ployz Cloud. Only the sign-in or token that asked can wait on it.

```sh
ployz approval wait [OPTIONS] <id>
```

| Argument | What it does |
| --- | --- |
| `<id>` | The approval's ID, from the command that printed its link. |

See [cli/overview.md](../../cli/overview.md).

## ployz approval ls

List the proposals waiting for a person's approval, newest first

```sh
ployz approval ls [OPTIONS]
```

```text
Examples:
  ployz approval ls
```

Needs `approvals:answer`.

## ployz approval show

Show one proposal: who asked, where, each step and what it destroys, and whether it still waits

```sh
ployz approval show [OPTIONS] <PROPOSAL>
```

| Argument | What it does |
| --- | --- |
| `<PROPOSAL>` | The proposal's ID, from ployz approval ls. |

```text
Examples:
  ployz approval show 0b6f…
```

Needs `approvals:answer`.

## ployz approval deny

Deny a proposal so nothing in it runs. The agent that asked sees the reason

```sh
ployz approval deny [OPTIONS] <PROPOSAL>
```

| Argument | What it does |
| --- | --- |
| `<PROPOSAL>` | The proposal's ID, from ployz approval ls. |
| `--reason <REASON>` | Why, for the agent that asked. |

```text
Examples:
  ployz approval deny 0b6f…
  ployz approval deny 0b6f… --reason "Deploy staging first"
```

Needs `approvals:answer`.
