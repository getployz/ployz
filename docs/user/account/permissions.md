---
title: Permissions
description: Who says yes to what in Ployz. Agent deploys and destructive deploys ask first, your own deploys and CI keys don't, and some things only a person does.
---

One rule decides who says yes in Ployz:

- **Your own deploys don't ask.** Deploying is your yes.
- **A CI key's deploys don't ask.** Making the key was the yes.
- **An agent's deploys ask a person first**, and so does anything destructive an agent does.
  Your organization can switch either to **Allow**, and each environment can set its own.
- **Some things only a person does:** changing these settings, keys and device approvals,
  inviting members, billing, GitHub connections, emptying Trash and permanent deletes. An agent
  or a key that asks for one is refused.
- **An agent's team changes always ask.** Changing a member's role, removing a member and
  revoking an invite wait on a link for an owner or admin to approve them, whatever the settings
  say. A key that asks is refused.
- **Interruptions just run.** Draining or upgrading a server, and stopping or restarting a
  service, never ask.

Your role and your token still decide what you can do at all. The settings below decide only
who says yes. What your agents and CI keys can deploy without you is under
[Deploy with AI agents](deploy-with-ai-agents.md).

## Choose what asks first

Your organization has three settings, under **Organization → Permissions → Approvals**:

| Row | Ask first (default) | Allow |
| --- | --- | --- |
| **Agent deploys** | An agent's changes stay staged until a person deploys them. | An agent on your computer deploys like you do. An agent through [Remote MCP](deploy-with-ai-agents.md#switch-from-remote-mcp-to-local-mcp) still asks. |
| **Destructive deploys** | Anything [destructive](#what-counts-as-destructive) an agent does waits for a person. | The agent confirms what it destroys, then it runs. |
| **Server removals** | An agent removing or forgetting a server waits for a person. | The agent confirms which server goes, then it runs if its `ployz` is on an approved device, which signs the removal. Otherwise it still waits for a person. |

Every environment follows the organization's **Agent deploys** and **Destructive deploys** until
it sets its own, under **Approvals** when you click it in **Settings**. There each row shows what it
follows, such as **Ask first (organization)**, and you can pick **Ask first** or **Allow** for that
environment alone, or go back to following the organization. Preview environments follow the
organization too.

From the CLI, `ployz env asks` shows an environment's settings, and its flags change them:

```sh
ployz env asks production
ployz env asks staging --agent-deploys allow
ployz env asks staging --destructive-deploys organization
```

`organization` sets a row back to following the organization's. `ployz org asks` shows the
organization's three settings, and its flags change them:

```sh
ployz org asks --agent-deploys allow
ployz org asks --server-removals ask
```

Only an owner or admin can change these, and only as themselves. An agent or a key that tries is
refused.

## What counts as destructive

A change is destructive when it:

- removes a service or a volume;
- restores a volume, which loses the writes made since that copy;
- removes or forgets a server;
- loses a volume's data or recent writes in any other way.

Removing a domain, detaching a volume and stopping or restarting a service aren't destructive.

## What still confirms

The settings decide who says yes. They never drop the questions Ployz asks whoever runs the
change:

- In the dashboard, the dialog that lists what goes.
- In a terminal, `y`, or `--yes` ahead of time.
- When a deploy deletes a volume's data, the question that names each volume.
- An agent allowed to destroy gets back what the change destroys, and repeats the call with the
  yes Ployz handed it. If the change differs by then, nothing runs.

See [Destructive actions ask first](organizations.md#destructive-actions-ask-first) for how
each command asks.

## Who counts as an agent

- The [Ployz agent](agent-sidebar.md) in the dashboard.
- An agent through [Remote MCP](connect-an-agent.md) or Local MCP (`ployz mcp`).
- Anything signed in with [`ployz login --agent`](../cli/overview.md#log-an-agent-in), always.
- Your own `ployz` login run by a coding agent, when Ployz recognizes it.

Ployz recognizes a coding agent by the variables its harness sets, such as `CLAUDECODE`,
`CODEX_THREAD_ID` or `CURSOR_AGENT`, or by `AI_AGENT=<name>`. This is best effort: a program
running as you can hide them. To be sure an agent's deploys ask, give it an agent login, alone
or through `ployz mcp`. If one of these variables leaks into your own shell, set `AI_AGENT=0` there.

A CI key counts as a CI key, whoever runs it.

## See what you can do

`ployz permissions` asks Ployz Cloud what you may do, what asks someone first and what's refused,
and names the rule behind each answer. Cloud decides; the CLI only shows what it says.

```sh
ployz permissions --as agent --project shop --env production
```

```text
An agent acting as you, as admin, in shop/production (Agent deploys: ask first (organization), Destructive deploys: ask first (organization)):
EFFECT                      ACTION                 SOURCE
✔ allow                     changes:deploy         built-in (role:changes:deploy)
...
ask                         deploy                 built-in (agent:deploys)
allow; ask if it destroys   shut_down              built-in (change:default; agent:destroys if it destroys)
```

Without `--env`, it answers for the organization. Add `--project` when several projects have an
environment by that name. A change that gets a different answer when it destroys something shows
both: **allow; ask if it destroys**. An answer one of the settings decided shows `setting` as its
source.

Check one action before you run it, the way a script would:

```sh
ployz permissions check deploy --env production
```

It exits 0 when the action is allowed, 4 when it asks someone first, and 5 when it's refused, and
prints the rule either way. It answers for a change that destroys nothing and notes what a
destructive one gets. Add `--destroys` to answer for that instead. `--json` prints Cloud's answer
as it came.

See what someone else gets with `--as`:

- `--as agent` shows an agent acting as you.
- `--as <token ID>` shows a token from **Organization → Tokens**. Owners and admins can check any
  token in the organization; anyone else can check their own.

`ployz permissions` only shows and checks. To change what asks, use the settings above.

## Pick a role for each person

Everyone in an organization is an **Owner**, **Admin** or **Member**. Members deploy, stage
changes and approve requests. Admins also invite people, manage servers, delete projects and
change what asks first. Owners also manage billing. The full table is under
[Invite people](organizations.md#invite-people).

When your role can't do something, Ployz says who can, such as "Only an owner or admin of this
Organization can do this."

## Give CI one job

A CI key's token acts as the person who made it, narrowed to one job: it reads what they can
read, and stages and deploys changes. When the key names one environment, it deploys only
there. What it ships on its own is in [Deploy with AI agents](deploy-with-ai-agents.md).

`ployz env shutdown` needs a person, and so does a deploy that
[prunes](../deploy/deployments.md) a service running in the environment that the environment
doesn't hold. Use `ployz deploy --no-prune` to keep it. Tokens made before CI keys keep the
preset they were made with until they expire or you revoke them.

Give CI a key for the environment it ships to, with `ployz key add --ci --env ENV`. See
[Deploy from CI](../cli/overview.md#deploy-from-ci). An agent you connect with
[`ployz login --agent`](../cli/overview.md#log-an-agent-in) gets its own token, which counts as
an agent and can't approve anything.

## Good to know

- **Nobody approves their own request.** An agent can't approve anything.
- **Merges still deploy.** A merge into an environment's deploy branch deploys. Use GitHub branch
  protection to decide who can merge. See [Who can merge](../deploy/github.md#who-can-merge).
- **A shell reaches everything.** These settings guard what runs through Ployz. An admin with a
  shell on a server can still reach any environment on it.
- **Leaving ends access at once.** Leaving an organization ends your access and your tokens.
