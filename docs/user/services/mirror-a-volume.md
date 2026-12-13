---
title: Mirror a volume
description: Keep a read-only copy of a volume on a second server.
---

A mirror is a read-only copy of a volume on another server. The server that writes the
volume checks for changes every 15 minutes. It sends each mirror only what changed since
its last point, compressed. This works even when Ployz Cloud is down.

## Add a mirror

1. Open a managed volume after its first deploy and go to **Mirrors**.
2. Choose **Add mirror** and pick another server with storage. Copying begins right away.
3. Check that the first copy finishes before you rely on it. You can add mirrors on more servers.

If a server needs a newer Ployz to hold or mount the volume, upgrade it before trying again.

## Check on a mirror

The **Mirrors** tab lists the server that writes the volume, each mirror and how far behind
it is. **Not in use** can be the [original volume after a move](move-a-volume.md#the-old-copy-a-move-leaves).
If a server stops answering, check again when it comes back. A missing report tells you
nothing about what data is still on that server.

## Refresh a mirror

Click **Refresh now** beside the mirror you want. The volume's writer asks that server to
pull changes. The request returns while the copy continues. Check the mirror's age and
status to see when the new point lands. If the server didn't answer, check again before
retrying. It may have received the request.

## Remove a mirror

Open the actions menu beside the mirror and choose **Remove mirror**. Check the server
name, confirm **Remove** and approve the removal. The copy moves to that server's trash.
You don't need to deploy.

## Mirror from the CLI

These commands go directly to your servers, including with `--connect`. They work with or
without Ployz Cloud.

```sh
ployz volume mirror data --to web-2 --wait  # wait for the first complete copy
ployz volume mirror ls data                 # see how far behind each copy is
ployz volume mirror data --to web-2         # request a pull now
ployz volume mirror rm data --on web-2      # remove the mirror
```

You can also name a mirror directly, as in `ployz volume mirror rm data-web-2`.

`ployz volume mirror rm` deletes the copy on that server, whether it's a mirror or an old copy.
Its data waits in that server's trash for 7 days first, still taking its space. When no server
holds the volume's writer, the copy may be the only one left, so `ployz volume mirror rm` removes it
only with `--confirm data`. Add
`--if-old-copy` to delete it only while it is still an old copy a move left. Every cleanup line
Ployz prints for an old copy includes it.

## Mirror without Ployz Cloud

`ployz volume mirror ls` reads one of these for each mirror:

- **Not protected yet**: the first copy hasn't landed.
- **Copying 1.2 GB of 4 GB**: a pull is under way.
- **Live · 6 min old**: the mirror holds the volume as of 6 minutes ago, and this copy can take
  over. `ployz volume failover` still takes only
  [a service with one volume](volumes.md#when-a-deploy-handed-it-to-a-server-that-stopped-answering).
- **Not ready to take over · next pull within 15 min**: `ployz volume failover` can't start from
  the mirror's newest point yet. The volume's server pulls to it every 15 minutes, and
  `ployz volume mirror data --to web-2` starts a pull now. With nothing running on the volume, or
  its server not answering, it shows no time.
- **Lagging · 52 min old**: the mirror's newest point is older than three pulls, 45 minutes,
  whatever the reason.
- **Lagging: no room on web-2**: the last pull failed, here because web-2 is full. It shows until
  a pull lands.
- **Not answering**: the mirror's server didn't answer.

A pull cut short by a restart of either server goes on where it stopped at the next 15-minute
pull. Run `ployz volume mirror data --to web-2` again to pull at once.

The writer keeps points until the other server confirms the mirror is gone. When a server
is down during removal, those points can take space until it answers again.

## Older copies

Ployz Cloud still refreshes older mirrors it manages. Its deploy refresh and
`ployz volume sync` skip mirrors the writer already manages. Use **Refresh now** or
`ployz volume mirror data --to web-2` for those.

A copy the writer doesn't follow can't take over in a move. Check the writer and your
backups before removing an older copy to make room for a new mirror.

## Good to know

- **A mirror isn't an offsite backup.** It holds the data as of its last refresh, on another of
  your servers. For a copy off your servers, [back up your volumes](backups.md).
- **A mirror that fell behind for good gets a full copy.** When the volume's server no longer
  holds any point the mirror has, the next refresh or move sends the whole volume.
- **Check for [copies left behind](../troubleshooting/volumes.md#copies-left-behind-by-a-deleted-volume)** after deleting a volume.
