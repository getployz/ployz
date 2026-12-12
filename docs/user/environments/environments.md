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
Ployz made for you, gets a new one in staging. If a template is still waiting for a required
password in production, you must supply one for staging before it can deploy.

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
own. If you sync a template input that's still waiting for a required secret, production
can't deploy that service until you supply the secret there.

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
another under **Default environment** in **Settings → General**.

### Open an environment's settings

**Settings** is one page for the project, whichever environment you open it from. Under
**Environments**, each row shows an environment, what it was copied from and what agents ask
first. Click a row to open that environment's settings: Approvals, Region, Automatic deploys and
Delete this environment.

### Choose what asks first

In an environment's settings, under **Approvals**, two rows decide what an agent does here without a
person:

- **Agent deploys**: **Ask first** holds an agent's deploy until a person approves it. **Allow**
  lets it deploy.
- **Destructive deploys**: **Ask first** holds anything an agent does that removes a service or a
  volume, or restores a volume. **Allow** lets it go ahead once the agent confirms what it
  destroys.

Both follow the organization's, under **Organization → Permissions → Approvals**, until you pick
one here, and show what they follow, such as **Ask first (organization)**. Your own deploys and a CI
key's never ask. Only an owner or admin can change these. From the CLI, run
`ployz env asks production --agent-deploys allow`. See
[Permissions](../account/permissions.md).

### Choose where an environment runs

In an environment's settings, under **Region**, **Runs in** picks the [region](../services/regions.md)
whose servers run the environment's services, `default` until you pick another. It is a
staged change that waits for your next deploy. A service with its own counts for each region keeps
them.

### Delete an environment

1. Open **Settings** and click the environment under **Environments**.
2. Click **Delete environment**. Ployz lists what goes, data included.
3. Type `my-app/staging` and click **Delete**.

![An environment's settings: Delete environment](../images/environment-settings.png)

You can't delete the default environment until you make another one the default.

Deleting returns at once, and the environment goes to [Trash](#get-a-deleted-one-back). Its
services come off your servers right away. A server that's offline holds its part until it answers or you remove the
server, and Ployz names the server it waits on. If the delete fails, settings name each offline
server and link to its page, where you can forget it. Ployz tries again each hour, so it finishes within the
hour after that. A volume whose copies Ployz couldn't all check is
deleted only if you chose to delete every copy. Then a mirror of it made after the delete started
goes too.


### Delete a project

1. Open **Settings**.
2. Under **Danger**, click **Delete project**. Ployz lists what goes: every environment, with its services and data.
3. Type `my-app` and click **Delete**.

Only an owner or admin can delete a project. Like an environment, it goes to Trash with its
environments, and its services come off your servers right away.

Deleting with `ployz env rm` or `ployz project rm` asks yes or no first when it would take
something off your servers. An agent's delete asks a person first, unless the environment's
**Destructive deploys** is **Allow**. See
[Destructive actions ask first](../account/organizations.md#destructive-actions-ask-first).

### Get a deleted one back

A deleted project or environment waits in Trash for 7 days, then Ployz deletes it for good. Its
name stays taken until then. **Settings → Trash** is the single place to recover deleted projects,
environments, and standalone deleted volumes.

1. Open **Settings → Trash** for your organization.
2. Click **Restore** next to the project or environment. Each entry shows the primary volume data
   waiting on your servers that comes back when you restore and deploy. Mirror copies and volumes
   deleted earlier appear under **Deleted volumes** to restore separately.

Or from a terminal, where `ployz trash ls` lists what's in Trash:

```sh
ployz trash ls
ployz trash restore my-app/staging
ployz trash restore my-app
```

`ployz env restore staging` and `ployz project restore my-app` do the same by name.

It comes back with its settings, but nothing runs until you deploy it. Each volume's data waits in
its server's own trash for 7 days, and the deploy puts it back on the server the volume first
started on. A volume you moved comes back on the server you moved it to only if that server held
its only copy when you deleted, so remove its mirrors first with `ployz volume mirror rm`.
Otherwise its data waits in that server's trash and the deploy doesn't bring it back.

If you deleted a project for good, or deleted a single volume, its volume data still appears under
**Settings → Trash** while it remains on your servers. Click **Restore…** to restore it into any
live environment as a new volume, or run `ployz volume trash restore ID --server web-1 --into
data-restored --project my-app --env production`. See
[Get deleted data back](../services/volumes.md#get-deleted-data-back).

To delete a project or environment for good before 7 days pass, click **Delete** next to it in
Trash and type its name, or run `ployz trash rm my-app/staging`. Only a person can delete for good.
Ployz refuses it to the agents it [recognizes](../account/permissions.md#who-counts-as-an-agent).
A volume's data stays in its server's trash until that runs out.

Without Ployz Cloud, and for [preview environments](preview-environments.md), deleting is for good
at once.

**Next:** [give every pull request its own copy of your app](preview-environments.md).
