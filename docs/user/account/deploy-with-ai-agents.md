---
title: Deploy with AI agents
description: Let Claude Code, Codex, Cursor or any other AI agent deploy to your servers on its own, and see why an agent's deploy waits for your approval.
---

Your own deploys go straight out. An agent's deploy waits for you, unless the agent runs on your
computer through `ployz mcp` and the environment is set to **Allow**.

| Who starts the deploy | What happens | To let it go out on its own |
| --- | --- | --- |
| **You**, in the CLI or the dashboard | Goes out. | |
| **An agent on your computer**, through `ployz mcp` or the CLI | **Allow**: goes out, like yours.<br/>**Ask first** (default): asks you. | [Set the environment to **Allow**](#let-your-agent-deploy-on-its-own). |
| **CI**, with a CI key | New images, variables and start commands go out. Anything else waits. | Deploy the rest yourself. See [Deploy from CI](../cli/overview.md#deploy-from-ci). |
| **An agent connected by link**, such as claude.ai or ChatGPT | Always waits. | [Use `ployz mcp` instead](#switch-a-linked-agent-to-ployz-mcp). |

Attaching a volume's existing data always waits for you. So does deleting something, unless the
environment's **Destructive deploys** is also **Allow**.

## Let your agent deploy on its own

1. Sign in on the computer the agent runs on with `ployz login`.
2. In your agent, add an MCP server with the command `ployz mcp`.
3. Set the environment's **Agent deploys** to **Allow** under **Settings → Approvals**, or run:

   ```sh
   ployz env asks staging --agent-deploys allow
   ```

The agent now deploys to that environment like you do. Every other environment still asks.

## Switch a linked agent to `ployz mcp`

An agent you added with the link `https://ployz.dev/mcp` reaches Ployz only through Ployz Cloud,
so its deploys always wait. If it runs on your computer, remove that link from its MCP servers
and [add `ployz mcp`](#let-your-agent-deploy-on-its-own) instead.

Chat apps such as claude.ai and ChatGPT can only connect by link. Approve their deploys as below.

## Approve a deploy that waits

Open it in the agent's app, from the link the agent gives you, or under **Inbox → Needs you**.
Click **Deploy** or **Deny**. Nothing deploys until you do.

## Why linked agents always wait

Your servers only run what a key you hold has signed: your passkey, your computer or a CI key.
Ployz Cloud holds none, so an agent that reaches Ployz only through Cloud has nothing to sign
with.
