---
title: Permissions
description: Who says yes to what in Ployz. Your own deploys are your yes, an agent's changes wait for a person, and some things only a person does.
---

One rule decides who says yes in Ployz:

- **Your own deploys are your yes.** You read what your passkey or device key signs, then
  approve it.
- **An agent's changes wait for a person.** An agent in the dashboard or through Remote MCP only
  proposes changes. One through Local MCP stages them; without Ployz Cloud, and started with
  `ployz mcp --deploys allow`, it deploys them too, except a deploy that removes a service.
- **Some things only a person does:** keys and device approvals, inviting members, billing,
  GitHub connections, emptying Trash and permanent deletes. An agent that asks for one is
  refused.
- **Interruptions just run.** Draining or upgrading a server, and stopping or restarting a
  service, never ask.

Your role and your token still decide what you can do at all. What your agents can deploy without
you is under [Deploy with AI agents](deploy-with-ai-agents.md).

## Choose what asks first

Agents ask a person first, in every organization. An agent's changes stay staged until a person
deploys them, anything [destructive](#what-counts-as-destructive) an agent does waits for a person,
and so does an agent removing or forgetting a server. No setting changes this.

## What counts as destructive

A change is destructive when it:

- removes a service or a volume;
- restores a volume, which loses the writes made since that copy;
- removes or forgets a server;
- loses a volume's data or recent writes in any other way.

Removing a domain, detaching a volume and stopping or restarting a service aren't destructive.

## What still confirms

Ployz always asks whoever runs a destructive change:

- In the dashboard, the review that lists what goes.
- In a terminal, `y`, or `--yes` ahead of time.

See [Destructive actions ask first](organizations.md#destructive-actions-ask-first) for how
each command asks.

## Who counts as an agent

- The [Ployz agent](agent-sidebar.md) in the dashboard.
- An agent through [Remote MCP](connect-an-agent.md) or Local MCP (`ployz mcp`).
- Anything signed in with [`ployz login --agent`](../cli/overview.md#log-an-agent-in), always.
- Your own `ployz` login run by a coding agent, when Ployz recognizes it.

Ployz recognizes a coding agent by the variables its harness sets, such as `CLAUDECODE`,
`CODEX_THREAD_ID` or `CURSOR_AGENT`, or by `AI_AGENT=<name>`. This is best effort: a program
running as you can hide them. To be sure an agent never signs for you, give it an agent login,
alone or through `ployz mcp`. If one of these variables leaks into your own shell, set `AI_AGENT=0` there.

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
both: **allow; ask if it destroys**. 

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

`ployz permissions` only shows and checks.

## Pick a role for each person

Everyone in an organization is an **Owner**, **Admin** or **Member**. Members deploy, stage
changes and approve requests. Admins also invite people and manage servers. Owners also manage billing. The full table is under
[Invite people](organizations.md#invite-people).

When your role can't do something, Ployz says who can, such as "Only an owner or admin of this
Organization can do this."

## Good to know

- **Nobody approves their own request.** An agent can't approve anything.
- **A shell reaches everything.** These rules guard what runs through Ployz. An admin with a
  shell on a server can still reach any environment on it.
- **Leaving ends access at once.** Leaving an organization ends your access and your tokens.
