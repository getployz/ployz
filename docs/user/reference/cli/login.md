---
title: ployz login
description: "Sign this device in to Ployz Cloud and approve it on your servers"
---

## ployz login

Sign this device in to Ployz Cloud and approve it on your servers. Opens one page, where you confirm the sign-in code and approve this computer with your passkey, and waits; with --json, prints the page and code at once unless --wait is given. Run again, or with --wait, to finish.

```sh
ployz login [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--cloud-url <cloud-url>` | Cloud to sign in to [default: the pending or signed-in Cloud, else ployz.dev]. Reads `PLOYZ_CLOUD_URL`. |
| `--wait` | Wait for approval, also with --json. |

```text
Examples:
  ployz login
  ployz login --wait
```

See [account/security.md](../../account/security.md).
