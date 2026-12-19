---
title: ployz approval
description: "Follow requests waiting for a person's approval"
---

## ployz approval

Follow requests waiting for a person's approval

```sh
ployz approval [OPTIONS] [COMMAND]
```

## ployz approval wait

Wait for a person to approve a request that stopped at its link, such as a deploy run with --no-wait or a removal an agent asked for. A deploy is then followed as deploy does; anything else runs in Ployz Cloud. Only the sign-in or token that asked can wait on it.

```sh
ployz approval wait [OPTIONS] <id>
```

| Argument | What it does |
| --- | --- |
| `<id>` | The approval's ID, from the command that printed its link. |

See [cli/overview.md](../../cli/overview.md).
