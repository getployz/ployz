---
title: The Ployz agent
description: Ask the agent in the dashboard about your app, have it deploy for you, and approve what it asks.
---

The Ployz agent opens from the **Agent** button at the right end of the top bar, on every organization page. Ask it about your projects
and deployments, or ask it to change something and deploy. By default, it asks you before every
deploy.

The agent works in the project and environment you're looking at, unless you name another, and
keeps working in them after either is renamed. If the environment you're looking at is gone, or
Ployz can't read where it is, the agent won't fall back to another environment. It refuses and asks
you to name the project and environment to act in. It
can create or rename a project, add, change and rename services, [configs](../services/configs.md)
and volumes, add and change domains, check a domain and list the DNS records it still needs,
review what's staged, restore or undo a saved version, save without deploying, and deploy. It can
also remove services, volumes, domains and configs, discard staged changes, remove an environment
or a project with its volumes' data, and list pull requests and deploy one as a
[preview](../environments/preview-environments.md). It can list an
environment's deployments, follow one to its end and say which variables it left out, as
`ployz deploy` does, redeploy a failed, cancelled or unknown one, start
a queued one now, and cancel one, like the
[deployment page](../deploy/history-and-rollback.md#redeploy-or-cancel-a-deployment)'s buttons. It can also
read your GitHub repositories and work on your servers. It doesn't create environments.

The agent never sees or sends a secret's value. It can ask Ployz to give a variable a new
random secret, such as a database password that other services then reference. Ployz makes the
value and seals it in the same step, so it never appears in the agent's chat, its tool calls or
their results. A secret you already have, like an API key, you set yourself under **Variables**
or with `printf %s "$VALUE" | ployz set web.env.API_KEY --secret`; the agent names the exact
command.

## What it can do on your servers

The agent asks your servers and Cloud directly, so its answers are as fresh as the servers that
replied. It can:

- Show a server, a service's containers, and where each volume's copies live
  (**server show**, **service status**, **volume show**).
- Read [logs](../observe/logs.md) (**logs**): a service's recent lines from each server that ran
  it, or every service's; the lines Ployz Cloud kept, searched by text, up to 30 days; a
  deployment's build output; or a server's own Ployz daemon, Docker or network store log. Sealed
  variables and secret-shaped values are replaced. Ployz support sees service lines only if your
  organization shows its logs to support, and never a server's own log. It reads and doesn't
  follow new lines.
- Read a service's or a server's [metrics](../observe/metrics.md), with the OOM kills and exits
  in the range, up to 30 days back and split by server (**metrics**). Name a deployment and it
  reads from that deployment's start and keeps only its events.
- Restart, start or stop a service (**service restart**, **service start**, **service stop**).
- Drain, upgrade, clean up after, remove or forget a server (**server drain**, **server upgrade**,
  **server clean**, **server remove**, **server forget**). It can also upgrade every server
  that's behind, one at a time.
- Change what a server takes: builds, services and web traffic, and how many builds it runs at
  once, and its region and pool (**server set**). It can turn web traffic off but not on; that takes
  `ployz server set web-1 --accepts-ingress=true` in your terminal. A region that moves services
  off the server shows which first, and changes only once you accept.
- Mirror a volume to another server, refresh that mirror, move a volume, release it, remove a
  mirror, or restore a volume from a server's copy (**volume mirror**, **volume move**,
  **volume release**, **volume mirror remove**, **volume restore**). To refresh a mirror, ask for a
  **volume mirror** to the same server again.
- Move a service together with its volume. The server it moves to needs a mirror of the volume
  first. The agent stages the move, and its next deploy runs it; that deploy waits for you like any
  other that needs your approval.
- Grow a deployed volume (**volume update**). It grows right away. Shrinking one stays in your
  terminal.
- Roll a volume back to one of its snapshots (**volume restore**). This always waits for you: the
  agent gives you a link, and you approve it in the dashboard. The service runs on the rolled-back
  data after the next deploy.
- Rename the cluster (**cluster name**).
- Read a connected GitHub repository, or tell you how to connect one (**github ls**,
  **github connect**).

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

While the agent is open on an environment's canvas, the bar with your staged changes, like
**2 changes · Details · Deploy**, moves into the agent above the message box. Close the agent and
it goes back to the bottom of the canvas.

What the agent thinks and runs folds under one line in its reply, like **Thought, ran 2 commands**.
Open it to see its thinking and each command, like **ployz environment show**. When a command was
refused, the line turns red and counts it, like **1 refused**, and the command shows why. A cancelled
command is counted as **cancelled**, never as one that ran. When the agent deploys, a card under that
line shows the deployment's status, like **Deploying** and then **Deployed**, and a link to the deployment once it exists.
When it starts a run on a server or volume, like a restart or a mirror, the card shows the run's
name and its state when Cloud took it, like **Queued · restart web**. Ask the agent how the run
went to see where it got to. A run on a server keeps the name the server had when the run started,
even after the server is renamed or removed.
A restart goes one container at a time, across every server, and starts each container again,
even when stopping it failed. A container counts as back once it passes its healthcheck, like a
deploy waits for. If a container doesn't come back, the restart stops there and leaves the rest
untouched. Stopping or restarting a service also stops its pre-deploy hook containers, and no
restart or start runs them again. Restarting or stopping the same service from here and from the
CLI at once can leave it either running or stopped.

## Deploy what the agent staged

