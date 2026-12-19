---
title: Deploy with AI agents
description: Let Claude Code, Codex, Cursor or any other AI agent stage and deploy changes, and see what waits for you.
---

An agent stages changes, and you deploy them. A coding agent on your computer can deploy too,
if you start it that way. A chat app reaches Ployz only through Ployz Cloud, so it proposes
changes for you to review.

| Who starts the deploy | What happens |
| --- | --- |
| **You**, in the CLI or the dashboard | Goes out once you approve it. |
| An agent through **Local MCP** (`ployz mcp`) | Stages. With `ployz mcp --deploys allow`, it deploys too, signed by your computer's key. |
| An agent through **Remote MCP** (`https://ployz.dev/mcp`), such as claude.ai or ChatGPT | Proposes. You review and deploy. |

A deploy that removes a service, and any change staged in Ployz Cloud, always waits for a person
at a terminal or in the dashboard.

## Let your agent deploy on its own

1. Sign in on the computer the agent runs on with `ployz login`.
2. In your agent, add an MCP server with the command `ployz mcp --deploys allow`.

The agent now deploys the changes it stages on this computer, signed by this computer's device
key. Without `--deploys allow`, it stages them and you run `ployz deploy`. See
[Give the agent Ployz tools](../cli/overview.md#give-the-agent-ployz-tools).

## Deploy what an agent proposed

Open the link the agent gives you. Take the proposal into the environment's draft, review it in
**Details**, and click **Deploy** as you would for your own changes. Nothing deploys until you
do. See [Deploy your changes](../deploy/deployments.md).

## Why Remote MCP never deploys

Your servers only run what a key you hold has signed: your passkey or your computer's device key.
Ployz Cloud holds none of them, so Remote MCP has nothing to sign with, and its key only reads.
