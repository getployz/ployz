---
title: Who can deploy
description: Which deploys go straight out, and which wait for you to approve them.
---

Every deploy either **goes straight out** or **waits for you**. It depends on who started it.

```mermaid
flowchart LR
  you["You"] --> go(["Goes straight out"])
  allow["Your agent<br/>set to Allow"] --> go
  ci["CI"] --> go
  ask["Your agent<br/>set to Ask first"] --> wait(["Waits for you"])
  cloud["An agent in the cloud"] --> wait
```

**Deleting something** and **attaching a volume's existing data** always wait for you, whoever started the deploy.

## You

Your deploys go straight out, from the CLI or the dashboard.

## An agent on your computer

Give the agent the Ployz tools on a computer you've signed in on:

```sh
ployz login
claude mcp add -s user ployz -- ployz mcp
```

Then pick what it may do in each environment, under **Settings → Approvals → Agent deploys**:

- **Allow:** the agent's new images, variables and start commands go straight out. Anything else waits for you.
- **Ask first** (default): every deploy waits for you. You answer in the agent's app, or from a link.

## CI

A CI key ships new images, variables and start commands to its environment without asking. Anything else waits for you. See [Deploy from CI](../cli/overview.md#deploy-from-ci).

## An agent in the cloud

The Ployz agent in the dashboard and agents connected by link, like claude.ai, can't deploy by themselves. Their deploys always wait for you. To let one deploy on its own, run it on your computer with `ployz mcp` instead.

## Approving a deploy that waits

You'll find it in the agent's app, at the link it gives you, or under **Inbox → Needs you**. Click **Deploy** or **Deny**. Nothing deploys until you do.
