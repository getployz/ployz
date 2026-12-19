---
title: Production checklist
description: What to set up before you move real users to your app, and what Ployz doesn't do for you yet.
---

Ployz is young and changing quickly. Before you move real users to your app, work through this
list. Each item links to the page that does it.

> [!WARNING]
> A volume lives on one server. If its disk is lost, so is every write since your
> last [backup](services/backups.md).

## Before you move real users

- **Back up your data.** [Back up your volumes](services/backups.md) to your own
  bucket, and add a [mirror](services/move-copy-or-restore-a-volume.md) to each one you can't lose,
  so you can move it to another server.
  Or keep your hosted database and [point your app at it](services/databases.md#use-a-managed-database-instead).
- **Add a health check.** Without one, a new replica gets traffic about a second after it starts,
  ready or not. A crash after that second doesn't fail the deploy, and `ployz status` names the
  replica. See [Deploy without downtime](deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy).
- **Run two replicas on two servers.** With one replica on one server, one failure takes your
  app down. [Add a second server](servers/add-a-server.md), then
  [run more replicas](services/scaling.md#run-more-replicas). A service with a volume runs on the
  volume's server, one replica unless the volume [allows shared writes](services/volumes.md#share-a-volume).
- **Set CPU and memory limits.** Otherwise one busy service can use all of its server's CPU and
  memory and starve the others. See [Scaling](services/scaling.md#run-more-replicas).
- **Keep agents asking in production.** An agent's deploys, and anything destructive it does, ask
  a person first until someone changes that. In **Settings**, click production and check
  **Approvals** reads **Ask first**. See [Permissions](account/permissions.md#choose-what-asks-first).
- **Protect the branch.** A push to a branch a rule covers deploys at once, even when your tests
  fail. Require passing checks before a merge with GitHub branch protection. See
  [Who can merge](deploy/github.md#who-can-merge).
- **Use your own domain.** Generated addresses are for getting started. See
  [Add a custom domain](services/domains.md#add-a-custom-domain).
- **Look after your servers.** Ployz doesn't install OS updates or harden your servers. Log in
  with SSH keys, not passwords, and turn on automatic security updates (`unattended-upgrades` on
  Ubuntu). If you add a firewall, keep [these ports](servers/add-a-server.md#open-the-firewall)
  open. A reboot stops the services on that server until it's back.
- **Watch your app.** Ployz Cloud shows each service's [metrics](observe/metrics.md) and
  [logs](observe/logs.md), and emails each member when a service keeps crashing, a server goes
  offline, or a server's disk or a volume passes 90% full. With
  [Production](account/organizations.md#billing) it also checks every service with a public
  address, shows its [uptime](observe/uptime.md), and emails each member when it goes down or
  comes back up. Each person turns these on or off for themselves in
  [Notifications](account/notifications.md).

## What Ployz doesn't do yet

- **No automatic failover.** If a server dies, the services that ran only there stop, and a
  database on it is down until the server is back or you fail it over to its mirror. See
  [When a server goes down](services/scaling.md#when-a-server-goes-down).
- **No automatic rollbacks.** A failed deploy doesn't undo itself. Your servers keep the last 10
  versions of each service: roll one back from its **Versions**; see
  [History and rollback](deploy/history-and-rollback.md). A rollback lasts until your next push or
  deploy changes that service, so to keep it, revert the commit in Git too.
- **No Docker Compose files.** Add each container as its own service.
- **No autoscaling.** You choose the number of replicas.
- **Three roles.** An organization has owners, admins and members, with no finer permissions. See
  [Invite people](account/organizations.md#invite-people).

