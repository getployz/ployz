---
title: ployz mcp
description: "Serve Ployz's tools to a coding agent as MCP tools over stdio"
---

## ployz mcp

Serve Ployz's tools to a coding agent as MCP tools over stdio. They read what the Servers run, stage changes in the Environment's Patch and, with --deploys allow, deploy them signed by this computer's Device key. A deploy that removes a Service still needs a person to run ployz deploy.

```sh
ployz mcp [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--deploys <deploys>` | ask: the agent stages and a person runs ployz deploy. allow: the agent deploys too. One of `ask`, `allow`. Default `ask`. |

See [cli/overview.md](../../cli/overview.md).
