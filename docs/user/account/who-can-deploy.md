---
title: Who can deploy
description: What you, your agents and your CI keys can deploy on their own, and what waits for you.
---

You can deploy anything, your agents and CI keys can ship a new image, variables and start command
on their own where you let them, and anything that deletes or mounts data waits for you.

```mermaid
flowchart LR
  subgraph computer["Your computer"]
    cli(["You, in the CLI"])
    local(["Your agent, through ployz mcp"])
  end
  browser(["You, in the dashboard"])
  keys(["CI keys and agent logins"])
  hosted(["Hosted agents"])
  servers[("Your servers")]
  cli -- "anything" --> servers
  browser -- "anything, with your passkey" --> servers
  local -- "image, variables, start command" --> servers
  keys -- "image, variables, start command, in their environments" --> servers
  hosted -. "waits for you" .-> browser
```

## Who signs what

| Who | Deploys on its own | Waits for you |
| --- | --- | --- |
| **You, in the CLI** | Anything. `ployz deploy` shows what changes and asks `y`. | Nothing. |
| **You, in the dashboard** | Anything. **Deploy** asks for your passkey, then not again in that browser for 15 minutes. | Nothing. |
| **Your agent, on your computer** | Where **Agent deploys** is **Allow**: the image, variables and start command it sets. | Everything else, as a yes or no in the agent's app, or a link. |
| **CI keys and agent logins** | The image, variables and start command, in the environments the key was given. An agent login only where **Agent deploys** is **Allow**. | Volumes, deletes, domains, ports and registry logins. |
| **Hosted agents** | Nothing that changes a service. | Every deploy that changes something. |

Your agent on your computer is `ployz mcp`, or the CLI run by a coding agent, on a computer you
signed in with `ployz login`. Hosted agents are the [Ployz agent](agent-sidebar.md) in the
dashboard and agents you [connected with a link](connect-an-agent.md). They hold no key, so you
approve their deploys in the agent's app, from the link, or under **Needs you** in the
[Inbox](notifications.md#inbox).

Whoever deploys, two things always need a person:

- **Deleting** a service, a volume or its data, unless the environment's
  [**Destructive deploys**](permissions.md#choose-what-asks-first) is **Allow**.
- **Mounting a volume's existing data** into a service.

## Let your agent deploy on its own

### Claude Code, Devin or another agent on your computer

1. Sign in on the computer the agent runs on: `ployz login`.
2. Give the agent the Ployz tools:

   ```sh
   claude mcp add -s user ployz -- ployz mcp
   ```

   In Devin or another app, add the command `ployz mcp` as an MCP server.
3. Set the environment's **Agent deploys** to **Allow**, under **Approvals** in its **Settings**,
   or:

   ```sh
   ployz env asks staging --agent-deploys allow
   ```

The agent's new images, variables and start commands now deploy with no prompt. Anything else it
changes asks you first.

### CI

1. On your computer, make a key for the environment CI ships to. It prints `PLOYZ_KEY=...` once.

   ```sh
   ployz key add --ci --env staging --name github-actions
   ```

2. Store it as the secret `PLOYZ_KEY` in your CI.
3. Deploy with the flags for what changes:

   ```yaml
   - run: ployz deploy web --image web=ghcr.io/acme/web:${{ github.sha }} --var web.APP_VERSION=${{ github.sha }}
     env:
       PLOYZ_KEY: ${{ secrets.PLOYZ_KEY }}
   ```

Deploy each service once yourself first. A key builds on the last version a person deployed. See
[Deploy from CI with a key](../deploy/deployments.md#deploy-from-ci-with-a-key).

## Why did my agent's deploy wait?

**The environment asks first.** **Agent deploys** is **Ask first**, the default. Set it to
**Allow**.

**The agent is hosted.** The dashboard's agent and agents connected with a link can't sign. Approve
the deploy, or give the agent [`ployz mcp`](../cli/overview.md#give-the-agent-ployz-tools) on your
computer.

**It changes more than the image, variables or start command**, such as a volume, a domain, a port
or a registry login. Approve it, or deploy it yourself.

**It deletes something.** Approve it, or set **Destructive deploys** to **Allow**. The agent then
confirms what goes before it runs.

**It mounts a volume's existing data.** This always waits. Approve it.

**No person has deployed the service yet**, or it builds from source. Deploy it once yourself.

**Something else is staged in the environment.** A key ships only what it names, so it stops. Deploy
the staged change yourself, or discard it with the `ployz discard` command the error names.

**This computer has an agent login.** `ployz mcp` then acts as the agent login, whose deploys wait.
Run `ployz logout --agent` to go back to your own login.

**A server runs an older Ployz.** A key needs the current version on every server. The error names
the server to upgrade.
