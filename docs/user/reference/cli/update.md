---
title: ployz update
description: "Stage a Service's update to its newest image or commit"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz update

Stage a Service's update to its newest image or commit

```sh
ployz update [OPTIONS] <service>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<service>` | The Service to update. |
| `--expect <REVISION>` | Refuse unless Working State is still at this revision. |

See [deploy/docker-image.md](../../deploy/docker-image.md).
