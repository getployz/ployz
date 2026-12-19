---
title: Manage servers
description: Check your servers, see what runs on each, change what a server does, and set its region.
---

The **Servers** page lists every server in your organization. Open one to see what runs on it,
change what it does, or put it in a region. To add one, see [Add a server](add-a-server.md).

## Check your servers

Each row shows a server's name and the services on it, up to three by name and then a count like
**+2**. A green dot means the server is online, and the row says nothing more. A row names its
status only when someone should look.

![The Servers page, listing each server, what runs on it and its status](../images/servers-page.png)

| Status | What it means |
| --- | --- |
| Green dot, no word | The server is up and in touch with your other servers. |
| **Building** | Online, and running builds right now. |
| **Degraded** | Online, but its storage stopped answering. See [A server shows Degraded](../troubleshooting/servers.md#a-server-shows-degraded). |
| **Offline** | Your other servers can't reach it. See [A server shows Offline](../troubleshooting/servers.md#a-server-shows-offline). |
| **Unknown** | Ployz can't tell whether it's up. Check it as you would an offline one. |
| **Queued**, **Upgrading** | Waiting for its upgrade, or upgrading now. See [Upgrade servers](upgrade-servers.md). |
| **Upgrade failed**, **Didn't upgrade** | Its last upgrade failed, stopped partway or ended unseen, or never started. See [When an upgrade fails](upgrade-servers.md#when-an-upgrade-fails). |

When the list is wide enough, each row also shows the server's region and how much of its CPU and
memory is in use now. A dash means no recent reading reached Ployz.

A server that can hold [managed volumes](../services/volumes.md) shows nothing about storage.
**Docker only** means it holds plain Docker volumes only; see
[Start without ZFS](add-a-server.md#start-without-zfs). **Volume support unknown** means Ployz
couldn't confirm that managed volumes are available. If it appears after a restart, run
`sudo zpool status` on that server to check that its storage came back before you replace or remove
any volumes.

From the CLI, `ployz server ls` lists your servers and `ployz server show web-1` shows one. If the
page shows **Can't reach your servers right now**, see
[Troubleshooting servers](../troubleshooting/servers.md#cant-reach-your-servers-right-now).

## See what runs on a server

Click a server. Its page shows its status and public IP address, then:

- **Resources**: CPU, memory and disk in use now, then charts of CPU, memory and network over the
  range you pick, from **1h** to **30d**. The disk bar splits used space by what uses it, such as
  **Volumes**, **Mirrors** and **Logs and metrics**. While the server is offline, the page leaves
  Resources out. See [Metrics](../observe/metrics.md).

  ![A server's Resources: CPU, memory and disk meters over CPU, memory and network charts](../images/server-resources.png)

- **Host**: what the server reports about its OS: **Swap**, whether a **Reboot** is needed to
  finish an update, **Automatic OS updates**, **SSH password login** and the **Open ports** that
  answer on a public address. Ployz only reads these and never changes them, and a firewall in front
  of the server can still block a listed port. A server that runs builds with little memory and no
  swap warns that builds can run it out of memory.
- **Running here**: each service on the server, with the CPU and memory it uses there now. Past
  five, **All 12 services** opens the full list. While the server is offline, each one says whether
  it's **Still on** another server or **Down**.
- **Ployz**: the release it runs. See [Upgrade one server](upgrade-servers.md#upgrade-one-server).
- **Trash**: volumes deleted on this server, which you can get back for a while. See
  [Get deleted data back](../services/volumes.md#get-deleted-data-back).
- **Services**, **Web traffic**, **Builds** and **Placement**: what the server does. See below.
- **Danger**: [remove or forget the server](remove-a-server.md).

![A server's page: Running here with each service's CPU and memory, then Services](../images/server-running-here.png)

An entry marked **Not in any Project** is left over from a deleted environment; see
[Clean up after a deleted environment](remove-a-server.md#clean-up-after-a-deleted-environment).

When you restore a server from a snapshot of its disk, Ployz picks its services back up as they
were when the snapshot was taken. Your next deploy updates them as usual.

## Change what a server does

Every server runs services, takes web traffic and runs builds. To split the work, for example a
build server or a database server the internet can't reach, see
[Give servers different jobs](../services/scaling.md#give-servers-different-jobs). For **Run builds
here** and **Builds at once**, see [Where builds run](../builds/where-builds-run.md#build-on-your-servers).
Only owners and admins can change what a server does.

### Turn services off

Under **Services**, turn off **Run services here** and nothing new starts on the server. What
already runs there stays until you drain it, or until your next deploy moves it to your other
servers. If no other server runs services, deploys fail until you turn the switch back on or add a
server.

### Drain a server

To move everything off now, click **Drain** and confirm. The dialog lists what runs on the server
and badges what won't move:

- **Skipped**: no project owns it, so the drain leaves it where it is.
- **Stays**: its data is on this server, with the reason. See
  [Services with a volume](#services-with-a-volume).
- **Global**: it runs on every server, and it stops the drain before anything moves. See
  [Move a service off `deploy.mode: global`](../troubleshooting/servers.md#move-a-service-off-deploymode-global).

The drain turns services off for the server, then moves each service to your other servers, one at
a time. Each new replica runs the same image and serves before the old one stops, so your app stays
up. Pre-deploy commands don't run, and nothing is deployed. You can leave the page while it runs.

Drains in one organization run one at a time: a second one reads **Queued · Waiting on web-1**. If
your servers don't answer when a drain's turn comes, it reads **Waiting for your servers to answer**
and keeps trying for 15 minutes, then reads **Drain didn't start. Try again.** with nothing changed.
While a drain runs, you can't turn **Run services here** back on.

A service stays on the server, and the **Drain** row says why, when:

- it uses a folder or a Docker volume on the server, or writes a volume there;
- a deploy of it hasn't finished: deploy it first;
- no other server can take it, or a server it involves can't be checked right now;
- its image is named by a tag and only servers on an older Ployz could take it:
  [upgrade them](upgrade-servers.md), then drain again;
- you stopped it with `ployz service stop`: start or remove it first;
- its replica here is the last one serving: deploy it to another server first;
- it runs a version nobody signed, which no other server will run: turn off **Run services here**,
  then run `ployz deploy` from an [approved device](devices-and-keys.md#what-needs-an-approved-device).

When anything stayed or failed, or the drain stopped early, the button reads **Drain again**. A
drain that stops after turning services off leaves them off and says so; turn **Run services here**
back on if you want the server to run services again. Turning it back on doesn't move anything back.

Volumes Docker made with no name for the containers a drain removed, such as one a `postgres`
image makes when no volume is mounted at its data directory, stay on the drained server.
`ployz server volumes web-1` lists them, and
[`prune`](../services/services.md#delete-the-volumes-a-server-kept) deletes them.

`ployz server drain` moves copies as your approved device. Over SSH or a key, it sends each
copy with the signed version your servers kept of it: each server keeps the last 10 signed
versions of every service it ran. When no server keeps one your servers still accept, because
its key was removed or its versions were forgotten, the drain changes nothing:

```text
error: shop--production/api can't move off web-1: no Server keeps a signed version of what runs there that your Servers still accept. Drain it from an approved Device.
```

### Services with a volume

A drain doesn't move a service that writes a [volume](../services/volumes.md) on the server, since
its data is there. [Move each](../services/move-copy-or-restore-a-volume.md#move-a-volume) with
**Move to…** on its volume, then deploy, before or after the drain.

### Turn web traffic off or on

Under **Web traffic**, the line under **Takes web traffic** says where your domains point, such as
**Your domains point at 203.0.113.10**, or **Serves visitors through Cloudflare Tunnel** with a
[tunnel](../services/cloudflare-tunnel.md).

Turn it off and a dialog lists the domains pointed at your servers. When another server takes web
traffic, it keeps serving them; when this is the only one, the dialog warns that they stop working.
Click **Stop**: the row reads **Stopping…**, then **Web traffic is off.** Your generated addresses
stop pointing at the server within the hour, or when you click **Check again** under **Domain** in
**Organization → General**. Until then, visitors sent to it get no answer. To keep the internet out
for good, also close ports 80 and 443 in its firewall.

Turn it on and the row reads **Starting the web server…** until the web server runs there, then your
domains point at it. When it can't start, for example because something else holds port 80, the
switch goes back off and the section reads **Couldn't start web traffic** with the reason. Fix the
cause and click **Retry**.

When you deploy a service with a domain, every server must confirm the change, so a server that
doesn't answer can hold up the deploy even with web traffic off. The
[Ployz agent](../account/agent-sidebar.md) can turn web traffic off, but not on.

## Set a server's region

A region is a name your servers carry, like `fsn` for Falkenstein. Each environment runs its
services on its region's servers; see [Regions](../services/regions.md). A server with no region is
in `default`.

1. Open the server. Under **Placement**, open **Region**.
2. Pick a region by its name, or choose **New region…**, type a name like `Sydney` and press
   Enter. A name another region already has is refused.
3. When services on the server belong to an environment in another region, **Move web-2 to
   Sydney** lists each one and what the next deploy does with it: another server in its region
   takes it, such as **→ web-3**, or it **Waits for a server in Falkenstein** and keeps running on
   web-2 until one is there. Click **Move server**.

Only the label changes: nothing restarts or moves until your next deploy. If the server hasn't
picked up the change, the row says so, with **Try again**. Only owners and admins can set a region.
From the CLI, `ployz server set web-1 --region fsn` sets a region, `ployz region ls` lists them and
`ployz region rename` renames one.

**Pool**, under **Placement**, keeps the server for the services whose replicas name that pool; see
[Run replicas on chosen servers](../services/scaling.md#run-replicas-on-chosen-servers).

### Rename a region

A region has a key, the label its servers carry, and a name, which Ployz shows: **Default** for
`default` and the key for any other, until you rename it. On the **Servers** page, click **Rename
region**, pick the region, type its new name and click **Rename region**. A name is 1 to 40
characters. Only the name changes, so no service moves or restarts.

Next: [keep your servers up to date](upgrade-servers.md).
