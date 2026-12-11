---
title: Deploy with AI agents
description: Let Claude Code, Codex, Cursor or any other AI agent deploy to your servers on its own, and see why an agent's deploy waits for your approval.
---

Your own deploys go straight out. An agent's deploy waits for you, unless the agent uses **Local MCP**
and the environment is set to **Allow**. **Remote MCP** always asks.

| Who starts the deploy | What happens | To let it go out on its own |
| --- | --- | --- |
| **You**, in the CLI or the dashboard | Goes out. | |
| An agent through **Local MCP** (`ployz mcp`) | **Allow**: goes out, like yours.<br/>**Ask first** (default): asks you. | [Set the environment to **Allow**](#let-your-agent-deploy-on-its-own). |
| **CI**, with a CI key | New images, variables and start commands go out. Anything else waits. | Deploy the rest yourself. See [Deploy from CI](../cli/overview.md#deploy-from-ci). |
| An agent through **Remote MCP** (`https://ployz.dev/mcp`), such as claude.ai or ChatGPT | Always asks you. | [Switch to Local MCP](#switch-from-remote-mcp-to-local-mcp). |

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

## Switch from Remote MCP to Local MCP

Remote MCP reaches Ployz only through Ployz Cloud, so it always asks. If your agent runs on your
computer, remove `https://ployz.dev/mcp` from its MCP servers and
[add `ployz mcp`](#let-your-agent-deploy-on-its-own) instead.

Chat apps such as claude.ai and ChatGPT can only use Remote MCP. Deploy what they stage as below.

## Deploy what an agent staged

An agent's deploy that waits leaves its changes staged under its name. Open the link the agent
gives you, or the deploy under **Inbox → Needs you**: the canvas opens with **Details**, the
agent's changes grouped under its name with why they wait, like **Remote MCP can't deploy · Use
Local MCP**. Click **Deploy** as you would for your own changes, or **Discard** the agent's group.
Nothing deploys until you do.

## Why Remote MCP always asks

Your servers only run what a key you hold has signed: your passkey, your computer or a CI key.
Ployz Cloud holds none, so Remote MCP has nothing to sign with.
