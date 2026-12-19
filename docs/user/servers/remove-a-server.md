---
title: Remove a server
description: Remove a server, forget one that's gone or every server you deleted, and clean up after a deleted environment.
---

Removing a server takes it out of your cluster and revokes its keys. Forgetting does the same for a
server that can't answer. Neither touches the server itself: its containers keep running until you
uninstall Ployz there, and its data stays on its disk.

## Remove a server

> [!WARNING]
> A volume whose only copy is on the server is lost to your cluster with it. Copy off any data you
> need first.

1. [Drain the server](manage-servers.md#drain-a-server) to move its services off. While services
   still run there, **Danger** on its page says how many, next to a **Drain** button.
2. Click **Remove server**. The dialog lists the volumes only that server holds, each with its
   project and environment, such as `pg-data` in `my-app/production`. A volume with a writer or a
   mirror on another server isn't listed.
3. Type the server's name, click **Remove**, then choose **Use passkey**.

<!-- screenshot: the Remove web-2? dialog listing one volume, with the name typed -->

Your passkey approves that one removal, and the server that carries it out checks it. Use a passkey
your servers trust; if yours isn't, the dialog links to **Security**. For 15 minutes afterwards, the
dialog doesn't ask again in that browser; see [This browser](../account/security.md#this-browser).
If the removal fails, **Try again** sends it again without asking for your passkey.

Your next deploy starts the replicas that ran on the server on your other servers, except for
services whose volume was on it; see
[When a server goes down](../services/scaling.md#when-a-server-goes-down). Until then,
`ployz status` names each service left with no replicas.

A member can't remove or forget a server, so the dialog ends in **Ask to approve** instead. That
asks for exactly that removal and gives you a link to send to an owner or admin. When one of them
approves it with their passkey, the removal runs as them. You can't ask for your only server this
way.

If none of your other servers answers Ployz Cloud, the removal fails, names them and changes
nothing: bring one back online, or forget the ones that are gone, then remove the server again.

From the CLI, `ployz server rm web-2` lists the same volumes and asks first. It works only from an
[approved device](devices-and-keys.md#what-needs-an-approved-device) or over SSH on a server, and
stops before changing anything elsewhere. After the removal it names any service that now runs no
replicas, and prints `ployz deploy` as the next step.

### Your last server

Removing your last server sends it nothing: Ployz Cloud lets go of your cluster and drops its keys.
Your projects and settings stay, and nothing deploys until you [add a server](add-a-server.md). The
server keeps running its containers: run `sudo ployz-uninstall` on it to stop them, or
`ployz server add --reset` to use it again.

### What happens to the removed server

Ployz stays installed on it, and its containers keep running. A server that was cut off from the
others when you removed it keeps running what it ran, a database included, so make sure its old
copy is stopped before you start another.

To stop its containers and remove Ployz, run `sudo ployz-uninstall` on the server. Docker, your
images and your volume data stay on the disk. If it says
`Ployz mutation or installation is active; retry uninstall`, wait for the upgrade or install to
finish and run it again.

A removed or forgotten server stays out: each of your servers that has seen it go refuses it from
then on. To add the same server again, run `ployz server add --reset` with a new token; see
[A forgotten server is refused when you add it again](../troubleshooting/servers.md#a-forgotten-server-is-refused-when-you-add-it-again).
`--reset` asks first. It empties `/var/lib/ployz`, apart from its `prepare/` folder, so keep nothing
of your own there. It can delete the server's mirrors, so don't use it while a mirror there may be
the last copy of a volume. It keeps the server's volume data: its volumes come back with no writer,
so the next deploy names each one with a `ployz volume restore` line to run before you deploy again.

## Forget a server that is gone

If a server is gone for good, forget it. Forgetting takes it out of your cluster even when it can't
answer. The volumes it held come back only where they have a
[mirror](../services/volumes.md#when-its-server-goes-down); the rest are lost with it.

1. Open the server. While it shows as **Offline**, **Danger** offers **Forget server**.
2. Click **Forget server**, type its name, then click **Forget** and verify with your passkey, as
   for a removal.
3. Deploy, so its services start on your other servers.

When the server still shows as up but doesn't answer, forget it from the CLI:

```sh
ployz server forget web-2
```

It names each volume whose only copy is on the server, then asks. Since a forgotten server may still
run its replicas, it says no copies were seen on your other servers rather than that a service runs
none.

When it's your only server, **Forget server** forgets it as in
[Forget servers you deleted](#forget-servers-you-deleted). When none of several servers answers,
forget them all that way.

## Forget servers you deleted

If you deleted all your servers at your provider, forget them:

1. Go to **Organization** and, under **Danger**, click **Forget servers**. When the **Servers**
   page can't reach your servers, **Forget them and start over.** opens the same dialog. Only an
   owner or admin, or [Ployz support](../account/organizations.md#let-ployz-support-in), can forget
   servers.
2. Ployz lists the servers and their volumes. Type your organization's slug and click **Forget
   servers**.

Ployz refuses while any server answers, or reported to Ployz Cloud in the last 10 minutes. A server
that still reports is running, often one that can't reach `relay.ployz.dev`. Your projects, settings
and deployment history stay, but volume data on the forgotten servers can't be recovered.

Forgetting also deletes your organization's enrollment tokens, so an install line you printed
earlier stops working: make a new one for each server you add. Once a server joins, deploy your
environments to it. If your organization has sealed values and a [recovery code](recovery-code.md),
that server's sealed values stay locked until you give it the code with `ployz recover`, or you
[start fresh](recovery-code.md#start-fresh).

## Clean up after a deleted environment

If removing an environment stopped partway, its services and volumes can stay on your servers.
Open a server: under **Running here**, **Namespaces no Project owns** lists what's left, each
marked **Not in any Project**. Click **Remove** on one, type its name and confirm. That deletes its
containers and its volumes, data included, from every server.

From the CLI, `ployz server clean` lists the same, and `ployz server clean --namespace
my-app-staging` removes one after it asks. Signed in to Ployz Cloud, run it without `--context` or
`--connect`, which it refuses, since it checks your organization's environments.
