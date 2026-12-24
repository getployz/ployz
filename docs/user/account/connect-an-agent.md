---
title: Connect an agent to Ployz Cloud
description: Give claude.ai, ChatGPT or another MCP app the Ployz tools through Remote MCP, with no CLI or token to install.
---

A chat app that speaks MCP, such as claude.ai or ChatGPT, can use the Ployz tools through **Remote MCP**. You add one link,
sign in once in your browser, and pick the agent's organization.

On a [Self-hosted Cloud](../self-hosting.md), use your own https address instead of
`https://ployz.dev`, such as `https://cloud.example.com/mcp`.

A coding agent on your computer, such as Claude Code or Codex, should use **Local MCP**,
[`ployz mcp`](../cli/overview.md#give-the-agent-ployz-tools), instead. It reads your servers
directly, while **Remote MCP** reads through Ployz Cloud; see
[Deploy with AI agents](deploy-with-ai-agents.md).

## Connect

1. Add `https://ployz.dev/mcp` to your app as a remote MCP server. Look for **Add custom
   connector** or **Remote MCP server** and paste the link.
2. The app opens Ployz in your browser. Sign in if you aren't already.
3. Check that you recognize **Returns to**, where your approval goes, and **From**, the domain that
   serves the app's connection details, when the page shows it. An app can pick any name.
4. Pick the **Organization** the agent works in and click **Allow**. The one you're working in now
   is picked to start with.

<!-- screenshot: the Connect an agent to Ployz page with the Organization picker -->

The agent now acts as you there. To use another, connect again and pick it.

## What it can do

The agent reads your servers live: which servers you have, what each service runs, and a
service's latest logs, with every variable value scrubbed. It also reads the log and metric
history Ployz Cloud keeps.

It can [restart, stop and start](../services/services.md#restart-stop-or-open-a-shell) a service.
Once you signed an [automatic deploy rule](../builds/overview.md) for a service's branch, it can
ship that branch's newest commit and say how that went. Anything else it can only propose.

To read your servers, Ployz Cloud uses a visitor key that only reads. Your servers trust it once
you run the command under **Organization → Agents** on an
[approved device](../servers/devices-and-keys.md#what-needs-an-approved-device):

```sh
ployz key add --visitor <KEY>
```

The key reads for 29 days, then stops. Until you trust one, or once it lapses, the agent reads
only the history in Ployz Cloud. `ployz key rm <KEY>` stops it at once.

## Why the agent calls a tool

Every tool takes an `intent`: a short sentence on the goal the call serves, such as "Check why the
web service is down". A call without one is refused, and the agent tries again with a reason.
The tool never sees the `intent`.

Ployz keeps the reason, the tool's name, how long it took and whether it worked, so the team can
see what agents are trying to do and where they get stuck. It never keeps what you or the agent
put in the call, or what came back. Agents are asked to describe people by role and to leave out
personal details, and Ployz removes email addresses, phone numbers and keys it recognizes from
the reason before it keeps it.

The [Ployz agent](agent-sidebar.md) in the dashboard works the same way.

## Send feedback

The agent also has a `send_feedback` tool. It takes a `type`, one of `missing_capability` (something
the work needed that Ployz can't do), `issue`, `praise` or `other`, a `message`, and optionally a
`sentiment`. It needs no `intent`, answers "Thanks. The Ployz team reads this." and changes nothing
in your organization. A Self-hosted Cloud sends neither the feedback nor the calls' reasons anywhere.

## Review what the agent proposes

The agent can propose a new service or a change to any setting, but it can't stage or deploy the
change. You get a link to review it. The proposal waits under **Drafts → Proposals**: **Stage** adds it
to the environment's draft, where you [deploy it](../deploy/deployments.md) with your passkey
like your own changes, and **Drop** discards it.

A proposal never holds a secret or a volume. The agent asks you to set the secret under the
service's **Variables**, and to add a service that keeps data with
[its volume](../services/volumes.md) yourself. To roll back, use **History**.

## Disconnect

To disconnect one agent, click **Disconnect** on its row under **Security → Connected agents**, or
run `ployz account agent rm ID` with its ID from `ployz account agent ls`. Each
agent you connected that can still use Ployz is listed there with its name, the organization and when
you allowed it. It stops at once. The next time it needs Ployz, it asks you to connect again.

Any active sign-out or session revoke disconnects your agents that no remaining signed-in browser
connected. That includes logging out of Ployz Cloud, clicking **Sign out** on a browser under
**Security**, and signing a computer's CLI out with `ployz logout` or under **Security**. So signing out of the browser you connected an agent from disconnects
that agent, even if you connected the same app from another browser too. Leaving the organization
disconnects your agents in it. The next time the agent needs Ployz, it asks you to connect again.

A lapse disconnects nothing. When your browser's sign-in runs out on its own, an agent keeps working
without you opening the dashboard, as long as it uses Ployz at least once every 30 days.
