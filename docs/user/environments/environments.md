---
title: Environments
description: Run staging next to production with its own services and data.
---

An environment is a full set of your app's services, variables and volumes, running apart
from the others. Every project starts with one, `production`. Another one, like `staging`, runs
its own services with its own data, and nothing you do there touches production.

Your servers know an environment by its name, `my-app--staging` for the project `my-app`, so it
exists once they run something in it. A project's production made before 0.5, named
`my-app-production`, keeps working; every other environment starts fresh as `my-app--<env>`.

## Create staging

In the dashboard, open the environment menu in the breadcrumbs, click **New environment**, enter a
**Name** and click **Create environment**. Its canvas opens empty: add services, then deploy.

From the CLI, stage a service in the new environment, then deploy it:

```sh
ployz service add web --project my-app --env staging --image ghcr.io/acme/web:1.5.0
ployz deploy --project my-app --env staging
```

Staging starts empty: add each service it needs, with its own variables and volumes. An
environment with no service doesn't exist, so `ployz env new` refuses and names these two
commands. Copying another environment, or syncing changes between two, isn't available in this
release, so stage each change in each environment you want it in.

`ployz env ls` lists the environments your servers run, and the ones you've staged.

## Change a setting in staging

Stage the change with `--env staging`, check it with `ployz diff --env staging`, and deploy it
there. Once it works, stage the same change in production and deploy it. See
[Deploy your changes](../deploy/deployments.md).

## Delete an environment

Stage removing every service in it, then deploy:

```sh
ployz env rm staging --project my-app
ployz deploy --project my-app --env staging
```

`ployz env rm` lists the services and asks you to type the environment's name; pass `--yes` in a
script. Nothing stops until the deploy.

Once no server runs a service in it, `ployz env ls` no longer lists it. Its volumes, with their
data, stay on their servers: deleting a volume isn't available in this release.

### Delete a project

A project leaves `ployz project ls` once none of its environments runs a service. Delete each of
its environments as above; their volumes stay on their servers.

Next: [give each environment its own variables](../services/variables.md).
