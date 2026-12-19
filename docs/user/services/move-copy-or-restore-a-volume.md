---
title: Mirror, move or restore a volume
description: Keep a copy of a volume on a second server, move it with its service, and restore a snapshot or a backup.
---

A [volume](volumes.md) lives on one server. A mirror keeps a read-only copy of it on a second
server, pulling what changed every 15 minutes, and it's what a move lands on. A restore puts a
snapshot or a backup into a new volume and leaves the old one as it was.

Open a volume on the canvas: **Mirrors** shows where its data lives, and **Snapshots** and
**Backups** hold its restore points. A volume that [allows shared writes](volumes.md#share-a-volume)
can't be moved or restored.

## Add a mirror

1. Open a deployed volume and go to **Mirrors**.
2. Click **Add mirror** and pick a server.

The mirror starts at once, with no deploy, and reads **Not protected yet** until its first
copy lands. Copying a big volume can take hours. From the CLI:

```sh
ployz volume mirror data --to web-2 --wait
```

The mirror shows as `data-web-2`. `--wait` returns once it holds its first copy, and running the
command again pulls at once. A volume can have a mirror on as many servers as you like.

## Check on a mirror

**Mirrors** lists the server that writes the volume and each mirror with its state.
`ployz volume mirror ls data` lists the mirrors:

| State | What it means |
| --- | --- |
| **Not protected yet** | The first copy hasn't landed. |
| **Copying 1.2 GB of 4 GB** | A pull is under way. |
| **Live · 6 min old** | The mirror holds the volume as of 6 minutes ago. |
| **Lagging · 52 min old** | Its newest copy is more than 45 minutes old. |
| **Lagging: no room on web-2** | The last pull failed, here because web-2 is full. It shows until a pull lands. |
| **Not answering** | The mirror's server didn't answer. |

A pull cut short by a restart goes on where it stopped at the next one. A copy that reads "Not in
use · not a Mirror its writer follows" never refreshes, and a move can't land on it. Remove it
with `ployz volume mirror rm data --on web-2`, then mirror again.

## Remove a mirror

An owner or admin opens the mirror's menu in **Mirrors**, chooses **Remove mirror** and clicks
**Remove**. It's removed at once, with no deploy. From the CLI, which asks first and signs with
this computer's device key:

```sh
ployz volume mirror rm data-web-2
```

The copy waits in that server's [trash](volumes.md#get-deleted-data-back) for 7 days, still
taking its space. While no server writes the volume, the copy may be the only one left, so Ployz
refuses to remove it.

## Move a volume

A volume moves with the service that mounts it, and the move runs in your next deploy. It needs
a mirror on the new server that holds a whole copy.

1. [Add a mirror](#add-a-mirror) on the new server and wait until it reads **Live**.
2. Open the volume, click **Move to…** and pick the server. Servers without a mirror read **No
   mirror** and can't be picked.
3. Set the **Downtime budget (seconds)**, 20 by default. Leave **Keep web-1 as a mirror** on to
   protect the moved volume from the start. Click **Move**.
4. Click **Deploy**.

From the CLI:

```sh
ployz volume mirror data --to web-2 --wait
ployz service move db --to web-2
ployz deploy
```

`ployz service move` takes `--max-downtime 60s` and `--no-keep-mirror`. The deploy pulls until
the last pull fits the budget, stops `db` for one final pull, and starts it on `web-2` in a new
volume, like `data-2`, mounted where `data` was. `data` stays on `web-1`, not in use: delete it
once you're happy. If the new copy fails before it serves, the deploy starts `db` on `web-1`
again.

The move is refused, and `db` keeps running on `web-1`, when:

- **The mirror isn't ready.** It is still copying, or `web-2` isn't answering. Deploy again once
  it reads **Live**.
- **`db` writes faster than the budget allows.** Raise the budget, or move when it writes less.
- **`db` doesn't fit a move.** It runs more than one replica, its
  [update order](../reference/service-settings.md#update-order) starts the new copy first, or
  it mounts another volume or a host folder. Change that and deploy first.
- **`web-2` is outside `db`'s regions.** See
  [When a volume is outside the region](regions.md#when-a-volume-is-outside-the-region).

A [drain](../servers/manage-servers.md#services-with-a-volume) leaves a service with a volume
where it is, so move each one yourself. If a move is refused for another reason or stops partway,
see [Troubleshooting volumes](../troubleshooting/volumes.md).

## Restore a snapshot

An owner or admin opens the volume's **Snapshots**, opens a snapshot's menu and chooses:

- **Roll back**: its service gets a new volume, like `data-2`, with the snapshot's data on the
  next deploy. `data` stays, not in use.
- **Restore into a new volume**: a new volume gets the snapshot's data, and nothing mounts it.

Confirm with your passkey. From the CLI, which signs with this computer's device key:

```sh
ployz volume rollback data --to manual-0193f0c2…
ployz deploy
```

Take the name from `ployz volume snapshots data`. A restore runs on the server that writes the
volume, and a deploy waits until it lands. If the command stops before the new volume is ready,
run it again: it finishes that restore instead of making another volume. If the new volume
already holds other data, discard the restored volume and roll back again.

## Restore a backup

A restore from your [backup bucket](backups.md) makes a new volume from a backup, on the server
you pick in the volume's **Backups**, or from the CLI:

```sh
ployz volume restore --backup <digest> --into data-restored
```

See [Restore a backup](backups.md#restore-a-backup). Writes after the backup are lost.

## When a volume's server goes down

The services that mount the volume stop until the server is back. Nothing moves to another
server on its own, and no move starts while it's down: that server may still be writing. The
volume shows "web-1 isn't answering".

> [!WARNING]
> On 0.5, a mirror can't take over from a server that's gone. Bring the server back, or
> [restore a backup into a new volume](backups.md#restore-a-backup) and check which writes it
> holds. Keep the old copies until you have.

On 0.4, an owner or admin [forgets the server](../servers/remove-a-server.md#forget-a-server-that-is-gone),
then fails over to the mirror with the newest point with `ployz volume failover data` and
deploys. It asks first and names the writes that may be lost.

To keep deploying your other services meanwhile, see
[When a server goes down](scaling.md#when-a-server-goes-down).

### When a deploy handed it to a server that stopped answering

If `web-2` stopped answering once `web-1` handed `db` on, the deploy fails. `web-1` can't write
to its copy any more, so `db` never runs in two places. When the deploy can't tell whether `db`
started on `web-2`, it says so and leaves it stopped on `web-1`.

Reconnect `web-2` and deploy again: the deploy finishes the move. Meanwhile a deploy holds back
only the services that mount a volume `web-2` may hold. If `web-2` is gone for good, keep
`web-1`'s copy and [restore a backup to a separate volume](backups.md#restore-a-backup).

## When a volume has no writer

A server you remove or reinstall turns every volume it held into a copy with no writer. A deploy
won't start a service that mounts one, any service that shares a volume with it, or any service
that depends on them, and says why:

```
Volume data has no writer; web-2 holds its only copy
```

The rest of the deploy goes ahead, it reads **Deployed, 2 waiting**, and `ployz deploy` exits 3.
Bring the writer's server back, or [restore a backup into a new volume](backups.md#restore-a-backup).
If several servers hold copies, keep the newest. While one of your servers is offline, the deploy
names it instead, since it may hold the writer.

When no server holds a copy, the deploy won't start the service on a new, empty volume either:

```
Volume data was deployed, but no Server in this Cluster holds a copy of it
```

If a server you removed still holds the data, add it back. If the data is gone, remove the volume
with `ployz volume rm data`, add it again and deploy.

## Good to know

- **A mirror isn't a backup.** It stays on your servers, often with one provider. For a copy off
  them, [back up your volumes](backups.md). A snapshot is lost with its server.
- **A restore point is volume data, not a database dump.** A database may recover on first start,
  as after a power cut. For a clean dump, see [Back up a database](databases.md#back-up-a-database).
- **Remove mirrors before you delete a volume.** Deleting a volume leaves its mirrors on their
  servers.
