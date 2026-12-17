---
title: Mirror a volume
description: Keep a read-only copy of a volume on a second server.
---

A mirror is a read-only copy of a volume on a second server. Ployz Cloud refreshes it on every
deploy and every 15 minutes. It keeps a backup of your data on your own servers and gives the
volume a [restore point](restore-a-volume.md).

`ployz volume mirror` gives a volume a mirror on as many of your servers as you like.
`ployz volume sync` and `ployz volume move` still take a volume with one mirror. Every server with
storage needs a newer Ployz before a volume can have one. Until then the volume's **Copies** only
shows, and names the servers to upgrade, for example "Upgrade db-1 to a newer Ployz". The 15-minute
refresh waits too.

A volume first deployed on this version of Ployz also needs it on every server that holds or
takes a copy, and on every server that runs a service mounting it. Adding a copy or syncing it
onto an older server is refused, for example with "Upgrade web-2 first. uploads needs a newer
Ployz on every Server that holds it." Deploying the service onto one is refused with "Upgrade
web-2 first. files mounts a volume that needs a newer Ployz on every server it runs on." Older
volumes mirror as before.

## Add a mirror

1. Open a managed volume after its first deploy and go to **Copies**.
2. Under **Elsewhere**, click **Add copy** and choose a server. It offers only servers that run
   services.
3. Click **Deploy**.

<!-- screenshot: a volume's Copies with a mirror under Elsewhere -->

Until you deploy, the new mirror shows in green and counts in the bottom bar and **Details**,
where you can discard it. Details reads "Seed" for it. The deploy copies the volume before it
starts your services.

## Check on a mirror

