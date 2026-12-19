---
title: ployz deployment
description: "Read, follow, redeploy, start and cancel Deployments"
---

## ployz deployment

Read, follow, redeploy, start and cancel Deployments

```sh
ployz deployment [OPTIONS] [COMMAND]
```

## ployz deployment cancel

Cancel a Deployment: a queued one never runs, a running one stops

```sh
ployz deployment cancel [OPTIONS] <id>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<id>` | The Deployment's ID, or its number in the Environment. |

Needs `changes:deploy`.

## ployz deployment follow

Follow an existing Deployment, or the one a push of a commit starts, until it ends

```sh
ployz deployment follow [OPTIONS] [id]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<id>` | The Deployment's ID, or its number in the Environment. |
| `--commit <SHA>` | Wait for the Deployment a push of this commit starts, by its full SHA, then follow it. |

See [cli/overview.md](../../cli/overview.md).

## ployz deployment ls

List Deployments, newest first

```sh
ployz deployment ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--limit <limit>` | At most this many, 1-100 [default: 20]. |
| `--cursor <cursor>` | The next_cursor of the previous page. |
| `--service <SERVICE>` | Only Deployments that ship this Service. |

See [cli/overview.md](../../cli/overview.md).

## ployz deployment redeploy

Deploy an ended Deployment's commit and settings again, and follow it. Redeploying one older than a Deployment that ran rolls that back until the next deploy, so it asks first. On Servers that enforce Device approval it also asks you to approve each commit. A rollback that deletes Volume data asks too. --yes skips every ask. Outside a terminal without --yes it fails with confirmation_required. When Ployz Cloud asks a person to approve it, --approve link waits for their yes.

```sh
ployz deployment redeploy [OPTIONS] <id>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--events <FILE>` | Also write progress to FILE as NDJSON. |
| `--detach` | Return the queued Deployment at once instead of following it. |
| `<id>` | The Deployment's ID, or its number in the Environment. |
| `-y, --yes` | Roll back, approve the commits and delete Volume data without asking. |
| `--approve <HOW>` | When this deploy needs a person's yes: link prints a link they approve and waits, then deploys; none refuses. One of `link`, `none`. Default `none`. Reads `PLOYZ_APPROVE`. |
| `--no-wait` | Print the approval link and exit 4 instead of waiting for it. |

Needs `changes:deploy`. See [cli/overview.md](../../cli/overview.md).

## ployz deployment show

Show a Deployment with its Deploy Preview and Node Outcomes

```sh
ployz deployment show [OPTIONS] <id>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<id>` | The Deployment's ID, or its number in the Environment. |

See [troubleshooting/deployments.md](../../troubleshooting/deployments.md).

## ployz deployment start

Hand a queued Deployment to a runner now, and follow it

```sh
ployz deployment start [OPTIONS] <id>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--events <FILE>` | Also write progress to FILE as NDJSON. |
| `--detach` | Return the queued Deployment at once instead of following it. |
| `<id>` | The Deployment's ID, or its number in the Environment. |

Needs `changes:deploy`.
