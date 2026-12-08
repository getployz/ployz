---
title: Organizations and billing
description: Your organization, its settings, deleting it, and billing.
---

An organization holds your projects, your servers and your billing. The first time you sign in,
Ployz creates one for you, named after you (like Ada's Projects). An agent can also make one
before anyone signs in, named Agent sandbox. Open its claim link within 24 hours to keep it. See
[Try Ployz without an account](try-without-an-account.md).

## Your organization

You can invite people to work in your organization with you. See
[Invite people](#invite-people). To let a CI job act for you, make a
[CI key](../cli/overview.md#deploy-from-ci) with `ployz key add --ci --env ENV`. Its token shows under
**Organization → Tokens**, where you can revoke it.

To make another organization, open the account menu and click **Switch organization → New
organization**. Name it, change its URL if you like, and click **Create**. You land in the new
organization, and you own it. Switch between your organizations under **Switch organization**.

From the CLI, run `ployz org new` with a name:

```sh
ployz org new "Acme Corp"
ployz org new "Acme Corp" --slug acme
```

The slug comes from `--slug`, or from the name when you leave it out. If another organization
already has that slug, Ployz adds a short suffix, and the command prints the slug it picked. The
CLI then acts in the new organization. Your browser and your other signed-in CLIs stay where they
were. A CI key can't make an organization, so sign in with `ployz login` first.

In the sidebar, click **Organization** for its settings:

- **General**: your organization's **Display name**. Owners and admins can change it: type a new
  one and press Enter or click the check, or run `ployz org rename "Acme Corp"`. Its URL stays the same. Below it, **Allow support
  access**, and **Forget all servers** for when your servers were deleted.
- **Members**: who's in the organization, their roles, and, for owners and admins, pending
  invites. See
  [Invite people](#invite-people).
- **Tokens**: the Cloud tokens of CI keys and agent logins, also listed by `ployz org token ls`
  and revoked by `ployz org token rm ID`. See [Deploy from CI](../cli/overview.md#deploy-from-ci).
- **Permissions**: **Agent deploys**, **Destructive deploys** and **Server removals**, whether an
  agent asks a person first. Environments follow the first two unless they set their own. See
  [Permissions](permissions.md#choose-what-asks-first).
- **GitHub**: the connected GitHub App. See [Deploy from GitHub](../deploy/github.md).
- **Trash**: what was deleted, until it goes for good.
- **Integrations**: Tailscale and Cloudflare. Each links to where you set it up.
- **Billing** (when billing is on): your plan.

Your servers' settings live under **Servers**: **Public networking** (how visitors reach your
servers, and every public address), **Private networking** (the cluster name, private addresses
and Tailscale) and **Builds** (where builds run). See
[Cloudflare Tunnel](../services/cloudflare-tunnel.md),
[Private networking](../services/private-networking.md) and
[Where builds run](../builds/where-builds-run.md).

![Organization → General: the domain and the Danger section](../images/organization-general.png)

## Invite people

Everyone in an organization has one role: **Owner**, **Admin** or **Member**. Each role can do
everything the role below it can, and more:

| Role   | Can do |
| ------ | ------ |
| Member | See the organization, its members, projects, servers, volumes, variables, logs and metrics. Create projects and environments, edit projects, stage changes, deploy, destroy and merge them, restart and stop services, and make their own CI keys. |
| Admin  | Also change the organization's settings and support access, invite people, change roles and remove members, manage everyone's tokens and agents, connect GitHub, delete projects and environments and delete them from Trash for good, change what asks first, delete volume copies, and add, operate, open a shell on and remove servers. |
| Owner  | Also manage billing, delete the organization, and make or remove an owner. |

When you try something your role can't do, Ployz says who can: "Only an owner or admin of this
Organization can do this." or "Only an owner of this Organization can do this." A change to a
project's configuration that your role can't make is refused with what you can't do, such as
"You can't delete this environment here."; `ployz <command> --help` names the permission it needs
before you run it.

To invite someone, go to **Organization → Members** and click **Invite**. Pick **Member** or
**Admin**, add their email if you like, and click **Make link**. When Ployz Cloud has email on, it emails the
link to that address, and the dialog tells you where it went. A self-hosted Cloud without email,
or an invite with no email, sends nothing, so copy the link from the dialog and send it to them
yourself. Whoever opens the link, signs in and clicks **Join** and the organization's name joins with that role, so share it
only with the person you mean. A link works once and expires after 7 days. Someone already in
the organization who opens it sees **You're in** and **Open** instead, and keeps their role.
Owners and admins see pending invites, who sent them and when they expire. Click **Revoke** to
cancel one. The list updates as soon as someone joins.

Owners and admins change a role with the select beside each person, and click **Remove** to take
someone out. To leave an organization yourself, click **Leave** on your own row. An organization
always keeps an owner, so its last owner can't leave or step down until they make someone else
an owner. `ployz org member rm` refuses to remove the last owner, and `ployz org member role`
refuses to give them another role. Each refuses at once, before it asks for a yes.

When someone leaves or is removed, they lose the organization at once: its dashboard, their
CI keys, and their signed-in CLIs' access to its servers through Ployz Cloud. Their passkeys and
devices stay trusted on the servers until an owner or admin removes them: removing someone asks
for your passkey to do that, and **Removing from servers** lists anyone still waiting, with
**Authenticate**. From the CLI, run `ployz device rm --left`. If they joined by invite and
open it again, it says their membership ended.

## Let Ployz support in

Turn on **Allow support access** under **Organization → General** to let Ployz support open your
organization and do what you can. It's off until an owner or admin turns it on, and turning it
off applies on support's next request. While support has your organization open, a banner at the
top says so. A [self-hosted Ployz Cloud](../self-hosting.md) has no Ployz support, so the setting
doesn't appear.

Support sees your projects, services and settings. Three switches under the setting decide what
more it sees:

- **Variables**: values of variables that aren't sealed. Off, they read as sealed.
- **Config files**: what's in each config file. Off, support sees each file's name and mount but
  not its contents.
- **Container logs**: what your containers print, including a failed health check's output.
  What a build prints is always visible.

All three start off, and turning support access off turns them off. Each applies on support's
next request. Support sees these switches but can't change them. It can still change anything
else you can, including a value it can't read, but it can't delete the organization.

## Destructive actions ask first

Some changes destroy things: a save or deploy that deletes a volume and its data, removing a
server, renaming the cluster, cleaning up what a deleted environment left on your servers,
removing a mirror, releasing or restoring a volume, deleting what a volume left behind, removing a
project, an environment or the organization, and forgetting every server. Before one runs, Ployz
shows what it destroys and you say yes where you are, once. Every organization works this way,
and no setting turns it off. The one
exception is an [Agent sandbox](try-without-an-account.md) nobody has claimed yet: no person could
answer there, so nothing asks until someone keeps it.

How you say yes depends on where the change starts:

- **In a terminal**, the command lists what it destroys and asks yes or no, such as
  `Remove Project shop? [y/N]` or `Delete the data of pg-data? [y/N]`, even with `--json` or
  `TERM=dumb`. Say yes and it runs. Anything else, or Ctrl-C, changes nothing. Pass `--yes` to
  answer ahead, as a script does.
- **Without a terminal**, such as under cloud-init or cron, with `CI` set, or under a coding
  agent, it never asks. Without `--yes`, it changes nothing, exits 4 with
  `confirmation_required`, says which of these stopped the question, and names the command to run
  again with `--yes`.
- **In the dashboard**, confirming a dialog is your yes.
- **With a CI key** (`PLOYZ_KEY`), nothing that destroys something runs, even with `--yes`. A CI
  key can't destroy at all, and a full token made before CI keys hears "This destroys something,
  so a person says yes to it first. Run it from your own ployz login, or in Ployz Cloud."
- **From an agent**, a [destructive](permissions.md#what-counts-as-destructive) change waits
  for a person as a link or a **Proposal** card that lists what it destroys. Approve it and it
  runs exactly as the card shows it; if what it would do changed since, nothing runs. Where the
  environment's **Destructive deploys**, or for a server the organization's **Server removals**,
  is **Allow**, the agent confirms it instead: a tool call comes back with what it destroys and
  runs when the agent repeats it with the yes Ployz handed back, and `ployz` takes `--yes`.
  From `ployz`, a removal that waits for a person, such as `ployz server rm`, `ployz env rm` or
  `ployz project rm`, prints the link and exits 4 with `approval_required`. `ployz approval wait
  <id>` waits for the decision.

To answer from a terminal instead of the card, list what waits and approve or deny it by ID:

```sh
ployz approval ls
ployz approval show 0b6f1c2e-4a7d-4c1e-9a55-0b8f1e2d3c4a
ployz approval approve 0b6f1c2e-4a7d-4c1e-9a55-0b8f1e2d3c4a
ployz approval deny 0b6f1c2e-4a7d-4c1e-9a55-0b8f1e2d3c4a --reason "Deploy staging first"
```

`approval approve` shows each step and what it destroys, asks yes or no, and approves with this
computer's device key; a deploy in it is signed here, as `ployz deploy` signs one, and so is a server's removal. Only a person
answers: an agent can list what waits with its `approvals` tool, but never approves or denies.

Which commands ask:

- `ployz deploy`, `ployz deploy --skip-deploy` and `ployz deployment redeploy` ask
  only when the change deletes a volume's data. Rolling out a new image, changing variables, or
  removing a service or a domain never asks. A redeploy that rolls back later deploys asks about
  that too.
- `ployz project rm`, `ployz env rm` and `ployz env shutdown` ask when they would take something
  off the servers. `ployz org rm`, `ployz server forget` with no server named and
  `ployz cluster rename` always ask. So do removing a member and changing a member's role.
- `ployz server rm` and `ployz server forget SERVER` always ask. `ployz server clean` asks when it
  would stop a service or delete volume data. `ployz volume mirror rm`, `ployz volume release`,
  `ployz volume restore` and `ployz volume leftovers rm` always ask.
- `ployz server drain`, `ployz server upgrade`, `ployz volume move`, `ployz volume resize`,
  `ployz volume mirror`, `ployz volume sync`, `ployz volume seed`, and starting, stopping or
  restarting a service never ask.

Your yes covers exactly what the command showed. A deploy you said yes to deletes only the volumes
it listed. If what it would destroy changes before it runs, such as when another deploy lands
while you answer, it asks again: `What this deletes changed since your yes.`

An agent's own sandbox doesn't ask. While only the agent owns it, nobody could answer, so its
deploys and removals go ahead. Once a person keeps it, the agent asks like anywhere else.

This keeps a well-behaved agent from deleting something by mistake. It doesn't stop a program
that's trying to get around it: anything that holds your own `ployz` login can say yes to its own
`ployz` request with `--yes`, as if you'd answered in a terminal. An
[agent login](../cli/overview.md#log-an-agent-in) and CI tokens can't. Keep tokens you give an agent short-lived: a token can't make or
revoke tokens, so revoking it cuts the agent off. Keep
[backups](../services/databases.md#back-up-a-database) of data you can't lose.

## Billing

Ployz is free on your own servers: unlimited servers and projects, preview environments,
generated https addresses and custom domains. Your hosting provider bills you for the servers.

Pay when your cluster is in production. **Production** is $10 a month with two servers included,
then $5 for each extra server. Production pays for what Ployz Cloud runs for you:

- [Uptime checks](../observe/uptime.md) from outside your servers, and an email when a service goes
  down or comes back.
- [Web analytics](../observe/analytics.md) for your domains.
- Longer log and metrics history, coming.

Without Production, Ployz keeps checking your services and counting your visits. You can't see the
results: the Monitoring tab, **Analytics**, `ployz uptime` and the Ployz agent ask you to add
Production instead, and the uptime emails stop. Add Production and the results show again, as far
back as Ployz keeps them. Everything else is free: metrics, logs, deploys and the crash emails.

Click **Upgrade to production** on **Organization → Billing** to start. The page shows your server
count and what you pay a month. A server you add is charged as soon as it joins. When you remove
one, the lower price starts at the next renewal. **Manage billing** on the same page cancels
Production or gets invoices. A cancelled Production stays until the end of the period you paid for.

In an agent's sandbox, billing waits until someone keeps it.

A [self-hosted Ployz Cloud](../self-hosting.md) has no billing. Custom domains, uptime and
analytics are always available there.

## Delete an organization

Deleting an organization removes it with its settings and tokens, and disconnects your servers
from it. It can't be undone. Only an owner can delete it. For anyone else **Delete organization**
is disabled.

1. [Delete every project](../environments/environments.md#delete-a-project) in it. **Delete
   organization** stays disabled until you do.
2. **Cancel Production first** if you pay for it. Deleting the organization doesn't cancel it: go to
   **Organization → Billing → Manage billing**.
3. Go to **Organization → General** and click **Delete organization**.
4. Type the organization's slug, as the dialog shows it, and click **Delete**.

<!-- screenshot: the Delete organization dialog with the slug typed -->

If a server is offline, the organization stays, disabled, until that server is back. Then click
**Try again**. A server that now belongs to another cluster keeps the organization waiting the same way,
since Ployz Cloud won't change it. Stop Ployz on that server, over SSH, with
`sudo systemctl stop ployz.socket ployz`. Then [forget your servers](../servers/manage-servers.md#forget-servers-you-deleted)
and click **Try again**. That server still belongs to the other cluster, so skip the uninstall step the Forget dialog
mentions: start Ployz on it again with `sudo systemctl start ployz.socket ployz` once the forget finishes.

The dashboard then opens another of your organizations. With none left, it offers **Create an
organization**.

Once it's gone, its slug is free, and a new organization can take it. Old links and emails that
name the slug open the new organization only for its members, and for Ployz support if it allows
support access. Once its **Domain** has served your services, no organization gets it again.

From the CLI, `ployz org rm ORGANIZATION` does the same. If this device was signed in to that
organization, it moves to another of yours and says which. With none left, run `ployz logout`,
then `ployz login`.

An agent's sandbox ends 24 hours after the agent made it, unless someone keeps it. Ployz then
removes it. See
[When nobody claims it](try-without-an-account.md#when-nobody-claims-it).
