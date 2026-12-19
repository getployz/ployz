---
title: Volumes
description: Keep files across deploys and restarts.
---

A deploy can replace your service's containers. A volume is a folder that survives:
whatever your service writes there is still there after deploys and restarts. Use one for
uploads, a SQLite file or a database's data. [Databases](databases.md) come with one.

Think of a volume as a disk plugged into one of your servers: every service that mounts it
runs on that server. To keep a copy on a second server, move it or restore it, see
[Mirror, move or restore a volume](move-copy-or-restore-a-volume.md).

## Add a volume

1. Open your environment and click **Create**, then **Volume**. Right-clicking the canvas
   works too.
2. Enter a **Name**, like `uploads`, and a **Storage limit (GB)**. Names use lowercase letters,
   digits and hyphens, and the field shows the name it saves as. Click **Create volume**.
3. Click the new volume, then **Mount on a service**. Pick the service, enter a **Directory** inside
   its containers, like `/app/uploads`, and click **Mount**.
4. Click **Deploy**.

![A volume's panel: its storage limit and where it is mounted](../images/volume-panel.png)

The volume shows as a tray under the service's card, and your app reads and writes files at
that directory. To change it, open the menu at the end of the mount's row and choose **Edit
directory**. From the CLI, `ployz volume add uploads --size 10 --mount web:/app/uploads` does the
same.

Each directory holds one volume or config, so pick another if the service already mounts one
there; `/data/` and `/data` are the same directory. A volume can't mount under `/proc`, `/sys` or
`/dev`. A discard, a sync from another environment or a restore that would break these rules is
refused too.

`ployz volume ls` lists an environment's volumes and what the next deploy does to them, and
`ployz volume inspect data` shows one: the server that writes it, the space it and its snapshots
use, and each mirror with its state. With `--json`, both answer under `places`. Once a volume's
data passes 90% of its limit, both read "Nearly full: 7.3 GB of 8 GB", and its server logs a
warning every hour until it drops below.

## Choose the storage limit

The limit starts at 5 GB, and the smallest is 0.1 GB. A volume can't grow past it: once it's full,
writes fail. The whole limit is set aside on the server's disk, so a deploy fails if no server
has room for it.

- **Deleted volumes free their space only after the deploy that deletes them succeeds**, so they
  don't make room for new volumes in the same deploy. Remove the new volumes, deploy, then add
  them again.
- **A deleted volume keeps its space for 7 days** in its server's [trash](#get-deleted-data-back).
  When a volume fits only once the trash is emptied, the deploy fails and says how much the
  trash holds, until when, and how to empty it.
- **A server whose volumes live on its main disk keeps their space** until its last volume is
  deleted and its trash is empty. Then Ployz gives it back to the disk within the hour.

Before the first deploy, change the limit in the volume's **Settings**, under **Space**, or with
`ployz volume set data --size 10`. Once a deploy starts creating the volume, the panel fixes it.
If that deploy fails before any server holds the volume, `ployz volume set` still changes it,
except while a deploy is under way, for 10 minutes after one ends, and while a server reports no
managed storage. Run it again after that.

Once the volume deploys, grow it while its service keeps running: type a larger **Storage limit**
in Ployz Cloud and press Enter, or run:

```sh
ployz volume set data --size 20
```

Ployz sets the new limit on the server that writes the volume; mirrors keep their own. If that
server has no room, Ployz refuses, names it, and the volume keeps its old limit. A resize isn't a
staged change: your next deploy leaves the container alone. A Docker volume has no limit to grow.

Shrink from the CLI only, with a smaller `--size`. A volume can't shrink below what it holds plus
10% or 1 GB, whichever is larger; Ployz names the smallest size it accepts. If a mirror refused a
shrink or one was interrupted, run the same command with the size the volume already has to
finish it.

The dashboard doesn't show how full a volume is yet:

```sh
# CLI-only for now: how full is web's volume?
ployz exec web -- df -h /app/uploads
```

## Share a volume

By default, only one container writes to a volume: a service with a volume runs one replica, and no
other service can mount it. To run more replicas, or to mount it in several services, turn on
**Allow shared writes** in the volume's **Settings** tab, under **Space**, or run
`ployz volume set uploads --shared-writes`. Do this only if your app copes with several writers at
once; a database's data directory doesn't. Everything that mounts the volume still runs on its
server, and a shared volume isn't [backed up](backups.md), moved or restored.

The setting saves at once, and the next deploy replaces the containers that mount the volume. To
turn it off, first leave one writer: set the service to 1 replica, unmount the volume from the
other services, and deploy. Until then Ployz refuses.

Without shared writes, a deploy fails if another container still runs on the volume, and names
it. Deploy again, or stop that service first. A deploy that unmounts the volume from one service
and mounts it on another starts the new one after the old one is gone. Two services can't swap
volumes in one deploy: unmount both and deploy, then mount each on its new service and deploy
again. A [pre-deploy command](../reference/service-settings.md#pre-deploy-command) runs beside the
serving copy.

## Snapshots

Each server keeps snapshots of the volumes it writes:

- **Hourly**, when the volume changed in that hour. The last 24 are kept.
- **Before a deploy** of a service that writes the volume, and before each restart. The last 10
  are kept.
- **Before another service starts**, when that service names this one in
  [Snapshot before start](../reference/service-settings.md#snapshot-before-start), such as the
  database an app migrates. If it fails, the deploy warns and goes on. The last 10 are kept.
- **Yours**, from **Take snapshot** in the volume's **Snapshots**, or `ployz volume snapshot data`.
  Ployz never deletes a snapshot you took.

When the server's storage is over 85% full, Ployz deletes every snapshot it may, keeping each
volume's newest and yours. Over 95%, it takes only the one before a deploy, and
`ployz volume snapshot` refuses. When a volume's snapshots take more than half its storage
limit, the hourly ones go first, then those before a deploy, then those before another service
starts. Snapshots live on the volume's own server, so they are lost with it.

`ployz volume snapshots data` lists them, newest first. To put one back, see
[Restore a snapshot](move-copy-or-restore-a-volume.md#restore-a-snapshot).

## When your servers show Docker only

A volume needs a server that shows **Managed volumes available** on the **Servers** page. A
server added with **Docker only**, or one that fell back to it because it can't run ZFS, shows
**Docker only** instead. See [Start without ZFS](../servers/add-a-server.md#start-without-zfs).
If none of your servers has managed volumes, deploying a volume fails, including the one a
database gets.

[Add a server](../servers/add-a-server.md) with managed volumes. Or, before you deploy, turn on
**Plain Docker volume** in the volume's **Settings**, under **Space**, or tick **Use a plain Docker
volume (not recommended)** when you create it. A plain Docker volume has no storage limit, so it
can fill the server's disk, and it has no mirrors, snapshots or backups.

## Detach a volume

In the volume's panel, open the menu at the end of a mount's row and choose **Unmount**, then
deploy. The volume and its data stay.

## Delete a volume

Deleting a deployed volume moves its data to the trash on each server that held a copy. It
waits there for 7 days, counted only while the server runs, still taking its space. Ployz keeps
any copy on another server that may hold writes no other server has.

1. Open the volume and click **Delete volume** under **Danger**. **Keep volume** undoes it.
2. Click **Delete data**, or **Deploy**.
3. Ployz shows **Deletes data** with what goes. Type your `project/environment`, like
   `my-app/production`, and click **Deploy**.

From the CLI, `ployz volume rm uploads` stages the same, and your next deploy asks you to confirm. If deleting
fails, the deployment says why, like `uploads: deleting its data failed: it is still in use on
Server web-1`, and deploying again deletes it without asking again. See
[Confirm a deploy that deletes data](../deploy/deployments.md#confirm-a-deploy-that-deletes-data).
A volume that was never deployed holds no data, so it goes on your next deploy without asking.

When you clean a namespace, with `ployz server clean` or from Ployz Cloud, a server deletes only
the copy of each volume you were shown, and keeps one made again under the same name since.

### Get deleted data back

In Ployz Cloud, open **Settings → Trash** for your organization. Deleted projects and environments
list the volume data that comes back when you restore them and deploy. Other deleted volumes and
mirror copies are under **Deleted volumes**: click **Restore…** to restore one as a new volume in
any live environment. It stays unmounted until you attach it to a service and deploy.

Each server's page also has a **Trash** section. It shows what each entry belongs to, frees space
with **Delete** after you type the server's name, and opens **Restore…**. Your passkey approves
only the entries you picked, on that server.

From a terminal, run `ployz volume trash` on the server with `sudo`, over SSH with
`--connect ssh://USER@HOST`, or through Ployz Cloud with `--server`. A context that reaches
several servers is refused, so pick one. Through Ployz Cloud, `restore` and `empty` sign for the
entries they name with your computer's device key, so run them from a computer you approved with
`ployz login`:

```sh
ployz volume trash ls --server web-1
ployz volume trash restore ID --server web-1 --into data-restored --project my-app --env production
ployz volume trash empty ID --server web-1
```

Each entry names its volume by project, environment and volume ID, and says when the trash
deletes it. Without `--into`, `ployz volume trash restore ID` puts the entry back in place.
Through Ployz Cloud that's refused for a trashed or deleted project's volume, and for a deleted
volume with no live volume: use `--into`.

- **It waits until every server shows it holds no copy** of that volume. A server that runs an
  older Ployz, or whose pool is degraded or read-only, holds it up. `trash ls` shows the entry as
  restoring, and each try keeps it 7 more days. If two servers restore the same volume, keep one
  and `trash empty` the other.
- **If it stops without an answer, it may have happened.** Run the same command again.
- **It comes back unused.** Redeploy a deployment from before the removal, and also discard the
  removal and save it before any automatic deploy runs, or that deploy deletes the volume again:

```sh
ployz deployment redeploy 12 --project shop --env production
ployz discard volumes.data --project shop --env production
ployz deploy --skip-deploy --project shop --env production
```

A mirror comes back as a copy not in use. A deploy of a volume whose data is in its server's
trash, as after you restore an environment, puts that data back instead of starting empty. If the
trash holds two deleted copies of it, the deploy stops and names both: restore the one to keep.
A deploy that says the server has no room beside its trash counts the deleted data twice:
`ployz volume trash restore ID` first, then deploy.

`sudo ployz volume trash empty` deletes everything in the server's trash for good, after you
confirm, except entries being restored. Name entry IDs to delete only those, or add
`--keep-restoring`. An entry Ployz can't read stays, and `trash ls` and `trash empty` print the
command that deletes it and exit with code 3. Without a terminal, `trash empty` with no IDs
deletes nothing, prints the command naming each entry, and exits with code 4, or 3 while an
entry it can't read remains.

### When a volume came back empty

If a volume started empty while its earlier data waited in the trash, put the data back in its
place:

```sh
ployz volume trash restore ID --server web-1 --replace
```

It stops the services on `web-1` that use the volume, moves the empty copy to the trash, puts the
data back and starts them again. If the empty copy holds more than 1 MB, it may hold writes made
since, so the restore refuses. Add `--even-with-data` to replace it anyway; its data goes to the
trash too.

## Good to know

- **A copy gets an empty volume.** A [copy](../environments/environments.md) of an environment
  starts each volume with no data, not a copy of yours.
- **Deleting a service keeps its volumes.** The exception is a [database](databases.md)
  deleted from the dashboard, which takes its volume with it.
- **A volume lives on one server.** Snapshots and mirrors stay on your servers. For a copy that
  survives losing them, [back up your volumes](backups.md) to your own bucket.
