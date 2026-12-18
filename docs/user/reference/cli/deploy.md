---
title: ployz deploy
description: "Deploy everything staged and follow the Deployment"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz deploy

Deploy everything staged and follow the Deployment

```sh
ployz deploy [OPTIONS] [service]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `<service>` | Deploy only these Services [default: every Service]. |
| `--plan` | Show what would deploy, whether you may deploy it here, and whether it turns on automatic deploys; run nothing. Also `--dry-run`. |
| `--latest` | Deploy these Services as last saved, at their Git branch's newest commit or what their image tag points to now. Staged changes stay staged. |
| `--skip-deploy` | Save everything staged for the next deploy instead of deploying it. |
| `--no-prune` | Keep Services running in the Environment that it doesn't hold. A deploy of every Service removes them by default. |
| `--recreate` | Replace every running container of the Services this deploy ships, even one whose settings are unchanged, so each Server admits and addresses it again. |
| `-y, --yes` | Sign every change without asking, and delete the data of any Volume this deploy deletes. Prints what it signs. |
| `--image <SERVICE=IMAGE>` | Run SERVICE from IMAGE and save it to its settings. A CI key signs this, --var and --start-command. |
| `--var <SERVICE.NAME=VALUE>` | Set a variable of SERVICE and save it to its settings. |
| `--start-command <SERVICE=COMMAND>` | Set SERVICE's start command and save it to its settings. |
| `--forget-older` | Have every server refuse a new container of an older version of what this deploy signs when it opens a secret, mounts a volume, pulls its image with a login or reaches its server. Running containers keep running. Automatic deploy rules for these services stop, and Ployz Cloud can't move or drain the containers a rule built, until you approve the rule again. |
| `--at <VERSION>` | Deploy the Service at this commit, by its SHA or first digits, or at this digest of its image, like sha256:…. Staged changes stay staged. |
| `--show-signed` | Print every detail and the exact text your key signs. |
| `--approve <HOW>` | When this deploy needs a person's yes: link prints a link they approve and waits, then deploys; none refuses. One of `link`, `none`. Default `none`. Reads `PLOYZ_APPROVE`. |
| `--no-wait` | Print the approval link and exit 4 instead of waiting for it. |
| `--message <TEXT>` | Say what this Deploy ships; shown on the Deployment. |
| `--events <FILE>` | Also write progress to FILE as NDJSON. |
| `--detach` | Return the queued Deployment at once instead of following it. |

Needs `changes:deploy`. See [deploy/deployments.md](../../deploy/deployments.md).
