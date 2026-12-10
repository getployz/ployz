---
title: Who can deploy
description: Which deploys go straight out, and which wait for you to approve them.
---

Every deploy either **goes straight out** or **waits for you**. It depends on who started it.

```mermaid
flowchart LR
  you["You"] --> go(["Goes straight out"])
  allow["Your agent through ployz mcp<br/>set to Allow"] --> go
  ci["CI"] --> go
  ask["Your agent through ployz mcp<br/>set to Ask first"] --> wait(["Waits for you"])
  cloud["An agent connected by link"] --> wait
```

**Deleting something** and **attaching a volume's existing data** always wait for you, whoever started the deploy.

## You

Your deploys go straight out, from the CLI or the dashboard.

## Your agent through `ployz mcp`

For Claude Code, Codex, Cursor, Devin and other agents on your computer. Give the agent the Ployz tools on a computer you've signed in on:

```sh
ployz login
claude mcp add -s user ployz -- ployz mcp
```

Then pick what it may do in each environment, under **Settings → Approvals → Agent deploys**:

- **Allow:** the agent's new images, variables and start commands go straight out. Anything else waits for you.
- **Ask first** (default): every deploy waits for you. You answer in the agent's app, or from a link.

## CI

A CI key ships new images, variables and start commands to its environment without asking. Anything else waits for you. See [Deploy from CI](../cli/overview.md#deploy-from-ci).

## An agent connected by link

Chat apps like claude.ai and ChatGPT connect with the link `https://ployz.dev/mcp`. Their deploys always wait for you. If you connected a coding agent on your computer this way, switch it to `ployz mcp` and its deploys follow your setting instead. For Claude Code:

```sh
claude mcp remove ployz && claude mcp add -s user ployz -- ployz mcp
```

## Why deploys wait

Ployz Cloud never holds a key to your servers. Your servers only run what a key you control has signed: your passkey, your computer, or a CI key. So even if Ployz Cloud were breached, nobody could deploy to your servers without you.

An agent connected by link only talks to Ployz Cloud, so there's nothing that can sign for it, and you sign instead. An agent through `ployz mcp` runs on your computer and signs with its key, within what you allow.

## Approving a deploy that waits

You'll find it in the agent's app, at the link it gives you, or under **Inbox → Needs you**. Click **Deploy** or **Deny**. Nothing deploys until you do.
