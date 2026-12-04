---
title: Environments
description: Run staging next to production with its own data, and sync what works into production.
---

An environment is a full set of your app's services, variables and volumes, running apart
from the others. Every project starts with one, `production`.

To get another, copy one you have, or start empty. A copy stands on its own: it runs its own
services with its own data, and nothing you do there touches the environment it came from. When a
change works there, you sync it into production. Sync works both ways: from production, sync
staging's changes in; from staging, sync production's.

```mermaid
flowchart LR
  staging["staging, copied from production"] -- "Sync from staging: its changes, ready to deploy" --> prod["production"]
  prod -- "Sync from production: its changes, ready to deploy" --> staging
```

The steps below make `staging` for a project `my-app` with a `web` service and a `postgres`
database, so staging gets its own copy of both and its own data. Use your own services' names.

## Create staging

1. Click **production** in the top bar, then **New environment**.
2. Enter the **Name** `staging`, and leave **Copy from** on `production`.
3. Click **Create environment**. Staging's canvas opens with `web`, `postgres` and its volume
   staged, not deployed.
4. Click **Deploy**.

![The New environment dialog, copying production](../images/new-environment-dialog.png)

A copy brings production's services, variables, volumes and configs, and nothing else: no data,
no deploys. Staging's database starts empty. To fill it with test data, run your seed command once
staging is up, for example with `ployz exec web --env staging -- pnpm db:seed`.

Nor does Ployz copy secrets: by design, a copy never gets the other environment's secret values.
Each sealed variable in staging starts **Not set**, and deploys leave it out until you set it. Each
service's card says how many, like `1 not set`: open its **Variables** and choose **Set value** on
each. A [generated value](../services/variables.md#generate-a-value), like a database password
Ployz made for you, gets a new one in staging.

A variable that points at another service, like `${{ postgres.PLOYZ_PRIVATE_DOMAIN }}`, points at
staging's own copy. To have staging use a service that runs in another environment, set its
address as a plain value instead, like `ployz set web.env.DATABASE_HOST=db.internal.example`.

Staging remembers where it came from: its settings show **Copied from production**, and
`ployz env ls` lists it under COPIED FROM. That's a label only. Staging keeps running if you delete
production.

From the CLI, copy with `ployz env new staging --from production`, then `ployz deploy --env
staging`. Leave out `--from` for an empty environment.

## Test staging at its own address

Each copy with a generated address gets its own, with `-staging` added: if production's `web` is
at `web.acme-x7q2.ployz.app`, staging's is at `web-staging.acme-x7q2.ployz.app`. Open it to try
your app against staging's own data.

To move between staging and production, click the environment's name in the top bar.

![The environment switcher: production, the default, and staging](../images/environment-switcher.png)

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

### Start with an empty environment

1. Click the environment name at the top of the page, then **New environment**.
2. Enter a **Name**, choose **Empty**, and click **Create environment**.

It starts with no services or variables, so you add them yourself.

### Bring production's changes into staging

A copy doesn't change when production does. To get what production changed since, open staging's
canvas, click **Sync**, and pick production in "Sync from production". Any other environment of the
project works the same way. Deploy staging to run what you brought in.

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
disabled. `ployz env ls` shows which are Protected. Preview environments can't be Protected. Turning protection off from the CLI shows what it changes and asks yes or no. An agent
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

Only an owner or admin can make a CI key for a Protected environment. A member who tries
sees "production is Protected; only an owner or admin can make a CI key for it." Making the key
is their approval: its deploys there run without waiting for anyone. **Organization → Tokens**
shows **Deploys without approval** on the key, and `ployz permissions` lists the rule. If the
person who made it stops being an owner or admin, or someone removes the rule, its deploys there
wait for an owner or admin to approve each one. In CI, by default, such a deploy stops at once
with exit 4 and the approval link:
`shop/production is Protected, so this CI key's deploys there wait for an owner or admin to approve them.`
A key syncs there without waiting, and cancels a deploy someone else started. A CI key can't destroy, so a deploy that would remove something is refused, even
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
repository or change the deploy branch.

Protected guards what runs through Ployz. An admin can open a shell on a server, and from there
reach any environment on it.

### Choose where an environment runs

Under **Settings → Environment → Region**, **Runs in** picks the [region](../services/regions.md)
whose servers run the environment's services, `default` until you pick another. It is a
staged change that waits for your next deploy. A service with its own counts for each region keeps
them.

### Delete an environment

1. Open the environment's **Settings → Environment**.
2. Click **Delete environment**. Ployz lists what goes, data included.
3. Type `my-app/staging` and click **Delete**.

![Settings → Environment: Delete environment](../images/environment-settings.png)

You can't delete a Protected one, or the default environment until you make another one the
default.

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
