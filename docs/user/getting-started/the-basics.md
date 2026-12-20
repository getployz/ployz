---
title: The basics
description: How your app is organized in Ployz, and how a change reaches your servers.
---

Picture boxes inside boxes: your organization holds your servers and projects, each project has
environments, and each environment runs services on your servers. Everything you change is a
draft until you deploy it.

```mermaid
flowchart TD
  org["Organization"] --> servers["Servers"] & project["Project: my-app"]
  project --> prod["Environment: production"] & staging["Environment: staging"]
  prod --> web["Service: web"] & pg["Service: postgres, with a volume"]
```

## How your app is organized

**Organization.** Ployz creates one for you when you first sign in. It holds your servers, your
projects and your billing. See [Organizations and billing](../account/organizations.md).

**Servers.** Linux servers you own or rent, with Ployz on them. Together they're your own small
cloud: they share a private network, and Ployz spreads your services over them. See
[Add a server](../servers/add-a-server.md).

**Project.** One app and everything it needs to run, like a web app, its worker and its
database.

**Environment.** One complete copy of a project, with its own services, variables, volumes and
addresses. Every project starts with `production`. Add `staging` to try changes without touching
production. See [Environments](../environments/environments.md).

**Service.** One thing that runs: a web app, a worker or a database. It runs a Docker image, as
one or more replicas.
[Service settings](../reference/service-settings.md) lists every setting.

**Volume.** A disk attached to one server, where a service keeps files across deploys and
restarts, like a database's data. The service that uses it runs on that server. See
[Volumes](../services/volumes.md).

An environment opens on its canvas, read live from your servers. Each service is a card.

## How a change ships

Every change you make is staged, like a draft, and the service reads **Staged**. Your servers
keep running what they ran until you click **Deploy** in the bottom bar: you read what your
passkey signs, approve it, and Ployz makes your servers match. The dashboard and the `ployz` CLI
share one draft per environment, so a change staged in one shows in the other. See
[Deploy your changes](../deploy/deployments.md).

Your servers keep the last 10 versions of each service, so you can roll back from **History**. See
[History and rollback](../deploy/history-and-rollback.md).
