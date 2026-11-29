---
title: Environments and branches
description: Run staging next to production with its own data, and sync what works into production.
---

An environment is a full set of your app's services, variables and volumes, running apart
from the others. Every project starts with one, `production`.

To get another, branch one you have. A branch is a copy of another environment, called its
parent, that you can change without touching the parent. When a change works there, you sync it
into the parent. Sync works both ways: from production, sync staging's changes in; from staging,
sync production's.

```mermaid
flowchart LR
  staging["staging, a branch of production"] -- "Sync from staging: its changes, ready to deploy" --> prod["production"]
  prod -- "Sync from production: its changes, ready to deploy" --> staging
```

The steps below make `staging` for a project `my-app` with a `web` service and a `postgres`
database, so staging gets its own copy of both and its own data. Use your own services' names.

## Create staging

1. Click **production** in the top bar, then **New branch of production**. Enter the **Name**
   `staging`.
2. Under **Services**, click **Everything**. `web` and `postgres` show **Separate**, and
   `postgres-data`, the database's volume, shows **New, empty**.
3. Turn on **Keep it when it goes idle**, so staging stays while nobody deploys it.
   Click **Create and deploy**, or **Just create** to set its secrets before it first deploys.

![The New branch panel set to Everything: each service is Separate](../images/new-branch-panel.png)

Ployz never copies data, so staging's database starts empty. To fill it with test data, run
your seed command once staging is up, for example with `ployz exec web --env staging -- pnpm
db:seed`.

Nor does Ployz copy secrets: by design, a branch never gets its parent's secret values. Each
sealed variable in staging starts **Not set**, and deploys leave it out until you set it. Each
service's card says how many, like `1 not set`: open its **Variables** and choose **Set value**
on each. If staging already deployed, deploy it again.

From the CLI, branch with `ployz env branch staging --copy web --copy postgres`.

## Test staging at its own address

Staging's canvas opens as it deploys. Each copy with a generated address gets its own, with
`-staging` added: if production's `web` is at `web.acme-x7q2.ployz.app`, staging's is at
`web-staging.acme-x7q2.ployz.app`. Open it to try your app against staging's own data.

To move between staging and production, click the environment's name in the top bar. Each branch
sits under its parent.

![The environment switcher: production, the default, with its branch staging below it](../images/environment-switcher.png)

