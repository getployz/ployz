---
title: Connect an agent to Ployz Cloud
description: Give claude.ai, ChatGPT or another MCP app the Ployz tools through Remote MCP, with no CLI or token to install.
---

A chat app that speaks MCP, such as claude.ai or ChatGPT, can use the Ployz tools straight from Ployz Cloud through **Remote MCP**. You add one link,
sign in once in your browser, and pick the organization the agent works in. Nothing to install on
your computer, and no token to copy.

On a [Self-hosted Cloud](../self-hosting.md), use your own https address instead of
`https://ployz.dev`, such as `https://cloud.example.com/mcp`.

A coding agent on your computer, such as Claude Code or Codex, should use **Local MCP**,
[`ployz mcp`](../cli/overview.md#give-the-agent-ployz-tools), instead. It can deploy on its own,
while **Remote MCP** always asks you; see
[Deploy with AI agents](deploy-with-ai-agents.md#switch-from-remote-mcp-to-local-mcp).

## Connect

1. Add `https://ployz.dev/mcp` to your app as a remote MCP server. Look for **Add custom
   connector** or **Remote MCP server** and paste the link.
2. The app opens Ployz in your browser. Sign in if you aren't already.
3. Check that you recognize **Returns to**, where your approval goes, and **From**, the domain that
   serves the app's connection details, when the page shows it. An app can pick any name.
4. Pick the **Organization** the agent works in and click **Allow**. The one you're working in now
   is picked to start with.

<!-- screenshot: the Connect an agent to Ployz page with the Organization picker -->

The agent now acts as you in that organization. To use another organization, connect again and
pick it.

## What it can do

The same tools as the [Ployz agent](agent-sidebar.md) in the dashboard. It can create projects,
change services, configs, volumes and domains, save and deploy, follow and redeploy
deployments, and work on your servers and volumes. Tell it which project and environment to
work in. After a `git push`, it can wait for the deployment that push starts by naming the
commit's full SHA.

If a reply gets lost, the agent can resend a write without running it twice, as long as it sends
the same `request_key` (or `x-ployz-request-key` header) both times. A tool that takes a
`request_key`, such as deploy or a server or volume action, refuses a call without one and runs
nothing, so a resend can never start a second run.

## Why the agent calls a tool

Every tool takes an `intent`: a short sentence on the goal the call serves, such as "Check why the
web service is down". A call without one is refused with "Say why you are calling this tool.
Send `intent`, a short sentence on the goal this call serves." The agent sees that and tries again
with a reason. The tool never sees the `intent`, and it is not part of the call's inputs.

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

## Deploy what the agent staged

The agent holds no key, so a deploy that changes a service doesn't run on its own. Its changes stay
staged under its name, and the agent gets a link to pass you, like **Staged 2 changes in
shop/production. Not deployed: Remote MCP can't deploy. A person deploys them from …**. To let an
agent deploy on its own, see [Deploy with AI agents](deploy-with-ai-agents.md).

1. Open the link, or the deploy waiting under **Needs you** in the **Inbox**. Either opens the
   environment's canvas with **Details** open, the agent's changes grouped under its name.
2. Click **Deploy**, as for your own changes, or **Discard** the agent's group.
3. The agent picks up where the deploy stands and carries on. It follows the deploy with its
   `approvals` tool, which answers with the deployment's number and how it went once you deploy,
   or that you discarded its changes. Calling the deploy again with the same `request_key`
   answers the same way.

The agent can't pick an older commit to deploy for you. It tells you to choose **Deploy a
version…** from the service's **Source** menu instead. See
[Deploy a specific commit](../deploy/github.md#deploy-a-specific-commit).

Starting, stopping or restarting a service, and draining or upgrading a server, run without
asking. Anything [destructive](permissions.md#what-counts-as-destructive), such as a save that
removes a service, restoring a volume or removing a server, waits on a link to a proposal you
approve with your passkey. Where
the environment's **Destructive deploys**, or for a server the organization's **Server
removals**, is **Allow**, the call comes back once with what it destroys instead, and runs when
the agent repeats it with the yes Ployz handed back.

What only a person does, such as changing those settings, managing members or keys, or
connecting GitHub, is refused. The agent tells you it needs a person and where to do it: in Ployz
Cloud, or the `ployz` command when there is one. None of this waits in an
[Agent sandbox](try-without-an-account.md) nobody has claimed yet.

## Restart several services at once

The agent can also plan several service restarts, stops and starts as one proposal. You approve it once in the dashboard with your passkey, and the steps run in order. As with a deploy, the
agent asks you to open the proposal, or passes you its link. See
[Ployz agent](agent-sidebar.md#approve-several-steps-at-once) for the card.

The agent never holds your approval. It can't approve a link or a proposal, and what you sign in
the browser never reaches it.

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
