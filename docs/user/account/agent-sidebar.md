---
title: The Ployz agent
description: Ask the agent in the dashboard how Ployz works, or about your uptime, analytics and members.
---

The Ployz agent opens from the **Agent** button at the right end of the top bar, on every
organization page. Ask it how Ployz works, or about the [uptime](../observe/uptime.md),
[analytics](../observe/analytics.md) and members Ployz Cloud keeps. It works in the project and
environment you're looking at, unless you name another.

In this release it can't read your servers or logs, or propose or deploy a change. For that,
connect your own agent through [Remote MCP](connect-an-agent.md).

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

## Good to know

- **Needs an Anthropic API key.** On a [Self-hosted Cloud](../self-hosting.md) without
  `ANTHROPIC_API_KEY`, the agent answers every message by saying it isn't set up yet.
- **Pictures show as links.** When a reply includes an image, you see its full address as a link
  instead of the picture. Nothing loads until you click it.
