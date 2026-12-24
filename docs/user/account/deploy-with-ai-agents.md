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
| An agent through **Local MCP** (`ployz mcp`) | Signed in to Ployz Cloud, proposes. Without Cloud, stages, and with `--deploys allow` deploys too, signed by your computer's key. |
| An agent through **Remote MCP** (`https://ployz.dev/mcp`), such as claude.ai or ChatGPT | Proposes, and you review and deploy. Ships new code only under an [automatic deploy rule](../builds/overview.md) you signed. |

A deploy that removes a service, and any change staged in Ployz Cloud, always waits for a person
at a terminal or in the dashboard.

## Let your agent deploy on its own

On a computer that reaches your servers without Ployz Cloud, through a
[context](../cli/overview.md#sign-in), add an MCP server with the command
`ployz mcp --deploys allow`. The agent then deploys the changes it stages on this computer,
signed by this computer's device key. Signed in to Ployz Cloud, what it stages becomes a proposal
you deploy. See
[Give the agent Ployz tools](../cli/overview.md#give-the-agent-ployz-tools).

## Deploy what an agent proposed

Open the link the agent gives you, or **Drafts → Proposals**. **Stage** takes the proposal into
the environment's draft; then click **Deploy** in its bottom bar, as you would for your own
changes. Nothing deploys until you
do. See [Deploy your changes](../deploy/deployments.md).

## Why Remote MCP can't deploy a change

Your servers only run what a key you hold has signed: your passkey or your computer's device key.
Ployz Cloud holds none of them, so Remote MCP can restart what already runs or ship a branch whose
rule you signed, but nothing else.
