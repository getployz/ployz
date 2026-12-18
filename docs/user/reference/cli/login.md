---
title: ployz login
description: "Sign this device in to Ployz Cloud and approve it on your servers"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz login

Sign this device in to Ployz Cloud and approve it on your servers. Opens one page, where you confirm the sign-in code and approve this computer with your passkey, and waits; with --json, prints the page and code at once unless --wait is given. Run again, or with --wait, to finish.

With --agent, add an agent login beside yours: an agent token and an agent key that may deploy to each --env. ployz mcp, and any command run with PLOYZ_LOGIN=agent, act as it. Calls made with it always count as an agent's, so the Environment's Agent deploys and Destructive deploys settings apply, and what they ask first waits for a person's yes.

```sh
ployz login [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--cloud-url <cloud-url>` | Cloud to sign in to [default: the pending or signed-in Cloud, else ployz.dev]. Reads `PLOYZ_CLOUD_URL`. |
| `--wait` | Wait for approval, also with --json. |
| `--agent` | Add an agent login for coding agents on this computer; calls made with it always count as an agent's. |
| `--env <ENV>` | An environment the key may deploy to; repeat for more. At least one. |
| `--service <SERVICE>` | Only this service, in the one --env. |
| `--volume <SERVICE/VOLUME>` | A volume the key's deploys may mount, in each --env; repeat for more. |
| `--name <NAME>` | What to call the key, such as the pipeline that holds it. |

```text
Examples:
  ployz login
  ployz login --agent --env staging
  PLOYZ_LOGIN=agent ployz deploy --env staging --approve link
```

See [account/security.md](../../account/security.md).
