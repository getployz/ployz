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
- **Trash**: volumes deleted on this server, which you can get back for a while. See
  [Get deleted data back](../services/volumes.md#get-deleted-data-back).

When you restore a server from a snapshot of its disk, Ployz picks its services back up as they
were when the snapshot was taken. Your next deploy updates them as usual.

## Change what a server does

Every server runs services, takes web traffic and runs builds. Change that from the CLI, as an
owner or admin. To split the work, for example a database server the internet can't reach, see
[Give servers different jobs](../services/scaling.md#give-servers-different-jobs).

### Turn services off

`ployz server set web-1 --accepts-services false` starts nothing new on the server. What already
runs there stays until you drain it. If no other server runs services, deploys fail until you turn
it back on with `--accepts-services true` or add a server.

### Drain a server

`ployz server drain web-1` turns services off for the server, then moves each service to your
other servers, one at a time. Each new replica runs the same image and serves before the old one
stops. Pre-deploy commands don't run. Over SSH or a key, it hands on the signed versions your
servers keep, and moves nothing if none is still valid.

A service stays on the server, and the drain says why, when:

- it uses a folder or a Docker volume on the server, or writes a volume there, since moving a
  volume isn't available in this release;
- no other server can take it, or a server it involves can't be checked right now;
- you stopped it with `ployz service stop`: start or remove it first;
- its replica here is the last one serving: deploy it to another server first;
- it runs a version nobody signed, which no other server will run: turn services off for the
  server, then run `ployz deploy` from an
  [approved device](devices-and-keys.md#what-needs-an-approved-device).

A drain that stops after turning services off leaves them off and says so. Turning them back on
doesn't move anything back.

Volumes Docker made with no name for the containers a drain removed, such as one a `postgres`
image makes when no volume is mounted at its data directory, stay on the drained server.
`ployz server volumes web-1` lists them, and
[`prune`](../services/services.md#delete-the-volumes-a-server-kept) deletes them.

### Turn web traffic off or on

`ployz server set web-1 --accepts-ingress false` stops the server serving your domains. When
another server takes web traffic, it keeps serving them; when this is the only one, they stop
working. Your generated addresses stop pointing at the server within the hour, and until then,
visitors sent to it get no answer. To keep the internet out for good, also close ports 80 and 443
in its firewall. `--accepts-ingress true` turns it back on.

When you deploy a service with a domain, every server must confirm the change, so a server that
doesn't answer can hold up the deploy even with web traffic off.

## Set a server's region

`ployz server set web-1 --region fsn` puts the server in a region, and `--pool NAME` in a pool.
Only the label changes: nothing restarts or moves. On the **Servers** page, **Name regions** gives
each region a name that shows only in Ployz Cloud. See [Regions](../services/regions.md).

Next: [keep your servers up to date](upgrade-servers.md).
