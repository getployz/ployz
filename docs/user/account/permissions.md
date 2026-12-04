---
title: Permissions
description: Who can do what in Ployz, and how to check it with ployz permissions. Roles, tokens, Protected environments and who says yes, in one place.
---

Three things decide what you can do in Ployz: your role, the token you use, and whether the
environment is Protected. You get the smallest of the three. A token never does more than your
role, and a Protected environment holds some changes back even from a token that could deploy.

## See what you can do

`ployz permissions` asks Ployz Cloud what you may do, what asks someone first and what's refused,
and names the rule behind each answer. Cloud decides; the CLI only shows what it says.

```sh
ployz permissions --as agent --project shop --env production
```

```text
An agent acting as you, as owner, in shop/production (Protected):
EFFECT                      ACTION                 PLACE   SOURCE
✔ allow                     changes:deploy         -       built-in (role:changes:deploy)
✔ allow                     servers:remove         -       built-in (role:servers:remove)
...
allow; ask if it destroys   save                   -       built-in (change:default; agent:store if it destroys)
ask                         deploy                 -       built-in (agent:deploy)
allow; ask if it destroys   shut_down              -       built-in (change:default; agent:store if it destroys)
```

Without `--env`, it answers for the organization. Add `--project` when several projects have an
environment by that name. A change that gets a different answer when it destroys something, such
as a deploy that drops a service, shows both: **allow; ask if it destroys**.

Some actions aren't listed, because the answer depends on what they'd change, so Ployz answers
when you run them: server, volume and service operations such as a drain or a restart, removing
an environment or project, and cancelling a deploy. The permission each needs, such as
`servers:operate` or `environment:delete`, is listed.

Check one action before you run it, the way a script would:

```sh
ployz permissions check deploy --env production
```

It exits 0 when the action is allowed, 4 when it asks someone first, and 5 when it's refused, and
prints the rule either way. It answers for a change that destroys nothing and notes what a
destructive one gets. Add `--destroys` to answer for that instead. `--json` prints Cloud's answer
as it came.

See what someone else gets with `--as`:

- `--as agent` shows an agent acting as you, such as one you connected with `ployz mcp login`.
- `--as <token ID>` shows a token from **Organization → Tokens**. Owners and admins can check any token in
  the organization; anyone else can check their own.

## Set your organization's own rules

Owners and admins can add rules on top of Ployz's built-in ones. A rule refuses a change, asks a
person first, or allows it, for every environment or one, and for everyone or one kind of login:
`full` (you, signed in), `agent`, or `ci` (a token). The changes are `deploy`, `retry`, `save`,
`sync`, `remove`, `cancel` and `shut_down`. A token made for CI still counts as `ci` when an agent
uses it.

```sh
ployz permissions ask deploy --env production --for agent
ployz permissions deny remove --env production --for ci
ployz permissions allow deploy --env staging --for agent
ployz permissions rm <rule ID>
```

Or use **Organization → Settings → Permissions** in the dashboard. `ployz permissions` lists every
rule with who set it and when, and each answer names the rule behind it. Both also list every
Protected environment as a built-in Protected rule. You turn that one on and off in the
environment's settings or with `ployz env protect`, not here.

- **deny** refuses the change wherever it starts. A refusal beats asking first, and asking first
  beats allowing.
- **ask** makes the change wait for a person to approve it with a passkey. It works for `deploy`.
  In the dashboard, your own click answers it.
- **allow** lets an agent's change go ahead without asking you first. In a Protected environment
  it lets an owner's or admin's agent, or their own `--for full` login, deploy without asking, while the person who set it is
  still an owner or admin. It never lifts a member's ask there, a refusal, or what your role or a
  token's grant leaves out.

A `ployz deploy` with nobody to ask, such as one an agent runs, acts on these rules without
prompting. An allow rule you set for `deploy` lets it deploy; Ployz's built-in allow alone, or a
deploy that turns on automatic deploys, stops once and names `--yes`, so the agent continues or
shows it to you first. An ask prints an approval link, and a deny stops naming the rule. `ployz deploy --dry-run --json`
answers before anything runs. See [When nobody is there to answer](../cli/overview.md#when-nobody-is-there-to-answer).

An agent or a token can't change these rules, and none of them can loosen what asks before keys,
members or the rules themselves change.

## Pick a role for each person

Everyone in an organization is an **Owner**, **Admin** or **Member**. Members deploy, stage
changes and approve requests. Admins also invite people, manage servers and delete projects.
Owners also manage billing. The full table is under
[Invite people](organizations.md#invite-people).

When your role can't do something, Ployz says who can, such as "Only an owner or admin of this
Organization can do this."

## Give CI one job

A CI key's token acts as the person who made it, narrowed to one job: it reads what they can
read, and stages and deploys changes. When the key names one environment, it deploys only
there. It can't take anything off your servers: a deploy that removes a service, volume or
domain, or `ployz env shutdown`, needs a person. So does a deploy that
[prunes](../deploy/deployments.md) a service running in the environment that the environment
doesn't hold. Use `ployz deploy --no-prune` to keep it. Tokens made before CI keys keep the
preset they were made with until they expire or you revoke them.

Give CI a key for the environment it ships to, with `ployz key add --ci --env ENV`. Only an owner or
admin can make one for a Protected environment. When an owner or admin makes a key for one
environment, that's their approval for its deploys there, so they don't wait for anyone, Protected
or not. The key shows **Deploys without approval** under **Organization → Tokens**, and
`ployz permissions` lists the rule. It still can't destroy anything. See
[Deploy from CI](../cli/overview.md#deploy-from-ci). An agent you connect
with [`ployz login --agent`](../cli/overview.md#log-an-agent-in) gets its own token, and that token can't approve anything.

## Protect production

A Protected environment keeps its riskiest changes for owners and admins. Only they can connect a
repository, change the deploy branch, turn protection off, or make a CI key for it. A new
project's default environment starts Protected. See
[Protect an environment](../environments/environments.md#protect-an-environment).

A member can still deploy, stop and restart there. Each waits for an owner or admin who didn't ask.
A CI key an owner or admin made for it deploys there without waiting.
Anything else only an owner or admin can do is refused with **An owner or admin does this.**

A merge into a Protected environment's deploy branch still deploys. Use GitHub branch protection to
decide who can merge. See [Protected environments](../deploy/github.md#protected-environments).

## Say yes to what removes something

A change that would delete a service, volume or domain, remove a server or the organization, take
a project or environment off your servers, or turn protection off shows what it removes first.

- In a terminal, `ployz` asks yes or no, even with `--json`. Pass `--yes` to answer ahead. With
  no terminal and no `--yes`, it changes nothing, exits 4 and names the command with `--yes`.
- In the dashboard, confirming the dialog is your yes.
- An agent's deploy, stop or restart comes back as a link. Open it, read what it does, and approve
  or deny. Any other removal from an agent is refused with where a person does it.
- A CI token can't say yes. A change through one that destroys something is refused: run it from
  your own `ployz login`, or in Ployz Cloud.

[Destructive actions ask first](organizations.md#destructive-actions-ask-first) has the full list.

## Good to know

- Nobody approves their own request, and an agent can't approve anything.
- Protected guards what runs through Ployz. An admin with a shell on a server can still reach any
  environment on it.
- Leaving an organization ends your access and your tokens at once.

**Next:** [protect your production environment](../environments/environments.md#protect-an-environment).
