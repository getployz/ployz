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

In the dashboard, a volume comes with a [template](../cli/templates.md) that keeps data, such as
Postgres or Redis: you pick the server under **Keep its data on**, and the template makes the
volume there.

From the CLI, add a new service that mounts a volume, then make the volume on a server, with its
storage limit:

```sh
ployz service add web --image ghcr.io/acme/web:1.5.0 --volume data:/data
ployz volume add data --server web-1 --size 20GB
```

`ployz volume add` makes the volume on that server and deploys the service. Adding a volume to a
service that already exists isn't available in this release.

Click a volume on the canvas, or run `ployz volume ls` or `ployz volume inspect data`, to see the
services that mount it, the server that holds it, and how much of its storage it uses, like
**Managed, 1.2 of 10 GB used**.
Once a volume's data passes 90% of its limit, its server logs a warning every hour until it drops
below.

## Storage limits

A volume can't grow past its limit: once it's full, writes fail. The whole limit is set aside on
the server's disk, so a deploy fails if the server has no room for it.

- **A deleted volume keeps its space** while it's in its server's [trash](#get-deleted-data-back).
  When a volume fits only once the trash is emptied, the deploy fails and says how to empty it.
- **A server whose volumes live on its main disk keeps their space** until its last volume is
  deleted and its trash is empty. Then Ployz gives it back to the disk within the hour.

Change a volume's limit while its service runs with `ployz volume set data --size 50GB`. A volume
shrinks no lower than the size its service was deployed with, or than its data leaves room for;
the command names the smallest size it takes.

## One writer at a time

Only one container writes to a volume: a service with a volume runs one replica, and no other
service can mount it. A deploy fails if another container still runs on the volume, and names it.
Deploy again, or stop that service first. A
[pre-deploy command](../reference/service-settings.md#pre-deploy-command) runs beside the serving
copy.

## Snapshots

Each server keeps snapshots of the volumes it writes:

- **Hourly**, when the volume changed in that hour. The last 24 are kept.
- **Before another service starts**, when that service names this one in
  [Snapshot before start](../reference/service-settings.md#snapshot-before-start), such as the
  database an app migrates. If it fails, the deploy warns and goes on. The last 10 are kept, and
  every one from the last 7 days.

When a volume's snapshots take more than half its storage limit, the oldest go, hourly ones first.
Lower the limit from a computer you approved, and the old one counts here for 7 more days.
Lowered any other way, it counts until you do.

When a server is over 85% full and its volumes can't all reach their limits, snapshots go,
newest first, until they can. Each volume's newest goes only over 95%, when none are taken.
The ones you took go last. Snapshots live on the volume's own server and are lost with it.

Take one before a risky change with `ployz volume snapshot data`, and list them with
`ployz volume snapshots data`. To put your service on one, run
`ployz volume restore data --from <snapshot>`; it works like
[restoring a backup](backups.md#restore-a-backup).

## When your servers show Docker only

A volume needs a server that shows **Managed volumes available** on the **Servers** page. A
server added with **Docker only**, or one that fell back to it because it can't run ZFS, shows
**Docker only** instead. See [Start without ZFS](../servers/add-a-server.md#start-without-zfs).
If none of your servers has managed volumes, deploying a volume fails, including the one a
database gets. [Add a server](../servers/add-a-server.md) with managed volumes.

## Delete a volume

Removing the service that mounts a volume keeps the volume and its data on its server. Once no
running service mounts it and it has no [mirror](move-copy-or-restore-a-volume.md#keep-a-mirror-on-a-second-server),
delete it:

```sh
ployz volume rm data
```

It asks first, or takes `--yes`. Its data goes to its server's trash. Deleted with this command on the
server, or from a computer you approved with `ployz login`, it goes for good after 7 days. Otherwise,
as with `docker volume rm`, it stays until you empty the trash, even on a full server.

### Get deleted data back

In Ployz Cloud, **Organization → Trash** lists **Deleted volumes**, and each server's page has a
**Trash** section, where **Select all** and **Delete** clear
it. Restore with the CLI below.

From a terminal, run `ployz volume trash` on the server with `sudo`, over SSH with
`--connect ssh://USER@HOST`, or through Ployz Cloud with `--server`. A context that reaches
several servers is refused, so pick one. Through Ployz Cloud, run `restore` and `empty` from a
computer you approved with `ployz login`:

```sh
ployz volume trash ls --server web-1
ployz volume trash restore ID --server web-1
ployz volume trash empty --server web-1
```

Each entry says when it goes for good. `trash empty ID` deletes only that one. `ployz status` shows the servers whose trash
waits. `ployz volume trash restore ID` puts it back in place. Through Ployz Cloud
that's refused for a trashed or deleted project's volume, and for a deleted volume with no live
volume.

- **It waits until every server shows it holds no copy** of that volume. A server that runs an
  older Ployz, or whose pool is degraded or read-only, holds it up. `trash ls` shows the entry as
  restoring. If two servers restore the same volume, keep one
  and `trash empty` the other.
- **If it stops without an answer, it may have happened.** Run the same command again.
- **It comes back unused.** Deploy the service that mounts it to use it again.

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

- **A new environment gets empty volumes.** An environment you create starts each volume with no
  data, not a copy of another environment's.
- **Deleting a service keeps its volumes.**
- **A volume lives on one server.** Snapshots and mirrors stay on your servers. For a copy that
  survives losing them, [back up your volumes](backups.md) to your own bucket.
