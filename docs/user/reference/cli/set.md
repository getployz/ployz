---
title: ployz set
description: "Stage Setting values"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz set

Stage Setting values

```sh
ployz set [OPTIONS] <PATH=VALUE>...
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<PATH=VALUE>` | For example web.replicas=3 or web.env.LOG_LEVEL=info; the SERVICE a --patch or --from-env-file applies to; web.env.KEY or web.registryCredential for --secret. |
| `--patch <JSON>` | Set a Service's Settings from an object shaped like `get SERVICE --json` values; omitted Settings stay; - reads stdin. |
| `--secret` | Seal a value read from stdin: set web.env.KEY --secret, or set web.registryCredential --secret --username octo for a private image's token. With --from-env-file, seal every value. |
| `--registry <HOST>` | Registry the credentials are for, like ghcr.io. |
| `--username <NAME>` | Registry username for the token, like octo. |
| `--from-env-file <FILE>` | Set a Service's variables from a .env file; - reads stdin. Variables that are secret stay secret. |
| `--rename <NAME>` | Rename the variable SERVICE.env.KEY to NAME; its value moves with it, and a secret stays sealed. |
| `--update-references` | With --rename: switch the variables that reference it to the new name too. |
| `--expect <REVISION>` | Refuse unless Working State is still at this revision. |

See [services/settings.md](../../services/settings.md).
