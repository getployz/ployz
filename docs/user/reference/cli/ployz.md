---
title: CLI reference
description: "Every ployz command and flag, from the CLI itself."
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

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
| [`ployz apply`](apply.md) | Stage what ployz.ts changes in an Environment |
| [`ployz backup`](backup.md) | Back up Volumes to an S3 bucket |
| [`ployz build`](build.md) | Build one Git Service and push it to a Server that granted the build |
| [`ployz cloud`](cloud.md) | Manage Cloud |
| [`ployz completion`](completion.md) | Generate shell completion |
| [`ployz config`](config.md) | Manage Configs: folders of text files Services mount |
| [`ployz ctx`](ctx.md) | Show where commands act, or manage local contexts |
| [`ployz deploy`](deploy.md) | Deploy everything staged and follow the Deployment |
| [`ployz deployment`](deployment.md) | Read, follow, redeploy, start and cancel Deployments |
| [`ployz device`](device.md) | Approve the devices that can exec and port-forward |
| [`ployz diff`](diff.md) | Show staged Service, Volume and Config changes |
| [`ployz discard`](discard.md) | Undo staged Service, Volume, Config or Setting changes |
| [`ployz docs`](docs.md) | Search the Ployz docs, or print a page |
| [`ployz domain`](domain.md) | Manage public domains |
| [`ployz env`](env.md) | Manage Environments |
| [`ployz events`](events.md) | Show recent deploys, crashes, healthchecks and Servers joining or leaving |
| [`ployz exec`](exec.md) | Run a command in a Service's container |
| [`ployz explain`](explain.md) | Describe one Setting with an example |
| [`ployz get`](get.md) | Show Settings: every Service, one Service, or one Setting |
| [`ployz github`](github.md) | Connect GitHub so Services can build your repositories |
| [`ployz ingress`](ingress.md) | Show which Doors each Server opens for web traffic |
| [`ployz init`](init.md) | Write ployz.ts from an Environment as it stands |
| [`ployz history`](history.md) | Show saved versions to undo or roll back to |
| [`ployz key`](key.md) | Make and manage the keys CI and agents deploy with, or trust an install command's key |
| [`ployz link`](link.md) | Link this directory to a Project and Environment |
| [`ployz login`](login.md) | Sign this device in to Ployz Cloud and approve it on your servers |
| [`ployz logout`](logout.md) | End this device's Ployz Cloud sign-in |
| [`ployz logs`](logs.md) | Show Service logs; every Service of the Environment when none is named |
| [`ployz mcp`](mcp.md) | Serve the agent tools to a coding agent as MCP tools over stdio |
| [`ployz metrics`](metrics.md) | Show CPU, memory, network and disk for Services or a Server |
| [`ployz open`](open.md) | Open a domain behind a Ployz login with no user header, signed in with this computer's device key |
| [`ployz plan`](plan.md) | Show what ployz.ts changes in an Environment |
| [`ployz permissions`](permissions.md) | Show what you may do, what asks someone first and what's refused, and the rule behind each |
| [`ployz preview`](preview.md) | List, deploy and close pull request previews |
| [`ployz private-access`](private-access.md) | Show which Servers run the Private Access router |
| [`ployz project`](project.md) | Manage Projects |
| [`ployz ps`](ps.md) | List the Environment's containers across Servers |
| [`ployz recover`](recover.md) | Open the Sealing Key with a recovery code |
| [`ployz recovery`](recovery.md) | Back up the Sealing Key with a recovery code |
| [`ployz region`](region.md) | List and rename regions |
| [`ployz schema`](schema.md) | Print the settings catalog as JSON Schema, with every command at the root: all of it, one Service, or one Setting |
| [`ployz service`](service.md) | Manage services |
| [`ployz set`](set.md) | Stage Setting values |
| [`ployz status`](status.md) | Show who you are, where commands act, and what is staged, deploying or needs attention |
| [`ployz template`](template.md) | Browse and install application templates |
| [`ployz unset`](unset.md) | Return Settings to their defaults |
| [`ployz update`](update.md) | Stage a Service's update to its newest image or commit |
| [`ployz volume`](volume.md) | Manage Volumes |
| [`ployz server`](server.md) | Manage Servers |
| [`ployz cluster`](cluster.md) | Show the Cluster, and change its name, web traffic or Private Access |
| [`ployz trash`](trash.md) | List, restore and delete Projects and Environments in Trash |
| [`ployz uptime`](uptime.md) | Without service: every Service with an uptime check in the Environment under `services`: whether visitors reach it now (up, unreachable, or pending before its first probe), its URL, its uptime percentage over the range, and its open incident with when it opened and what the check got back. Use it to find which Services are down. With service: its uptime over the range: whether visitors reach it now, its uptime percentage, each region's latest result and last error, its response time in ms, and its incidents with what each region saw. The response time is `series`: all regions together first, then each region, one value per step of series_step_seconds from series_from (the first step starts at series_from, later ones on whole steps), at most 60 values, null where no probe passed. With service and check true: checks its public address right now from every region, waits up to about ten seconds, then answers its status and each region's verdict, HTTP answer and response time under `results`. If answered is false, results are still coming in. Changes no setting |
| [`ployz approval`](approval.md) | List, approve, deny and follow requests waiting for a person's approval |
| [`ployz account`](account.md) | Commands: notifications, session, agent |
| [`ployz analytics`](analytics.md) | Commands: show, on, goal |
| [`ployz org`](org.md) | List, make or switch Organizations |
