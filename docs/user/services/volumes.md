---
title: Volumes
description: Keep files across deploys and restarts.
---

A deploy can replace your service's containers. A volume is a folder that survives:
whatever your service writes there is still there after deploys and restarts. Use one for
uploads, a SQLite file or a database's data. [Databases](databases.md) come with one.

Think of a volume as a disk plugged into one of your servers: every service that mounts it
runs on that server.

## Add a volume

1. Open your environment and click **Create**, then **Volume**. Right-clicking the canvas
   works too.
2. Enter a **Name**, like `uploads`, and a **Storage limit (GB)**. Names use lowercase letters,
   digits and hyphens. Anything else is converted, and the field shows the name it saves as. With
   Ployz Cloud you can [grow the limit](#choose-the-storage-limit) after you deploy. Click
   **Create volume**.
3. Click the new volume, then **Mount on a service**. Pick the service, enter a **Directory** inside
   its containers, like `/app/uploads`, and click **Mount**.
4. Click **Deploy**.

![A volume's panel: its storage limit and where it is mounted](../images/volume-panel.png)

The volume shows as a tray under the service's card, and your app reads and writes files at
that directory. Open the menu at the end of the mount's row and choose **Edit directory** to move it.
Manage mounts from the volume's panel. Mount forms appear when you choose an action, and keep
your entered directory if a write fails.
Each directory holds one volume or config, so choose another directory if the service already
mounts one there; `/data/` and `/data` are the same directory. A volume can't mount under `/proc`,
`/sys` or `/dev`, which the kernel fills. These rules hold for every change, not only the one you
type: a discard, a sync from another environment or a restore from history that would break one is
refused the same way. A mount saved before these rules existed doesn't block your other changes.

`ployz volume ls` lists an environment's volumes and what the next deploy does to them. For each
deployed managed volume it also asks your servers which one writes it, how much of its storage
limit it uses, and how its mirrors stand, such as "Not protected yet" or "Live · 6 min old".

`ployz volume inspect data` shows the same for one volume, line by line: the server that writes it
and what runs on it, the space it uses with what its snapshots hold on top, each mirror with its
server, state and size, and each copy that isn't in use, with why, such as an old copy a move left.
With `--json`, both answer under `places`, so a script or an agent reads each mirror's server and
name instead of guessing them. A server that doesn't answer is named with why.

Once a volume's data passes 90% of its storage limit, `ployz volume ls` and `ployz volume inspect`
read "Nearly full: 7.3 GB of 8 GB", and its server logs a warning every hour until it drops below.

## Choose the storage limit

The limit starts at 5 GB. A volume can't grow past it: once it's full, writes fail. The whole
limit is set aside on the server's disk, so a deploy fails if no server has room for it.
Volumes a deploy deletes free their space only after it succeeds, so they don't make room for new
volumes in the same deploy. To make room, remove the new volumes, deploy, then add them again.
A deleted volume's data waits in its server's trash for 7 days and keeps its space until then.
Ployz never grows a server's storage to hold its trash: when a volume fits only once the trash
is emptied, the deploy fails and says how much the trash holds, until when, and how to empty it.
On a server whose volumes live on its main disk, that storage keeps the space its volumes once
needed. Once its last volume is deleted and its trash is empty, Ployz gives that space back to the
disk within the hour.
A server whose own disk has no room left to grow its storage says only that.
`--size` refuses a limit under 0.1 GB, whether you add a volume or change one.

You can change the limit in the volume's **Settings**, under **Space**, or with
`ployz volume set data --size 10`, until a deploy starts creating the volume. A deploy refused
before it starts, for example because its plan finds no server with room, leaves the limit
editable, and so does a deploy while no service mounts the volume. Once a deploy starts creating
the volume, the limit is fixed in the panel. If that deploy then fails before any server holds the
volume, `ployz volume set data --size 10` still changes it: Ployz checks every server, finds no
copy, and your next deploy creates the volume at the new limit. It refuses while a deploy is under
way and for 10 minutes after one ends, however it ended, since a server may still be creating the
volume; run it again after that. It also
refuses while a server reports no managed storage, since Ployz can't tell whether that server holds
a copy. If a deploy creates the volume while the change is in progress, Ployz resizes the copy that
deploy made instead, or, if that deploy is still under way or just ended, stops and asks you to run
it again in a few minutes. Once the volume deploys, you
can grow it on Ployz Cloud while its service keeps running. Type a larger **Storage limit** there
and click **Grow**. The panel shows the resize until it ends. Before you confirm,
it refuses a smaller limit, and a server whose Ployz is too old to grow it or that isn't reporting
to Cloud. You can also grow it from the CLI, which goes through
Ployz Cloud too:

```sh
# Grow the data volume to 20 GB on every server that holds a copy
ployz volume set data --size 20 --wait
```

Without Ployz Cloud, a deployed volume keeps its limit: `ployz volume set --size` refuses and
says so.

Ployz grows each mirror first and the copy your service writes to last. If one server holding
a copy has no room, Ployz refuses the whole resize, names that server, and the volume keeps its
old limit. `ployz volume runs data` shows how a resize went. The new limit isn't a staged
change: `ployz diff` shows nothing, and your next deploy leaves the service's container alone.
A Docker volume has no limit to grow. A version saved before a resize, grow or shrink, deploys
at the size the volume holds now.

To shrink a deployed volume, run the same command with a smaller number:

```sh
# Shrink the data volume to 8 GB on every server that holds a copy
ployz volume set data --size 8 --wait
```

Ployz shrinks the copy your service writes to first, then each mirror. A volume can't shrink
below what it holds plus some headroom: 10% or 1 GB, whichever is larger. If a server's copy
holds too much for the new limit, Ployz names the server and the smallest size it accepts,
rounded up to a whole GB, and stops; a server whose Ployz is too old to shrink is named too. If the
copy your service writes to refuses, the volume keeps its old limit. If a mirror refuses after that
copy shrank, the volume has its new limit: free space in it, run `ployz volume sync data` so the
mirror's copy follows, then run the same `ployz volume set` again. A shrink asked while a deploy
of the environment is in flight is refused before any copy changes and names that deployment: run
the same command again when it ends. A shrunk volume has less free space, so it may fill up sooner.

Running `ployz volume set data --size 8` with the size the volume already has asks every server
to hold that size. That is how to finish a shrink a mirror refused or one that was interrupted:
a copy still larger is shrunk to it. It only lowers a copy, judged from Ployz's latest reading of
each server's copy. If a server holds less than the
volume's limit, Ployz refuses and tells you to run `ployz volume set` with the size that server
holds, then again with the size you want, to grow it. If Ployz has no fresh reading of a server's copy,
it refuses and asks you to try again in a moment.

The dashboard doesn't show how full a volume is yet:

```sh
# CLI-only for now: how full is web's volume?
ployz exec web -- df -h /app/uploads
```

## Share a volume

By default, only one container writes to a volume. A service with a volume runs one replica, and no
other service can mount it. To run more replicas, or to mount it in several services, turn on
**Allow shared writes** in the volume's **Settings** tab, under **Space**. From the CLI:

```sh
ployz volume set uploads --shared-writes
```

Do this only if your app copes with several writers at once; a database's data directory
doesn't. Everything that mounts the volume still runs on its server.

The setting saves at once, without a deploy. Servers take it from the next deploy, which tells
each server which volumes its containers may share and replaces the containers that mount the
volume. Turning it off reaches them the same way.

To turn it off, first leave one writer: set the service to 1 replica, unmount the volume from the
other services, and deploy. Ployz refuses to turn it off while several replicas or services still
write to the volume, in your changes or in what's deployed. Then turn it off and deploy again.

A server older than this release doesn't know about sharing, so it refuses every container that
mounts a volume with shared writes on, and the deploy fails on that server. Update the server, then
deploy again.

A server also won't start a container on a managed volume without shared writes while another
container still runs on it there. The deploy fails and names the service still running and where it mounts the volume.
Deploy again, or stop that service first. A deploy that unmounts the volume from one service and
mounts it on another starts the new one after the old one's container is gone, so it doesn't fail
this way. If the old one can't deploy, the new one isn't started either. Two services can't swap
volumes in one deploy: unmount both and deploy, then mount each on its new service and deploy
again. A
[pre-deploy command](settings.md#pre-deploy-command) runs beside the serving copy as before.

## When its server goes down

> [!WARNING]
> In the private 0.5 preview, a server that's cut off can still be writing. Forgetting
> it won't stop it. Keep the copies and restore contact with the writer. If a move
> lost its reply, reconnect the destination and deploy again to finish the move.
> For a separate copy of the data, [restore a backup into a new volume](backups.md#restore-a-backup).
> Check the backup time and keep the two databases separate until you've accounted for
> any newer writes. The offline failover and **Start anyway** steps below apply only to 0.4.

The services that mount the volume stop until the server is back. Nothing moves to another
server on its own, and neither the CLI nor Ployz Cloud [moves](move-a-volume.md) a volume while
its server is down: that server may still be writing to it. With a mirror, the volume's
**Copies** says "web-1 is not answering", which changes are lost, like "Changes after 10:36
lost", and that the mirror can take over once web-1 is forgotten. Under **Live**, web-1 reads **Not answering** instead of
**Live**. It names no time: Ployz doesn't know when web-1 stopped.

1. Wait if web-1 is coming back. When it answers again, its services start and nothing is lost.
2. If it's gone for good, an owner or admin
   [forgets it](../servers/manage-servers.md#forget-a-server-that-is-gone) on its server page.
   Copies links there.
3. Fail over to the mirror:

   ```sh
   ployz volume failover data
   ```

   It picks the mirror with the newest point, or the one you name with `--to web-3`, and asks
   first: `db may still be running on web-1, and writes to data after Dec 5 10:30 UTC (52m ago)
   may be lost. Start db on web-3 from its Mirror?` Your yes is signed with this computer's
   device key, so log in with `ployz login` first. It lands the mirror's point in a new volume on
   web-3, mounted in place of `data`, which stays, not in use. If no answer comes back, run the
   same command again: it sends the failover you already signed instead of asking again. Naming
   another server with `--to` is refused until you finish or drop that earlier failover. A
   mirror is refused when web-1 handed `db` on after the mirror's last full pull.
4. Deploy. The services that mount it start on web-3.

### If the old server comes back

A server that comes back after a failover may still start its old copy of the service. When it
restarts, it waits for its first check of its routes, then asks your other servers. If one of
them says a failover went past it, the old copy stays stopped. A deploy warns about it either way:
`An old db on web-1 is kept stopped. Retire it there so it never starts again.`, or
`In use by an old db on web-1. Retire it there to stop it for good.` Retire it:

```sh
ployz volume retire data-2 --on web-1
```

Retire is signed like a failover. It stops whatever runs on web-1 on the volume, keeps its data
there read-only and not in use, and the old copy never starts again.

Once web-1 has learned a failover went past it, a deploy doesn't start the service there either,
even after web-1 restarts. It asks the failover's server first. While that server still has the
service, the deploy fails with `db failed over to another Server, so it doesn't start here.` When
that server doesn't answer, the deploy fails until it does, and if it's gone for good, see
[When the failover's server is gone for good](#when-the-failovers-server-is-gone-for-good). If the
service moved on from there, the next deploy asks the server it moved to. Once the failover is
retired, web-1 deploys as before; retiring a failover that never started tells web-1 right away when
it answers.

### When the failover never started

If the failover's copy on web-3 never started and web-1 came back, web-1 holds the newest data and
nothing was lost. While `db` runs on web-1, a deploy doesn't start the failover: it leaves `db` on
web-1, deploys your other services and says `db still runs on web-1, and its failover to web-3
never started, so this deploy leaves db on web-1.` Keep it there by retiring the failover:

```sh
ployz volume retire data-2 --on web-3
```

This drops the failover and discards it, so `db` mounts `data` again and the next deploy leaves it
running on web-1. If the failover was dropped another way and is still staged, deploys keep
leaving `db` on web-1 until you run the same command, which then only discards it. To run `db` on
web-3 after that, [move it](move-a-volume.md) there.

If `db` isn't running on web-1, a deploy finishes the failover: it starts `db` on web-3 from the
mirror's point and keeps the copy on web-1 stopped. To keep web-1's newer data instead, retire the
failover the same way before you deploy, then deploy to start `db` on web-1 again.

Retiring the copy on web-1 instead is refused, since web-1 holds the newest data. If web-1's copy
was already retired and web-1 was the last server to run `db` before the failover, retire the
failover first, then start web-1 again:

```sh
ployz volume retire data-2 --on web-3
ployz volume start-anyway data --on web-1
```

It starts from web-1's own data, so nothing is lost. Deploy next. A deploy names this case too: `db's
failover to web-3 never started, and its copy on web-1 was retired.`

If the failover starts after you checked, web-3 refuses the retire, since it now holds the newest
data.

### When a deploy handed it to a server that stopped answering

> [!IMPORTANT]
> In the private 0.5 preview, reconnect the destination server and deploy
> again. If the server is gone for good, keep the old copy intact and
> [restore a backup to a separate volume](backups.md#restore-a-backup).
> Only 0.4 offers the **Start anyway** option described below.

If a deploy moved the service and the server it moved to stopped answering, the deploy fails. When it
can't tell where the service is, it says:

```
db is stopped on web-1: web-2 stopped answering during the move, so Ployz can't tell if db is there. Deploy again once web-2 answers, or start db on web-1 by running ployz volume start-anyway data-2 --on web-1 in this deploy's Project and Environment.
```

When web-2 stops answering after the service started there, the deploy names the same command in
the line about the old copy it couldn't bring back, and `ployz status` names it for the stopped
copy on web-1 instead of `ployz service start`.

If the deploy or `ployz status` printed that, deploy again once web-2 answers, or start it again
where it was, on its own data:

```sh
ployz volume start-anyway data-2 --on web-1
```

It asks first, names the point it starts from, and says that anything the silent server wrote
after it may be lost. It refuses while the server it moved to still answers. If no answer comes
back, run it again: it sends the same signed Start anyway. Deploy next. While web-2 is away,
a deploy holds back only the services that mount a volume web-2 may hold, and deploys the rest.
A mirror the silent server holds from before the move shows under **Copies** as an old copy, not
as a mirror.

A failover and Start anyway take a service that mounts one managed volume. A service on two or
more is refused before anything is signed.

### What Ployz can't cover

A server that only lost its network and never restarted keeps its old copy running until you
retire it once it answers. A server that restarts while every server that went past it is away
starts its old copy as before, after 3 seconds of asking, and a deploy can start it there too
until that server has heard about the failover from another server. And a server a deploy in flight was
handing the service to may run a copy too: the failover question names it as a server where the
service may still be running.

To keep deploying your other services meanwhile, see
[When a server goes down](scaling.md#when-a-server-goes-down).

#### When the failover's server is gone for good

If the server a failover went to is gone for good, web-1 keeps refusing to deploy the service:
`db failed over past this Server, and web-3 doesn't answer, so it doesn't start here.` The
refusal ends with web-3's server ID. Ployz has no command for this yet. To deploy on web-1 again:

1. Make sure web-3 never runs `db` again, and that it didn't hand `db` to another server that
   still runs it. If web-3 is still in the cluster, forget it with `ployz server forget web-3` so it
   can't come back.
2. On web-1, as root, delete the marks that name web-3, using the ID from the refusal:

   ```sh
   sqlite3 /var/lib/ployz/machine.db "DELETE FROM passed_over WHERE json_extract(mark, '$.holder') = 'WEB3_ID'"
   ```

3. Deploy. `db` starts on web-1 from web-1's own data.

> [!WARNING]
> If web-3, or a server it handed `db` to, still runs `db`, web-1 now runs a second copy, and
> whatever one of them writes is lost. Anything web-3 wrote after the failover is lost either way.

> [!WARNING]
> A volume lives on one server. Add a [mirror](mirror-a-volume.md) to keep a backup
> of it on another of your servers. A mirror holds the data as of its last refresh, nothing
> newer, and Ployz doesn't switch to it on its own. A snapshot isn't a backup: it stays on the
> volume's own server and is lost with it.
>
> A mirror isn't an offsite backup either. Your servers often share one provider and one account.
> For a copy that survives losing them, [back up your volumes](backups.md) to your own bucket.

## Snapshots

Each server keeps snapshots of the volumes it writes:

- **Hourly**, when the volume changed in that hour. The last 24 are kept.
- **Before a deploy** of a service that writes the volume, and before each restart. The last 10
  are kept.
- **Before another service starts**, when that service names this one in
  [Snapshot before start](settings.md#snapshot-before-start). The last 10 are kept.
- **Yours**, from `ployz volume snapshot`:

```bash
ployz volume snapshot data
```

It prints the snapshot's name, like `manual-0193f0c2…`, and the server that took it. Ployz never
deletes a snapshot you took.

When the server's storage is over 85% full, Ployz deletes every snapshot it may, keeping each
volume's newest and yours. Over 95%, it takes only the one before a deploy, and
`ployz volume snapshot` refuses. When a volume's snapshots take more than half its storage
limit, the hourly ones go first, then those before a deploy, then those before another service
starts. Snapshots live on the volume's own server, so they are lost with it.

To see a volume's snapshots, newest first, with what took each, when and its size:

```bash
ployz volume snapshots data
```

### Roll back to a snapshot

Roll back restores a snapshot into a new volume on the same server, in an instant, and mounts it
where the old one was. Deploy to start on it:

```bash
ployz volume rollback data --to manual-0193f0c2…
ployz deploy
```

The new volume is named like `data-2`. The old volume stays, not in use, with all its data
and snapshots, until you delete it. A name the volume has no snapshot of is refused; see them with
`ployz volume snapshots data`. A deploy started before the restore finished is refused. A volume
more than one container writes can't be rolled back.

In Ployz Cloud, an owner or admin opens the volume's **Snapshots**, chooses **Roll back** on a
snapshot and confirms. Cancel when it asks for your passkey and nothing changes.

## Copies

A volume's copies are the places its data lives besides the server that writes it. With Ployz
Cloud a volume can have a mirror, a read-only copy on a second server that refreshes on every
deploy and every 15 minutes. A move leaves an old copy on the server it left. Open the volume and
look under **Copies**. An old copy never refreshes, so it doesn't protect the data. Each server
records which of its copies is a mirror and which is an old copy, so a mirror made with
`ployz volume mirror` refreshes like any other, and a move from the CLI leaves an old copy too. A
mirror's age turns amber with a **⚠** once it is more than an hour old. Copies lists a mirror only
while its server reports it; see [Mirror a volume](mirror-a-volume.md).

Copies names the server that holds the volume only when a server says so: the one that reports
the writable copy, or a server that isn't answering whose last report held it. Ployz keeps a
silent server's last report until the server answers again or is forgotten. When no server says
it holds the volume, or two do, Copies doesn't guess. It says it can't tell which server holds
the volume, names the servers it is waiting on or the ones that each report holding it, and
offers no change to the volume's copies until that is settled. While any server's report is on
its way, Copies offers no way to forget a server.

When the server that holds the volume answers but can't report its copy, Copies says so, like
"web-1 can't report this copy" or "web-1 needs a newer Ployz", and offers no Forget: web-1 is
up, and still holds the volume.

Under **Live**, the primary reads **Live** only while its server reports it writable. During a
move, while writes pause on the server it leaves, it reads **Read-only**. A server whose Ployz is
behind the latest release reads **Needs a newer Ployz**. One that can't report the copy for
another reason reads **Can't report this copy**.

Copy changes, like a new mirror or a restore, go out with your next deploy. **Redeploy** on a past
deployment ships what that deployment froze, so it leaves them staged and says **Copies wait for
Deploy**. A restore that failed is taken back, and that deployment can't be redeployed. Restore
again instead.

A restore, or discarding one, is refused with "A Deploy or restore is starting. Try again." while
a deploy in the same environment is starting. Once a deploy has taken a restore, you can't discard
the restore until that deploy ends.

## Move a volume

`ployz volume move data --to web-2` moves a volume and the service that mounts it to another
server. See [Move a volume](move-a-volume.md).

## When a volume has no writer

> [!WARNING]
> In the private 0.5 preview, finding a single copy doesn't prove that its
> server can write to it. A server can resume a copy it set aside only if it
> hasn't handed that point to another server. A mirror needs a handoff from
> the writer. If a move stopped partway through, reconnect both servers and
> retry it. Keep the copies intact. If you can't recover the writer, [restore
> a backup to a new volume](backups.md#restore-a-backup) and check which writes
> the backup includes. The steps below describe 0.4.

Each volume has one writer, the server that mounts it. A server you remove or reinstall turns
every volume it held into a copy, so the volume keeps its data but has no writer. A deploy does
not start a service that mounts such a volume. It deploys the other services, reports that
service and every service that depends on it as **Not attempted**, and the deployment reads
**Deployed** with the number left waiting, as in **Deployed, 2 waiting**, and the reason, which
names where the data is. `ployz deploy` exits 3:

```
Volume data has no writer; web-2 holds its only copy. Make it the writer: ployz volume restore data --from web-2
```

Run the `ployz volume restore` line it prints to make that copy the writer again, then deploy.
When none of your servers holds a copy, for example because the only one is on a server you
removed, the deploy still won't start the service on a new, empty volume:

```
Volume data was deployed, but no Server in this Cluster holds a copy of it. If a Server you removed still holds its data, add that Server back, then run ployz volume restore data --from <server>. If the data is gone, run ployz volume rm data --env <environment> to delete the Volume's record, then add it back with ployz volume add data --env <environment> --mount <service>:<path> and deploy
```

Without Ployz Cloud, `ployz volume restore` runs from the CLI, and the reason prints the same
line. It asks every server what it holds first, and it refuses while one of them doesn't answer,
since a copy there could become a second writer. It also refuses while another server holds a
copy, because a restore needs the only one, and while a server holding a copy runs a Ployz too old
for it. Then it makes the copy the writer and names the
snapshot it restored from:

```
$ ployz volume restore data --from web-2
Restored data on web-2 from 2026-10-22 20:58:27 UTC; writes after that time are lost.
Deploy to start the Services that use it.
next: ployz deploy
```

Run it again and it says `data's writer is already on web-2; nothing to restore.` and exits 0.

On 0.4, when the surviving copy is a mirror of a service's volume, fail over to it with
`ployz volume failover` instead, see [When its server goes down](#when-its-server-goes-down). In
the private 0.5 preview, reconnect the writer or [restore a backup into a new volume](backups.md#restore-a-backup). While one of your servers is offline, the deploy can't tell whether that
server holds the writer, so it names that server instead and suggests no restore. See
[When its server goes down](#when-its-server-goes-down).
If several servers hold copies, it names them. Keep the newest. In Ployz Cloud, the volume's
**Copies** shows whether each is a mirror or an old copy. Delete an old copy with the × on its
row, and a mirror with **Remove mirror**. The error prints
no `ployz volume mirror rm` line for them, because such a line run later could delete a copy that
has since become the mirror. A volume that is [mid-move](../troubleshooting/volumes.md#a-move-failed-partway) blocks its service too, and names the
`ployz volume release` line that stops the move. A move that stopped before its first snapshot
has nothing to release, so it names the `ployz volume move` line that runs the move again.
Without Ployz Cloud, the error for several copies says to keep the newest, remove each other
server from the Cluster with `ployz server rm`, which takes its services off it too, then run
`ployz volume restore`. Or start over empty with `ployz volume rm data`. A mid-move volume says only that stopping the move needs Ployz Cloud.

Services that share a volume are blocked together: when any volume one of them mounts can't be
mounted, all of them are blocked with that reason, and so is every service that depends on one of
them. The rest of the deploy still goes ahead.

## When your servers show Docker only

A volume needs a server that shows **Managed volumes available** on the **Servers** page. A
server added with **Docker only**, or one that fell back to it because it can't run ZFS, shows
**Docker only** instead. See [Start without ZFS](../servers/add-a-server.md#start-without-zfs).
If none of your servers has managed volumes, deploying a volume fails, including the one a
database gets.

[Add a server](../servers/add-a-server.md) with managed volumes. Or, before you deploy, open the
volume's **Settings** and turn on **Plain Docker volume** under **Space**. When you create a
volume, tick **Use a plain Docker volume (not recommended)** under **Advanced** instead. A plain Docker volume has no storage limit, so it
can fill the server's disk.

## Detach a volume

In the volume's panel, open the menu at the end of a mount's row
and choose **Unmount**, then deploy. The detached row shows what the next deploy removes.
The volume and its data stay.

## Delete a volume

Deleting a deployed volume moves its data to the trash on each server that held a copy. It
waits there for 7 days, counted only while the server runs, then Ployz deletes it for good.
Until then it still takes its space. A server that hasn't been upgraded to a Ployz with the trash deletes the data at once.

Ployz keeps any copy on another server that may hold writes no other server has, such as an old
copy a move left. `ployz volume leftovers` lists those copies, and `ployz volume leftovers rm`
deletes one after showing it, into that server's trash. See
[Copies left behind by a deleted volume](../troubleshooting/volumes.md#copies-left-behind-by-a-deleted-volume).

1. Open the volume and click **Delete volume** under **Danger**. **Keep volume** undoes it.
2. Click **Delete data**, or **Deploy**.
3. Ployz shows **Deletes data** with what goes. Type your `project/environment`, like
   `my-app/production`, and click **Deploy**.

If deleting the data fails, the deployment says why, like `uploads: deleting its data failed:
it is still in use on Server web-1`. Deploying again deletes the data without asking again,
because your confirmation stays with the change. See
[Confirm a deploy that deletes data](../deploy/deployments.md#confirm-a-deploy-that-deletes-data).

When you clean a namespace, with `ployz server clean` or from Ployz Cloud, a server deletes only
the copy of each volume you were shown. If a volume was made again under the same name since, the
server keeps it. Volumes already deleted by then stay deleted, so run the command again to review
what's left. A server on an older Ployz deletes by name.

A volume that was never deployed holds no data, so it goes on your next deploy without asking.
A mounted volume whose first deploy is still running counts as deployed, since that deploy may
already have created it. Saving or deploying its deletion asks first, the same way.

### Get deleted data back

In Ployz Cloud, open **Settings → Trash** for your organization to recover deleted projects,
environments, and deleted volumes from one place. Deleted projects and environments list the
primary volume data waiting on your servers that comes back when you restore the project or
environment and deploy it. Mirror copies, volumes deleted before their project was trashed, and
volumes from projects deleted for good appear under **Deleted volumes**. Click **Restore…** to
restore their data as a new volume in any live environment. The new volume stays unmounted on that
server until you attach it to a service and deploy.

Each server also keeps its own **Trash** section under **Servers**. It shows what each entry
belongs to, lets you free disk space with **Delete** after typing the server's name, links to
**Settings → Trash** when the entry comes back with a trashed project or environment on deploy, and
opens **Restore…** for every other deleted volume or mirror copy. Through Ployz Cloud (the
dashboard and `ployz volume trash restore --server …`), restoring a trashed project's volume, a
deleted project's volume, or a deleted volume in place without a live volume is refused. Your
passkey approves only the entries you picked, on that server. A server on an older Ployz shows its
trash only on the server.

From a terminal, run these on the server with `sudo`, or from your computer with
`--connect ssh://USER@HOST`. A context that reaches several servers is refused. Pick one with
`--connect`.

```sh
sudo ployz volume trash ls
```

From your computer, you can also reach a server's trash through Ployz Cloud, with no SSH. Add
`--server` and the server's name. `restore` and `empty` sign an approval of the entries they name
on that server with your computer's device key, so run them from a computer you approved with
`ployz login`. Through Ployz Cloud, `empty` takes only the IDs you name, restoring ones included,
and lists them before it asks.

```sh
ployz volume trash ls --server web-1
ployz volume trash restore ID --server web-1
ployz volume trash restore ID --server web-1 --into data-restored --project my-app --env production
ployz volume trash empty ID --server web-1
```

Pass `--into` with `--server`, `--project`, and `--env` to restore any trash entry into a live
environment as a new volume. Ployz creates the volume on that server with the trashed data and
leaves it unmounted until you attach it to a service and deploy.

Each entry names its volume by project, environment and volume ID, like
`shop-production_vol-0500e190-…`, and says when the trash deletes it.

`ployz volume trash restore ID` puts one entry back. A deleted volume comes back only once every
server in the Cluster shows that it holds no copy of it and isn't restoring it too, because the
restored data would otherwise be a second copy. A server shows that only from a healthy pool
it knows is its own, so the restore waits on a server that runs an older Ployz, whose pool is
degraded or read-only, or that has another pool attached it could write to. Until then the entry stays
in the trash, and `trash ls` shows it as restoring. Each try keeps it there 7 more days, so run
the restore again once the servers answer. If two servers restore the same volume, keep one
and delete the other entry with `trash empty ID`. If the restore stops without an answer, it
may have happened: run the same command again to finish it.

A deleted volume comes back unused. Redeploy a deployment from before the removal, and its
services mount the restored data. That rollback lasts until your next deploy, so discard the
removal too, and save that before any automatic deploy runs, or that deploy deletes the volume
again. Review the discard with `ployz diff` before you save it:

```sh
ployz deployment redeploy 12 --project shop --env production
ployz discard volumes.data --project shop --env production
ployz deploy --skip-deploy --project shop --env production
```

The restore names the project and environment when you're signed in where you run it, and
otherwise the volume's Namespace.

A mirror or a mirror's old data comes back as an old copy.

A deploy of a volume whose data is in its server's trash, as after you restore an environment,
puts that data back instead of starting the volume empty. If the trash holds two deleted copies
of it, the deploy stops and names both: restore the one to keep, then deploy again. A deploy that
says the server has no room for the volume beside its trash counts the deleted data twice: restore
it with `ployz volume trash restore ID` first, then deploy.

`sudo ployz volume trash empty` deletes everything in the server's trash for good, after you
confirm, except entries being restored. Name entry IDs to delete only those, restoring ones
included, or add `--keep-restoring` to leave those out. An entry Ployz can't read stays in the trash, and
`trash ls` and `trash empty` print the command that deletes it and exit with code 3. Without a
terminal, `trash empty` with no IDs deletes nothing and prints the command naming each entry it
can read. It exits with code 4, or 3 while an entry it can't read remains.

### When a volume came back empty

If a volume started empty while its earlier data waited in the trash, as a restored environment's
deploy did before Ployz 0.4.0, put the data back in its place:

```sh
ployz volume trash restore ID --server web-1 --replace
```

It stops the services on `web-1` that use the volume, moves the empty copy to the trash, puts the
data back and starts them again. The run names the trash entry the empty copy went to, where it
stays for 7 days. If that copy holds more than 1 MB, it may hold writes made since, so the restore
refuses and changes nothing. Add `--even-with-data` to replace it anyway; its data goes to the
trash too.

## Good to know

- **A copy gets an empty volume.** A [copy](../environments/environments.md) of an environment
  starts each volume with no data, not a copy of yours.
- **Deleting a service keeps its volumes.** The exception is a [database](databases.md)
  deleted from the dashboard, which takes its volume with it.