> [!NOTE]
> In the private 1.0 preview, even a current mirror needs the writer to release
> the volume before a [move](move-a-volume.md). If the writer stops answering,
> [recover contact or restore a separate backup](volumes.md#when-its-server-goes-down).
> The offline failover instructions on this page apply only to 0.x.

**Copies** lists where the volume's data lives. **Live** is the server your service writes on.
**Elsewhere** holds the mirror and any old copy a move left, each with when it last refreshed.

On the canvas the mirror hangs under its volume's tray as its own small card, for example
`data-web-2` with "Mirror · 4 minutes ago". A mirror more than an hour behind shows its age in
amber with a warning sign. A staged mirror shows **New** in green, a staged removal shows
**Removing** in red, and a mirror about to become the primary shows **Primary** in pink.

Click a mirror, on the canvas or under **Elsewhere**, to open it. It shows its server, when it last
refreshed, **Refresh now** and **Remove mirror**. A mirror more than an hour
behind after a failed refresh says **Refresh skipped**, that the last refresh failed, and how much
of its writes a failover would lose.

Copies lists a mirror only while its server reports it. While that server isn't answering, its
report hasn't arrived, or it can't report the copy, the mirror drops out of the list and comes
back once the server reports again. **Elsewhere** says why, for example "web-2 is not answering,
so Copies can't say what is outside web-1", or, beside a copy it does list, "web-2 is not
answering, so a copy there won't show until it reports".

## Refresh a mirror

Click **Refresh now** on the mirror. It sends the mirror what changed since its last refresh and
answers at once, for example "data-web-2 is pulling w-3-1760340000". The mirror reads
"Refreshing" while it downloads, and its age resets when the download lands.

If a move or release is running on the volume, **Refresh now** says so instead, since a move's
own copy refreshes the mirror. A download that fails is reported once, with its server's reason,
and the mirror shows the failure until a later refresh lands.

## Remove a mirror

1. Click the mirror and click **Remove mirror**. It shows in red until you deploy.
2. Click **Deploy**. Type your `project/environment`, like `my-app/production`, and click
   **Deploy**. The deploy asks because the mirror's data goes with it.

Details reads "Delete" for the removal. A staged mirror has no **Remove mirror**, and a new one
has no **Refresh now**. To undo a staged change, discard it in Details.
See [Confirm a deploy that deletes data](../deploy/deployments.md#confirm-a-deploy-that-deletes-data).

## Mirror from the CLI

The CLI runs each of these at once, without waiting for a deploy:

```sh
ployz volume mirror data --to web-2     # start a mirror of data on web-2; it shows as data-web-2
ployz volume sync data                   # send the mirror what changed since its last refresh
ployz volume sync data --full            # copy everything again
ployz volume mirror rm data-web-2        # stop the mirror on web-2
```

`ployz volume sync` without `--full` works like **Refresh now** and prints what it did. If a
server doesn't answer in time, the sync says the server may still have taken it. Run
`ployz volume sync data` again to see where each mirror got to. Copying a big volume, for a full
sync or a move, can take hours. If a copy hasn't finished after six hours, the run fails and says so.

`ployz volume mirror` and `ployz volume mirror rm` work as on a cluster without Ployz Cloud, below,
and go to the servers you reach, including with `--connect`. A move can land on a mirror
`ployz volume mirror` started. A copy the volume's writer doesn't follow, such as one an older
`ployz volume mirror` made, shows as not in use, "not a Mirror its writer follows; a move can't land
on it". Remove it with `ployz volume mirror rm data-web-2`, then mirror again.

`ployz volume mirror rm` deletes the copy on that server, whether it's a mirror or an old copy.
Its data waits in that server's trash for 7 days first, still taking its space. When no server
holds the volume's writer, the copy may be the only one left, so `ployz volume mirror rm` removes it
only with `--confirm data`. Add
`--if-old-copy` to delete it only while it is still an old copy a move left. Every cleanup line
Ployz prints for an old copy includes it.

## Mirror without Ployz Cloud

On a cluster without Ployz Cloud, the same commands work from the CLI, and a volume can have a
mirror on as many of your servers as you like:

```sh
ployz volume mirror data --to web-2     # start a mirror of data on web-2
ployz volume mirror ls data             # each mirror and how far behind it is
ployz volume mirror rm data-web-2       # stop the mirror on web-2
ployz volume mirror rm data --on web-2  # the same, naming the server
```

The volume's own server takes a new point whenever the volume changed and has each mirror pull
it every 15 minutes. It sends only what changed since the mirror's last point, compressed. Add
`--wait` to `ployz volume mirror` to wait until the mirror holds its first whole copy.

`ployz volume mirror ls` reads one of these for each mirror:

- **Not protected yet**: the first copy hasn't landed.
- **Copying 1.2 GB of 4 GB**: a pull is under way.
- **Live · 6 min old**: the mirror holds the volume as of 6 minutes ago. In the private 1.0 preview,
  a live mirror prepares a [move](move-a-volume.md) while the writer is online; offline recovery
  [restores a backup into a new volume](backups.md#restore-a-backup). On 0.x, `ployz volume failover`
  still takes only
  [a service with one volume](volumes.md#when-a-deploy-handed-it-to-a-server-that-stopped-answering).
- **Not ready to take over · next pull within 15 min**: the mirror's newest point is not ready yet
  (on 0.x, `ployz volume failover` can't start from it). The volume's server pulls to it every 15 minutes, and
  `ployz volume mirror data --to web-2` starts a pull now. With nothing running on the volume, or
  its server not answering, it shows no time.
- **Lagging · 52 min old**: the mirror's newest point is older than three pulls, 45 minutes,
  whatever the reason.
- **Lagging: no room on web-2**: the last pull failed, here because web-2 is full. It shows until
  a pull lands.
- **Not answering**: the mirror's server didn't answer.

A pull cut short by a restart of either server goes on where it stopped at the next 15-minute
pull. Run `ployz volume mirror data --to web-2` again to pull at once.

On a cluster with Ployz Cloud, a mirror made this way still pulls only from the volume's own
server. **Refresh now**, `ployz volume sync` and the refresh on each deploy skip it.

`ployz volume mirror rm` stops the mirror: its copy waits in that server's trash for 7 days, still
taking its space. The volume's server lets go of the points it kept for the mirror once the
mirror's server says the mirror is gone. If that server is down when you remove the mirror, the
points stay until it answers again. Deleting the volume leaves its mirrors in place; remove each
with `ployz volume mirror rm`.

## Good to know

- **A mirror isn't an offsite backup.** It holds the data as of its last refresh, on another of
  your servers. For a copy off your servers, [back up your volumes](backups.md).
- **A mirror that fell behind for good gets a full copy.** When the volume's server no longer
  holds any point the mirror has, the next refresh or move sends the whole volume.
- **With Ployz Cloud, deleting a volume deletes its mirror.** So does deleting its environment.