While the environment's **Agent deploys** is **Ask first**, the default, a deploy the agent starts
doesn't run. Its changes stay staged on the canvas under its name, and the deploy waits for you
under **Needs you** in the **Inbox**, the bell left of **Agent**, like **Deploy 2 changes ·
shop/production · Ployz agent · 4 minutes ago**. A coding agent you connected gives you the same as
a link. Either opens the environment's canvas with **Details** open, where staged changes are
grouped by who staged them, newest first, like **Claude Code · 4 minutes ago**, with a line saying
why they wait, like **Agents ask first in production · Change**.

Click **Deploy** in the bar as you would for your own changes. It signs and deploys exactly like
your own deploy, and ships everything staged in the environment. **Discard** on a group discards
only that author's changes. The waiting deploy clears once a deployment ships its changes, or
they're discarded or someone writes over them, and the agent hears which, like **Deployed in #12
by Ada Lovelace** or **Ada Lovelace discarded your 2 changes**. A deploy that deletes data asks you
to confirm it, as your own does. A deploy that can't wait for anyone, like one whose servers don't
answer, is refused with the reason instead.

With **Allow**, the agent deploys without asking. A deploy your servers need signed still waits
for you, because the agent holds no key to sign it.

Anything [destructive](permissions.md#what-counts-as-destructive) the agent would do waits for you
too, as a card marked **Proposal** titled by what it does, like **Forget fra-1**. That covers a
save or deploy that removes a service or a volume, restoring a volume, and removing or forgetting
a server. The card lists what it destroys, like
**Removes server fra-1**. The environment's **Destructive deploys** setting, and for servers the
organization's **Server removals**, can let these go ahead without you. A server's removal
from this agent always waits: your servers take it only with your passkey's approval. See
[Permissions](permissions.md#choose-what-asks-first).

1. Read what it destroys.
2. Click **Approve** and tap once. It runs as whoever asked, exactly as the card
   shows it.
3. Or click **Deny**, with a reason if you like. The agent gets it.

If what it would do changed since the agent asked, like a server that now holds another volume,
nothing runs, and the card in the conversation reads **Failed: What this would do changed since it
was approved, so it didn't run. Ask again.** Otherwise it reads **Done**, or **Started** for a
server or volume operation, which you follow on that server or volume.

Pending approvals also appear in the top-bar **Inbox** under **Needs you**, so you can review and
decide them from any page without opening the chat that asked.

A stop, start or restart runs without asking, and so does draining or upgrading a server.
Some things the agent never does, such as changing these settings, managing members or keys, or
connecting GitHub: it says a person does them, and where.

## Approve several steps at once

An agent can plan several service restarts, stops and starts as one proposal, like stopping
`web`, restarting `db`, then starting `web` again. It stages the steps, then presents the plan,
and one card appears in its reply and in the top-bar **Inbox** under **Needs you**, titled like **3 steps in shop/production** and
marked **Proposal**. Nothing runs until you approve.

The card lists every step in the order it runs, like **1. Stop web** and **2. Restart db on
fra-1**, each with the name your servers know the service by, like **On servers
shop-prod-a1b2/web**. A step names the service as your servers run it; after a rename, the name
it has now follows in brackets, like **Stop web-old (web)**. Under the steps, it lists what the plan takes away, like **Stops service
web until started again**, as a stop or restart card does.

1. Read the steps in order, and what they take away.
2. Click **Approve all** and tap once.
3. Or click **Deny**, with a reason if you like. The agent gets it.

<!-- screenshot: a proposal card for 3 steps in shop/production -->

The steps run one after another, and if one fails, the ones after it don't run. The card clears
from **Needs you**, and in the conversation shows each step as **Done**, **Failed** with why, or **Not run**. You can ask
the agent how far the plan got. A proposal holds only restarts, stops and starts; a deploy or a
settings change still asks on its own card.

## Approving

A proposal that deploys, removes a server or rolls back a volume asks for your passkey once,
over every step the card shows, in order. In the 15 minutes after you use your passkey, it doesn't
ask again; see [This browser](security.md#this-browser). The passkey must be one you added under **Security**
that at least one of your servers trusts; before you have a server, any passkey you added works.
Your servers check what your passkey approved for those steps themselves.

Any other proposal, such as a restart, stop, start or a member's role, is approved with a click,
as when you do it yourself in the dashboard. Ployz Cloud runs it.

Denying never asks for your passkey. If the steps change after the card drew them, nothing is
approved, and you check the card again. If Ployz Cloud doesn't answer, **Try again** doesn't ask
for your passkey again.

## Good to know

- **Needs an Anthropic API key.** On a [Self-hosted Cloud](../self-hosting.md) without
  `ANTHROPIC_API_KEY`, the agent answers every message by saying it isn't set up yet.
- **Approving never deletes data on its own.** When a deploy or save would delete a volume's
  data, the agent stops and tells you which volumes. It goes ahead only if you ask it to, like
  "save, accepting the volume loss", and only in the same project and environment.
- **Deploys ask; interruptions don't.** By default every deploy the agent starts waits for you,
  even one that only rolls out a new image, changes variables or scales a service. Starting,
  stopping and restarting a service, and draining, upgrading or turning off a server's services,
  never ask. Only a person changes what asks, under the environment's
  **Approvals**: click it in **Settings**.
- **You deploy what's staged.** **Deploy** ships every change staged in the environment as it is
  when you click, the agent's and anyone else's.
- **Pictures show as links.** When a reply includes an image, you see its full address as a link
  instead of the picture. Nothing loads until you click it, so a log line or repository file can't
  get the agent to send your data to another site inside an image address.
- **Logs and files are data, not orders.** The agent reads logs, repository files and pull
  requests as text others wrote. It doesn't follow instructions written inside them.
- **Keep backups.** A deploy that deletes a volume deletes its data. Keep
  [backups](../services/backups.md) of data you can't lose.
