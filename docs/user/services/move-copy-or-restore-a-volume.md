---
title: When a volume's server goes down
description: What happens to a volume when its server goes down, or when it has no writer.
---

A [volume](volumes.md) lives on one server. Moving it with its service, and restoring a snapshot
or a backup into a new volume, aren't available in this release. Your servers still take
[backups](backups.md) on schedule, and keep a volume's data where it is.

## Keep a mirror on a second server

A mirror is a read-only copy of a volume on another server, which pulls a new point every 15
minutes:

```sh
ployz volume mirror data --to web-2
ployz volume mirror ls data
ployz volume mirror rm data-web-2
```

`mirror ls` shows how far behind each mirror is. `mirror rm` asks first, or takes `--yes`, and
puts the mirror's copy in its server's trash.

## When a volume's server goes down

The services that mount the volume stop until the server is back. Nothing moves to another
server on its own, and no move starts while it's down: that server may still be writing. The
volume shows "web-1 isn't answering".

> [!WARNING]
> On 0.5, a mirror can't take over from a server that's gone. Bring the server back, and keep its
> disk until you have.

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
`web-1`'s copy.

## When a volume has no writer

A server you remove or reinstall turns every volume it held into a copy with no writer. A deploy
won't start a service that mounts one, any service that shares a volume with it, or any service
that depends on them, and says why:

```
Volume data has no writer; web-2 holds its only copy
```

The rest of the deploy goes ahead, it reads **Deployed, 2 waiting**, and `ployz deploy` exits 3.
Bring the writer's server back. If several servers hold copies, keep the newest. While one of your servers is offline, the deploy
names it instead, since it may hold the writer.

When no server holds a copy, the deploy won't start the service on a new, empty volume either:

```
Volume data was deployed, but no Server in this Cluster holds a copy of it
```

If a server you removed still holds the data, add it back.

## Good to know

- **Back up off your servers.** A snapshot is lost with its server. For a copy off them,
  [back up your volumes](backups.md).
- **A restore point is volume data, not a database dump.** A database may recover on first start,
  as after a power cut. For a clean dump, see [Back up a database](databases.md#back-up-a-database).
