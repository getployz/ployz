---
title: Move a volume
description: Move a volume and the service that mounts it to another server.
---

A volume lives on one server. To move a service whose one container writes a volume, mirror the
volume onto the other server, then move the service. Its data moves with it into a new volume on
that server, and the next deploy runs the move:

```sh
ployz volume mirror data --to web-2 --wait
ployz service move db --to web-2
ployz deploy
```

Without a [mirror](mirror-a-volume.md) on `web-2`, the deploy refuses the move and `db` keeps
running on `web-1`.

In Ployz Cloud, open the volume, choose **Move to…**, then pick the server with the mirror.
Review the new volume name, the downtime limit and whether to keep a mirror on the original
server. Choose **Move**, then **Deploy** and confirm the changes.

The service stops for about the time of one mirror pull, up to `--max-downtime` (20 s by default).
If the new copy fails before it serves, the deploy starts the old one again. If `web-2` stops
answering once `web-1` has handed the service on, the deploy can't tell whether `web-2` has it, so
`db` stays stopped on `web-1` and may still be running on `web-2`. Follow what the deploy prints;
see
[When a deploy handed it to a server that stopped answering](volumes.md#when-a-deploy-handed-it-to-a-server-that-stopped-answering).

For such a service, `ployz volume move` is refused before anything changes:

```text
db writes data. Move it with ployz service move db --to web-2 --project shop --env production, then ployz deploy --project shop --env production.
```

For other volumes, `ployz volume move` takes the volume, and the service that mounts it, to
another server:

```sh
ployz volume move data --to web-2
```

Ployz Cloud copies the volume to `web-2` while your service keeps running, then stops it on
`web-1` for a final sync and starts it on `web-2`. The service is down only for that last step.
The command prints the run's id. Add `--wait` to wait for it to finish.

## What a move needs

Before anything stops, Ployz Cloud asks `web-2` whether it would start your service, and asks again
just before the switch. The move is refused, and your service keeps running on `web-1`, when:

- **No approved version runs there.** `web-2` starts the service only from a version an approved
  device signed, or that a
  [deploy rule](../deploy/github.md#approve-a-rule-for-deploys-on-push) built. A rule's build
  runs only on the servers the rule lists. Deploy the service so a version covers `web-2`, then
  move again.
- **`web-2` can't pull the image.** The registry refused the service's login. Fix the service's
  registry credential, deploy, then move again.
- **Other data moves with it.** The volume must be the only data the service mounts. A bind mount,
  another volume or a Docker volume can't move along, and the refusal names it.
- **Something else uses the volume.** Only your service's container may run on `web-1` with the
  volume mounted. The refusal names the others.
- **`web-2` runs an older Ployz.** Upgrade it first.

A move needs no approval of its own when the service may run in any region, as its last deploy's
approval showed. When the service is kept in a region, a move to a server in another region needs
a deploy that puts the service there first. Where an approval has an approved version to compare
with, such as the Deploy sheet in Ployz Cloud, it reads "moves data to syd". The deploy waits for
the move with the line that runs it. See
[When a volume is outside the region](regions.md#when-a-volume-is-outside-the-region).

A [drain](../servers/manage-servers.md#services-with-a-volume) doesn't move a service that writes a
volume. It leaves the service where it is and says so. Move each one with `ployz service move`, then
deploy, before or after the drain.

## The old copy a move leaves

After a service move, check the volume mounted by the service. For example, moving `db`
from `web-1` to `web-2` can leave `data` read-only on `web-1` and start `db` with
`data-2` on `web-2`. The old volume shows **Not in use**. It receives no further writes.
If you chose to keep a mirror on `web-1`, that mirror follows `data-2` and is a separate
copy.

Use `ployz volume inspect data` and `ployz volume inspect data-2` to check both volumes.
For a move that leaves an old copy in a mirror slot, follow the cleanup command Ployz
prints. Keep its `--if-old-copy` flag. It prevents removing a slot that has since become a
mirror.

## If a Cloud move stops partway

For a move started with `ployz volume move`, run `ployz volume runs data` to see how far
it got. Use `ployz volume release data` to stop the run or finish cleanup. If Ployz already
told `web-2` to start the service, release finishes the move on `web-2`. Otherwise the
service stays on `web-1` or starts there again.

If a server is offline or a command is refused, see
[Troubleshooting volumes](../troubleshooting/volumes.md).