Staging's `web` follows the same Git branch as production's. To test other code there, pick
another, like `develop`, in its [Source settings](../deploy/github.md#choose-the-git-branch).

## Change a setting in staging

Try a change in staging first, like a new variable that turns on a feature:

1. On staging's canvas, open `web` and go to **Variables**.
2. Click **New Variable**. Enter the **Key** `NEW_CHECKOUT` and the **Value** `true`, and
   click **Add**.
3. Click **Deploy**.

Production doesn't change until you sync the change into it.

## Sync the change to production

Syncing stages staging's changes in production, like a draft. It never deploys them.

1. On production's canvas, click **Sync**. The dialog reads "Sync from staging". To bring in another
   environment's changes, pick it in the title.
2. Each change reads like `web NEW_CHECKOUT true` for a new one, or `web TIMEOUT 30 → 60` for one
   production has another value for. Every change starts ticked: untick the ones to leave out.
3. Click **Sync 1 change**. The change is staged in production.
4. Click **Deploy**.

Sync never moves data or deletes anything in production. Replicas, CPU and memory limits, domains,
generated addresses and the Git branch stay as each environment has them. A setting production
has its own value for shows both, and syncing it replaces production's value. To keep yours,
untick it.

A secret moves by name, never by value: one staging added arrives in production **Not set**, in its
variables, in **Changes**, and as `TOKEN not set` on the service's card. Production still deploys:
the deploy skips that variable, and any variable that references it, and warns. To set it as you
sync, type production's value in the secret's row of the dialog. For a service that's new to
production, set its sealed values after it arrives. A secret production already has stays as it
is. A [generated value](../services/variables.md#generate-a-value) never syncs either: each
environment keeps its own, and a new one arrives as `${{ secret(…) }}` for production to make its
own.

If staging or production changes a setting while the dialog is open, that one change isn't synced:
the dialog shows it again as it is now, and the rest sync. Check it and sync again.

A new service arrives with everything ticked under it. Untick the service to leave it all out.

To take a synced change back out before you deploy, [discard it](../deploy/deployments.md) like any
staged change: open its **⋮** menu in **Details** and choose **Discard**.

From the CLI, run `ployz env sync --from staging` in production. It lists the changes and asks
once; `--skip web.env.KEY` leaves one out, `--plan` only lists them, and `--value web.env.KEY`
reads a secret's value from stdin.

## Other choices

### Share a service or leave it out

Click a service in the **New branch** panel to change what the branch gets:

| Row says | What the branch gets |
| --- | --- |
| **Separate** | Its own copy of the service, with the parent's settings and variables. Its secrets start **Not set**. |
| **New, empty** | Its own volume, with no data. |
| **production's** | No copy: the branch uses production's running service. |
| **Not included** | Nothing. Anything that uses it breaks. |

With **Only what changes**, the default, you click just the services you want to change. Services
they use stay production's: copy only `web`, and staging's `web` uses production's `postgres`.

> [!WARNING]
> A shared service with data, like `postgres`, shows **production's** in amber with a warning
> sign. The branch's code reads and writes production's data there. Click it and choose **Separate postgres** unless
> that's what you want.

To change it after you create the branch, click the shared service on the branch's canvas, then
**Make it separate**, or **Give it a new, empty one** for a database.

### Start with an empty environment

1. Click the environment name at the top of the page.
2. Click **New environment**.
3. Enter a **Name** and click **Add environment**.

It starts with no services or variables, so you add them yourself.

### Keep a branch, or let it close

A branch that isn't kept closes after 7 days without a deploy: it comes off your servers, and its
copies and their data are deleted. A branch that was never deployed, has branches of its own, or is
the default environment doesn't close on its own.

- **Keep it:** turn on **Keep it when it goes idle** when you create it. Later, open
  the Sync button's ▾ menu and check **Keep staging**.
- **Close it now:** closing a branch removes it from your servers, like deleting an environment.
  Open the Sync button's ▾ menu, then **Close staging…**. Ployz lists what goes, including changes
  you haven't synced. Type `my-app/staging` and click **Close branch**.

A branch idle for 7 days closes at Ployz's next hourly sweep. If a removal can't start yet, for example because a
deployment is still stopping, it waits for the next hourly sweep. Until it starts, the Sync button
reads **Closing**, and `ployz env ls` shows `pending (idle)` under REMOVAL.
If its removal hasn't started, close it again from the ▾ menu or with `ployz env rm`. Once its
removal runs, REMOVAL shows that deployment and its status, such as `#4 running`.

### Bring production's changes into staging

A branch doesn't change when its parent does. To get what production changed since, open staging's
canvas, click **Sync**, and pick production in "Sync from production". Any other environment of the
project works the same way, like a branch next to staging. Deploy staging to run what you brought
in.

### Change the default environment

The default environment is where the project opens, for everyone in your organization. Pick
another under **Default environment** in **Settings → Project**.

### Protect an environment

A new project's default environment starts Protected, and its header shows a **Protected** lock.
On a phone, the lock shows without the word.
In a Protected environment, only an owner or admin can connect a repository, change a service's
deploy branch, or turn protection off. It can't be deleted until you unprotect it. Deleting the
whole project still takes it, and while a project is being deleted you can't turn protection on
for any of its environments. Environments that existed before Protected shipped start
unprotected.

To change it, open the environment's **Settings → Environment** and flip **Protected**, or run
`ployz env protect production --off` and `ployz env protect production`. Members see the switch
disabled. `ployz env ls` shows which are Protected. Branches and preview environments can't be
Protected. Turning protection off from the CLI shows what it changes and asks yes or no. An agent
can't turn it off.

A member can still deploy, stop and restart in a Protected environment. Their buttons read
**Request deploy**, **Request stop** and **Request restart**, and clicking one shows **Waiting on
an owner or admin.** with a link to the request. Any owner or admin who didn't ask opens that
link, or finds it under **Waiting on you** in the
[Agent panel](../account/agent-sidebar.md#approve-or-deny-a-deploy), and approves or denies it.
Once approved, it runs as the member who asked. `ployz deploy` from a member waits the same way
and prints the link.

Anything else only an owner or admin can do there is refused with **An owner or admin does
this.** That covers syncing changes in, growing a volume, `ployz env shutdown`, cancelling
a deploy someone else started, and `ployz volume move`, `restore`, `release`, `mirror rm` and
`ployz volume set --size`. A member sees **Sync** and the volume's **Storage limit** disabled.

A merge into a Protected environment's deploy branch still deploys. To control who can merge, use
[GitHub branch protection](../deploy/github.md#protected-environments).

Only an owner or admin can make a **Deploy** token for a Protected environment. A member who tries
sees "production is Protected; only an owner or admin can make a Deploy token for it." The token
deploys and syncs there without waiting for another admin, and cancels a deploy someone else
started. A Deploy token can't destroy, so a deploy that would remove something is refused, even
when an admin already saved the removal. The refusal names what it would remove and who can run it:
`Needs changes:destroy: this deploy would remove Service extra. Have an owner or admin deploy it.`
A redeploy that destroys nothing, such as `ployz deployment redeploy` of a deploy that only changed
an image or variables, runs as its deploy did. A rollback, or a redeploy that removes again what
its deploy removed (a service, a domain, a volume mount, or a volume and its data), is refused
with `An owner or admin does this.`, so an owner or admin redeploys it from their own login. A
rollback that would remove
more, such as a service added since or a volume and its data, is refused like a deploy, naming the
deploy to hand over, such as
`Needs changes:destroy: rolling back to #1 would remove Service extra. Have an owner or admin redeploy #1.`
So is a redeploy that would prune a service running in the environment but not part of it, or
that can't check every server for one. The token still can't turn protection off, connect a
repository or change the deploy branch. If you stop being an owner or admin, the token's deploys
ask like a member's.

Protected guards what runs through Ployz. An admin can open a shell on a server, and from there
reach any environment on it.

### Choose where an environment runs

Under **Settings → Environment → Region**, **Runs in** picks the [region](../services/regions.md)
whose servers run the environment's services: **Any region**, or one a server is in. It is a
staged change that waits for your next deploy. A service with its own counts for each region keeps
them.

### Delete an environment

1. Open the environment's **Settings → Environment**.
2. Click **Delete environment**. Ployz lists what goes, data included.
3. Type `my-app/staging` and click **Delete**.

![Settings → Environment: Delete environment](../images/environment-settings.png)

You can't delete one that still has branches, a Protected one, or the default environment until
you make another one the default.

Deleting returns at once. The environment stays listed until every server that ran it has taken it
off, and then it's gone. A server that's offline holds its part until it answers or you remove the
server, and Ployz names the server it waits on. If the delete fails, settings name each offline
server and link to its page, where you can forget it. Ployz tries again each hour, so it finishes within the
hour after that. A volume whose copies Ployz couldn't all check is
deleted only if you chose to delete every copy. Then a mirror of it made after the delete started
goes too.


### Delete a project

1. Open **Settings → Project**.
2. Click **Delete project**. Ployz lists what goes: every environment, with its services and data.
3. Type `my-app` and click **Delete**.

Only an owner or admin can delete a project. Like an environment, it stays listed until every
server that ran it has taken it off.

Deleting with `ployz env rm` or `ployz project rm` asks yes or no first when it would take
something off your servers. An agent can't delete one. See
[Destructive actions ask first](../account/organizations.md#destructive-actions-ask-first).

**Next:** [give every pull request its own copy of your app](preview-environments.md).
