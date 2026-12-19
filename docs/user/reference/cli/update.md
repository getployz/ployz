---
title: ployz update
description: "Stage a Service's update to its newest image or commit"
---

## ployz update

Stage a Service's update to its newest image or commit

```sh
ployz update [OPTIONS] <service>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | The Service to update. |

See [deploy/docker-image.md](../../deploy/docker-image.md).
