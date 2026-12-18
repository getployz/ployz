---
title: ployz recover
description: "Open the Sealing Key with a recovery code"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz recover

Opens this computer's recovery copy when it holds one for the key the Server awaits. Otherwise asks for the recovery code without echoing it, or reads it from stdin with --code-stdin, and hands it to the Server's daemon. Runs on the Server or over --connect; never through Cloud.

```sh
ployz recover [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--code-stdin` | Read the recovery code from stdin; with --bucket, the access key ID, the secret access key and the code, one per line. |
| `--bucket <URL>` | Read the Sealing Key's copy from this bucket, as https://<endpoint>/<bucket>. |
| `--bucket-region <bucket-region>` | The bucket's region. Default `auto`. |

See [servers/recovery-code.md](../../servers/recovery-code.md).
