---
title: CLI reference
description: "Every ployz command and flag, from the CLI itself."
---

Every `ployz` command, with its flags. The [CLI guide](../../cli/overview.md) shows how to install, sign in and script it.

Every command takes these flags:

| Argument | What it does |
| --- | --- |
| `--connect <connect>` | Reach the Servers through this connection instead of Cloud or a context. Reads `PLOYZ_CONNECT`. |
| `--ssh-timeout <SECONDS>` | SSH setup timeout in seconds. Management commands use noninteractive authentication. server add at a terminal times only the network connection, so you can answer ssh and sudo. Without a terminal, or with --yes, it never asks and must log in within three times this. The installer has no deadline. Default `20`. |
| `-c, --context <context>` | Act through this local context instead of the current one. |
| `--json` | Print the result as one JSON object on stdout; streams print one per line. A coding agent gets JSON without asking. |
| `--color <WHEN>` | When to color output; overrides NO_COLOR and CLICOLOR. One of `auto`, `always`, `never`. Default `auto`. |
| `--why <REASON>` | Why you are running this: the goal the command serves. Required when a coding agent runs ployz. |

| Command | What it does |
| --- | --- |
| [`ployz account`](account.md) | Commands: notifications, session, agent |
| [`ployz analytics`](analytics.md) | Commands: show, on, goal |
| [`ployz apply`](apply.md) | Stage what makes an Environment run what ployz.ts declares; ployz deploy ships it |
| [`ployz approval`](approval.md) | Follow requests waiting for a person's approval |
| [`ployz backup`](backup.md) | Back up Volumes to your S3 buckets |
| [`ployz build`](build.md) | Build one Git Service and push it to a Server that granted the build |
| [`ployz cloud`](cloud.md) | Manage Cloud |
| [`ployz cluster`](cluster.md) | Show the Cluster, and change its name, web traffic or Private Access |
| [`ployz completion`](completion.md) | Generate shell completion |
| [`ployz config`](config.md) | Manage a Service's config files: text files mounted read-only in its containers |
| [`ployz ctx`](ctx.md) | Show where commands act, or manage local contexts |
| [`ployz deploy`](deploy.md) | Deploy what is staged, with newer images for tags |
| [`ployz deployment`](deployment.md) | Read, follow, redeploy, start and cancel Deployments |
| [`ployz device`](device.md) | Approve the devices that can exec and port-forward |
| [`ployz diff`](diff.md) | Show what is staged against what the Servers run, and what no longer lands |
| [`ployz discard`](discard.md) | Drop staged changes: everything, or one Service's |
| [`ployz docs`](docs.md) | Search the Ployz docs, or print a page |
| [`ployz domain`](domain.md) | Manage public domains |
| [`ployz env`](env.md) | Manage Environments |
| [`ployz events`](events.md) | Show recent deploys, crashes, healthchecks and Servers joining or leaving |
| [`ployz exec`](exec.md) | Run a command in a Service's container |
| [`ployz explain`](explain.md) | Describe one Setting with an example |
| [`ployz get`](get.md) | Show Services as the Servers run them, with staged changes on top |
| [`ployz github`](github.md) | Connect GitHub so Services can build your repositories |
| [`ployz history`](history.md) | Show the versions each Service's Servers keep, to roll back to |
| [`ployz ingress`](ingress.md) | Show which Doors each Server opens for web traffic |
| [`ployz init`](init.md) | Write ployz.ts from an Environment as it stands |
| [`ployz key`](key.md) | Manage the keys agents deploy with, or trust a browser, visitor or install command's key |
| [`ployz link`](link.md) | Link this directory to a Project and Environment |
| [`ployz login`](login.md) | Sign this device in to Ployz Cloud and approve it on your servers |
| [`ployz logout`](logout.md) | End this device's Ployz Cloud sign-in |
| [`ployz logs`](logs.md) | Show Service logs; every Service of the Environment when none is named |
| [`ployz mcp`](mcp.md) | Serve Ployz's tools to a coding agent as MCP tools over stdio |
| [`ployz metrics`](metrics.md) | Show CPU, memory, network and disk for Services or a Server |
| [`ployz open`](open.md) | Open a domain behind a Ployz login with no user header, signed in with this computer's device key |
| [`ployz org`](org.md) | List, make or switch Organizations |
| [`ployz permissions`](permissions.md) | Show what you may do, what asks someone first and what's refused, and the rule behind each |
| [`ployz plan`](plan.md) | Show what makes an Environment run what ployz.ts declares |
| [`ployz preview`](preview.md) | List, deploy and close pull request previews |
| [`ployz private-access`](private-access.md) | Show which Servers run the Private Access router |
| [`ployz project`](project.md) | Manage Projects |
| [`ployz ps`](ps.md) | List the Environment's containers across Servers |
| [`ployz recover`](recover.md) | Open the Sealing Key with a recovery code |
| [`ployz recovery`](recovery.md) | Back up the Sealing Key with a recovery code |
| [`ployz region`](region.md) | List and rename regions |
| [`ployz registry`](registry.md) | Save the logins your Servers pull private images with |
| [`ployz schema`](schema.md) | Print every command as JSON |
| [`ployz server`](server.md) | Manage Servers |
| [`ployz service`](service.md) | Manage services |
| [`ployz set`](set.md) | Stage Setting values; ployz deploy ships them |
| [`ployz status`](status.md) | Show who you are, where commands act, and this host's Machine |
| [`ployz template`](template.md) | Browse and install application templates |
| [`ployz trash`](trash.md) | List, restore and delete Projects and Environments in Trash |
| [`ployz unset`](unset.md) | Stage removing a variable, or a start command or entrypoint back to the image's |
| [`ployz update`](update.md) | Deploy the newest image of each tag the Services run, leaving staged changes staged |
| [`ployz uptime`](uptime.md) | Without service: every Service with an uptime check in the Environment under `services`: whether visitors reach it now (up, unreachable, or pending before its first probe), its URL, its uptime percentage over the range, and its open incident with when it opened and what the check got back |
| [`ployz volume`](volume.md) | Manage Volumes |
