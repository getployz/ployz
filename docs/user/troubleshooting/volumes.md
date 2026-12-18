---
title: Troubleshooting volumes
description: Fix volume moves that stop partway or are refused, volumes holding other data, and copies Ployz keeps.
---

Fixes for [moving](../services/move-a-volume.md), [mirroring](../services/mirror-a-volume.md) and
restoring a volume. The examples move the volume `data` from `web-1` to `web-2`.

## The original server is writing again

In the private 0.5 preview, a failed `ployz service move` can leave a copy on
the target after the original server resumes writing. Follow these steps only
when the deploy says the original volume has its writer again. If the target
stopped answering during the handoff, [reconnect it first](../services/volumes.md#when-a-deploy-handed-it-to-a-server-that-stopped-answering).

Suppose `db` is writing to `data` on `web-1` again, and the failed move left
`data-2` on `web-2`. Run `ployz diff` and save any other edits to `db`.
The first discard below drops every staged edit to that service. The second
drops the staged creation of `data-2`. Use the names in your deploy message.

```sh
ployz discard db
ployz discard volumes.data-2
ployz diff
```

Keep the original `data` volume. Both copies stay on disk. Check that the
failed move has gone from the diff, then stage a new move.

```sh
ployz volume mirror data --to web-2 --wait
ployz service move db --to web-2
```

Reapply any other edits you saved and run `ployz deploy`. The new move
uses a separate volume beside the copy left on `web-2`.

## A move failed partway

A move runs inside a deploy, so the deploy says how it ended. If the new copy fails before it
serves, the deploy starts your service on `web-1` again. If `web-2` stopped answering once `web-1`
handed the service on, follow
[When a deploy handed it to a server that stopped answering](../services/volumes.md#when-a-deploy-handed-it-to-a-server-that-stopped-answering).
If the deploy says the original volume has its writer again, see
[The original server is writing again](#the-original-server-is-writing-again).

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
use the volume start again on their own once the pool is back, unless their [restart policy](../services/settings.md#restart-policy) is **Never**:
start those with `ployz service start`. To check the pool by hand, run
`sudo zpool status` on `web-2`.

`ployz status` says the same for a service that can't start there, and `ployz service start` on
`web-2` stops with:

```
! Could not start shop-production/db on web-2: This Server's storage pool is missing, so the Container's Volume can't mount. Reconnect its disk, then start it again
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

## A move says the other server can't start the service

```
web-2 can't start web: no approved version of web runs there. Deploy web so it can, then move data
```

Before a move stops anything, `web-2` checks it would start your service. Nothing stopped, and
your service keeps running on `web-1`. What to do depends on the reason:

- **No approved version runs there.** Deploy the service, then move again.
- **`web-2` can't pull the image**, as in "image pull failed". The registry refused the service's
  login. Fix the service's registry credential, deploy, then move again.
- **The deploy rule that built it doesn't list `web-2`.** Add `web-2` to the
  [rule](../deploy/github.md#approve-a-rule-for-deploys-on-push), or deploy the service again, then move again.
- **Another container uses the volume**, as in "web and worker all use data on web-1". Stop the
  others, then move again.
- **The service mounts other data**, as in "web also mounts uploads, which can't move with data".
  Remove that mount from the service, deploy, then move again.
- **`web-2` runs an older Ployz.** Upgrade it, then move again.

## A move says the service's image is no longer on the server

```
image sha256:3f…, which this Writer was promoted to run, is no longer on this Server, and a start after its promote pulls nothing
```

`web-2` gets your service's image before it takes over the volume, and remembers which image
that was. If `web-2` restarted during the switch, it starts your service from that same image
and doesn't pull again, so a registry outage or a tag pushed since can't change what runs. This
message means the image was deleted from `web-2` in between. Deploy the service, and the deploy
starts it on `web-2` with its image.

A move that would start your service on a server whose Ployz doesn't remember the
image this way starts nothing there and asks you to upgrade that server: `Volume move needs a newer
Ployz on web-2`. A move stops before it copies anything.

## A move says the volume plugin runs an older build

```
the volume plugin on this Server promoted the copy without recording the start's image, so it runs an older build than this daemon. Restart ployz-volume-plugin on this Server, then retry
```

The server's Ployz was upgraded, but its volume plugin still runs the old build, which doesn't
remember the service's image when it switches the volume. Restart it with
`systemctl restart ployz-volume-plugin` on that server, then retry the move.

## A deploy refuses a mirror change after a move

```
data moved to another server after its mirrors were edited. Discard that change, edit its mirrors again and deploy
```

You edited the volume's mirrors, then moved it before deploying. Discard the change in Ployz
Cloud, edit the mirrors again and deploy.

## A move or mirror says the copy may hold writes the writer doesn't have

```
this Machine's copy of … may hold writes … doesn't have, so the pull keeps it rather than replace it with a full copy; delete it with `ployz volume mirror rm` to take a fresh one
```

The server you moved or mirrored to already held a copy of the volume that may hold writes no
other server has, such as a copy a server kept when you added it back, and
the writer can't send changes on top of it. Ployz keeps that copy and stops instead of replacing
it. Delete it with `ployz volume mirror rm` only once you no longer need what it holds. The next
move or mirror then copies the volume in full.

A server running Ployz 0.4.0-beta.2 or earlier replaces such a copy with a full one instead, so
Ployz Cloud asks you to upgrade it first. See
[Ployz asks you to upgrade a server first](#ployz-asks-you-to-upgrade-a-server-first).

A mirror last refreshed by a Ployz before 0.3.0, such as a 0.3.0 beta, has no record of what it
received, so Ployz counts it as a copy that may hold such writes. Once its writer drops that
mirror's newest snapshot, every refresh stops with this message. Ployz before 0.3.0 is outside the
stable promise: delete the mirror with `ployz volume mirror rm`, then mirror again.

A mirror's server records what it received only once the writer confirms it. If the writer drops
that snapshot while the mirror's server can't reach it, the confirmation fails, the server forgets
what it received, and it counts the mirror as a copy that may hold such writes. Every later refresh
then stops with this message. Delete the mirror with `ployz volume mirror rm`, then mirror again.

## Ployz asks you to upgrade a server first

```
error: Upgrade web-1 first. Its Ployz would delete data-web-1 even if it holds writes no other Server has, so nothing was changed
error: Upgrade web-1 first. Its Ployz would replace data-web-1 with a fresh copy even if it holds writes no other Server has, so nothing was changed
```

A server running Ployz 0.4.0-beta.2 or earlier deletes any copy Ployz Cloud names, and replaces a
copy it can't add to with a full one, whatever the copy holds. It can't say whether the copy holds
writes no other server has, so Ployz Cloud sends it nothing that would delete or replace a copy.
Nothing was changed. Upgrade the server, then run the command again.

Ployz Cloud checks the server's Ployz again as it sends each such step. If the server went back to
such a Ployz after the command started, the command stops there with `..., so it wasn't asked to`
in place of `so nothing was changed`. The copy is as it was, and steps that came before it, like a
snapshot of the writer, stay done.

That covers:

- `ployz volume mirror rm`, **Delete copy** in Ployz Cloud and a deploy's delete of a copy there.
- A mirror, a move or a mirror refresh onto a copy there, unless the pull starts from the
  writer's newest snapshot and so only adds to the copy. A refresh says `data-web-1 refused the
  pull:` before the message.

The cleanup after a deleted volume keeps them too.

## A delete queued before an upgrade deletes nothing

```
data's delete was queued by an older Ployz Cloud, which didn't record the copy it deletes, so nothing was deleted. Delete the copy again.
```

A delete waiting when Ployz Cloud was upgraded has no record of the copy you confirmed, so Ployz
deletes nothing. Delete the copy again to confirm it as it is now.

## Ployz keeps a copy that may hold writes no other server has

```
data's copy on web-1 may hold writes no other Server has; only ployz volume mirror rm deletes it
```

A server running a Ployz later than 0.4.0-beta.2 deletes such a copy only when someone chose to
delete it: you ran `ployz volume mirror rm`, or you confirmed a deploy whose **Deletes data** listed
it. Anything else that would delete it stops with this message, and the server keeps the copy as it
was. Run `ployz volume mirror rm` on the copy once you no longer need what it holds, then run the
command again.

## A delete says the copy changed since it was confirmed

```
data-web-2 changed since its delete was confirmed, so nothing was deleted. Run ployz volume mirror rm data-web-2 to delete it as it is now
```

A delete removes only the copy you confirmed, as its server showed it then: the same slot, the same
newest snapshot, and the same answer to whether it may hold writes no other server has. If the
copy was replaced, refreshed or written to before the delete ran, Ployz deletes nothing. Run the
command again to see the copy as it is now. A deploy's delete says `Deploy again to confirm it as it
is now` instead, and the deploy asks again with the copy's new details.

The server checks again as it deletes the copy, so a refresh that lands after the delete was sent
keeps the copy too.

**Delete copy** in Ployz Cloud deletes the copy its dialog showed. If the server reports another
by the time you confirm, it says `web-1's copy changed since you opened Delete, so nothing was
deleted. Look at it again before you delete it`. Open **Delete copy** again.

## Copies left behind by a deleted volume

After a deploy deletes a volume or an environment, Ployz keeps each copy on your other servers
that may hold writes no other server has, such as an old copy a move left or a copy a server kept
when you added it back. It also keeps every copy on a server running Ployz 0.4.0-beta.2 or older,
since that server would delete it whatever it holds.

When a server refuses for a reason your Ployz Cloud doesn't know, the run shows the server's own
message after `web-1 refused:`. Upgrade Ployz Cloud if the message asks you to.

### With a self-hosted Ployz Cloud from before keep-written

```
web-1 is busy with data
```

A self-hosted Ployz Cloud from before servers kept these copies sends every delete the same way and
can't read why the server refused. It shows this message, or `web-1 is still busy with data`, for
a delete of any copy that may hold writes no other server has. Every old copy a move left is one.
That covers `ployz volume mirror rm`, a deploy that deletes an old copy or a mirror, and the
cleanup after a deleted volume. The server
keeps the copy and nothing is deleted. Trying again gives the same message, and the cleanup tries
again after each deploy and each hour. The server's own message, `Volume … on this Machine may hold writes no other
Machine has, so it was kept`, never reaches that Ployz Cloud. Upgrade Ployz Cloud, then run the
command again.
