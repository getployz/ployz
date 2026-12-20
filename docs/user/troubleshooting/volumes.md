---
title: Troubleshooting volumes
description: Fix volumes placed on the wrong server, a missing storage pool, volumes holding other data, and Docker not answering.
---

## A deploy says the volume was placed on another server

```
Volume data was placed on web-1, which can't run this service. Let web-1 run it, or remove data and add it again. It holds no data yet.
```

A new volume starts on the server its first deploy chose, even when that deploy stopped before
the volume was made. A step it sent may still arrive there, so no other server starts the volume
beside it. Let `web-1` run the service again, by its labels, region or `--accepts-services`, or
free space on it when the message says it has no room. Since the volume holds no data yet, you can
also remove it and add it again, and its next deploy picks a server afresh.

If you removed that server, the message gives its ID:

```
Volume data was placed on a Server you removed (id 3f9c1e7a5b2d4c8e9a0f6b1d2c3e4f5a). Check that Server held no data in data before you remove data and add it again.
```

Forgetting the server doesn't free the volume. Once you're sure that server held no data in `data`, remove `data` and add it again.

If a deploy fails with "Another deploy placed volume data on a different server first. Deploy
again.", two deploys chose a server for it at once. Deploy again, and it starts where the first
one chose.

## A deploy says a server's storage pool is missing

```
db: not started (The storage pool on web-2 is missing, so whether it holds Volume data is unknown. Reconnect its disk, then deploy again. Services on web-2 start again on their own once the pool is back)
```

`web-2` is up, but its storage pool didn't come back, for example after a reboot with its disk
detached. `ployz server ls` shows it with `Volume support unknown`. The volume's data is still on
that disk, so don't remove the volume or add a new one with the same name: the new one would start
empty. Until the pool is back, a deploy creates no new managed volume, since the pool may hold an
earlier volume with the same name, and removes no volume, since the pool may hold its data.

Reconnect the disk, then deploy again: Ployz imports the pool on its own. Services on `web-2` that
use the volume start again on their own once the pool is back, unless their [restart policy](../reference/service-settings.md#restart-policy) is **Never**:
start those with `ployz service start`. To check the pool by hand, run
`sudo zpool status` on `web-2`.

`ployz status` says the same for a service that can't start, and `ployz service start` on
`web-2` stops with:

```
! Could not start shop--production/db on web-2: This Server's storage pool is missing, so the Container's Volume can't mount. Reconnect its disk, then start it again
```

## A deploy says the volume holds another volume's data

```
Volume 'data' holds another Volume's data under the same name, not the data this Service was approved for
```

A server opens a volume's data only for a service whose approval names that volume. An earlier
volume with the same name, or another volume's copy, left this data on `web-1`, so your service
doesn't start there and nothing is deleted. Remove the volume that holds the other data, or
[restore a backup into a new volume](../services/backups.md#restore-a-backup), then deploy.

A move that would make a copy the volume, and a new volume made under that name, are
refused the same way when a service on the server, running or stopped, was approved for other data
under that name: "Volume data is mounted by a Container approved for other data". Remove that
service from the server, or restore the data it was approved for. A mirror is never refused this
way, since no service opens it.

An external volume is one made outside Ployz, so a service never opens a volume Ployz provisioned
through an external mount, even one Docker shows without labels:

```
Volume 'data' is a Ployz Provisioned Volume, and an External mount opens only a Volume made outside Ployz
```

Mount it as a provisioned volume, or give the external volume another name.

## A volume change says Docker is not answering

```
Docker is not answering on this Machine, so Volume data keeps its copies as they are until it does
```

A deploy that makes a new volume says "so no new data is made under Volume 'data' until it does".

A server changes which copy is the volume, or makes a new one, only while Docker can say which
services use it. Start Docker on that server, or wait for it to come back, then run the command
again.
