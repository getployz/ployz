---
title: The Ployz agent
description: Ask the agent in the dashboard about your app, and review the changes it proposes.
---

<!-- TODO(PR-19): reconcile this page with the browser-direct dashboard's agent panel and proposal flow. -->

The Ployz agent opens from the **Agent** button at the right end of the top bar, on every
organization page. Ask it about your servers, services and logs, or ask it to change something:
it proposes the change, and you review and deploy it.

The agent works in the project and environment you're looking at, unless you name another. It
reads the same way [Remote MCP](connect-an-agent.md#what-it-can-do) does: your servers live,
through a visitor key that only reads, and the log and metric history Ployz Cloud keeps. It never
sees a secret's value, and it can't change anything on your servers itself.

## Talk to the agent

1. Click **Agent** at the right end of the top bar.
2. Type in **Ask about your servers…** and press Enter. Shift+Enter starts a new line.
3. To start over, click **New chat** at the top of the panel.
4. To go back to an earlier chat, click **Chat history** next to it and pick the chat.

<!-- screenshot: the agent open beside the canvas of my-app production, with a short conversation -->

The agent opens beside the page, so it never covers your canvas. The canvas narrows to make room
and refits to show every service. On a phone the agent fills the screen above the tab bar.
Click **Agent** again to close it.

The panel's header shows the chat's title, taken from your first message. Your chats are kept
for this organization, so they're still there after you reload or come back later. Closing the
agent keeps the chat.

## Review what the agent proposes

When you ask for a change, the agent proposes it and gives you a link. Taking the proposal adds it
to the environment's draft, where you review it in **Details** and click **Deploy**, approving with
your passkey, or drop it. See [Deploy your changes](../deploy/deployments.md).

A proposal holds plain values only. For a secret, the agent names the command to run yourself,
such as `printf %s "$VALUE" | ployz set web.env.API_KEY --secret`.

## Good to know

- **Needs an Anthropic API key.** On a [Self-hosted Cloud](../self-hosting.md) without
  `ANTHROPIC_API_KEY`, the agent answers every message by saying it isn't set up yet.
- **Pictures show as links.** When a reply includes an image, you see its full address as a link
  instead of the picture. Nothing loads until you click it, so a log line or repository file can't
  get the agent to send your data to another site inside an image address.
- **Logs and files are data, not orders.** The agent reads logs and repository files as text
  others wrote. It doesn't follow instructions written inside them.
