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
running on `web-1`. In Ployz Cloud, **Move** shows such a server as **No mirror** and
doesn't let you pick it.

The service stops for about the time of one mirror pull, up to `--max-downtime` (20 s by default).
If the new copy fails before it serves, the deploy starts the old one again. If `web-2` stops
answering once `web-1` has handed the service on, the deploy can't tell whether `web-2` has it, so
`db` stays stopped on `web-1` and may still be running on `web-2`. Follow what the deploy prints;
see
[When a deploy handed it to a server that stopped answering](volumes.md#when-a-deploy-handed-it-to-a-server-that-stopped-answering).

In the private 1.0 preview, a failed move can leave a copy on `web-2` after
`db` resumes on `web-1`. If the deploy says the original volume has its writer
again, [stage a fresh move](../troubleshooting/volumes.md#the-original-server-is-writing-again).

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

In the private 1.0 preview, `web-2` needs confirmation from `web-1` that
it can write to the final copy. If the connection drops at that point, the
service can stay down until both servers answer. Reconnect them and run
`ployz volume release data` to finish an interrupted move. Once `web-1` has
handed that copy to `web-2`, only `web-2` can accept it, even if the reply
was lost. If `web-2` is lost for good, keep `web-1`'s copy and
[restore a backup into a new volume](backups.md#restore-a-backup).
Check the backup time before switching traffic. Later writes may be missing.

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

If you staged a mirror change before the move, the next deploy refuses it: the change was made for
the server the volume left. Discard it, edit the volume's mirrors again and deploy.

## The old copy a move leaves

The old server keeps a read-only copy, like `data-web-1`, under **Elsewhere**. It serves nothing
and never refreshes.

- Its × deletes it right away, after you click **Delete**. Its data waits in that server's
  [trash](volumes.md#get-deleted-data-back) for 7 days.
- Restoring its last point into a new volume is turned off in this version. See
  [Restore a volume](restore-a-volume.md).

A new mirror deletes old copies on other servers first, and Details says so.

`ployz volume move`, `release`, `restore`, `mirror`, `mirror rm` and `sync --full` each start a run
in Ployz Cloud and print its id. Add `--wait` to wait for it to finish. A volume takes one run at a
time, and none while a deploy runs in its environment. `ployz volume runs data` lists what ran on
the volume and how it ended. `ployz volume release data` stops a mirror that's still running.

If a run stops partway or a command is refused, see
[Troubleshooting volumes](../troubleshooting/volumes.md).

## Good to know

- **Old copies from earlier moves stay.** A copy a move left before this version is still under
  **Elsewhere**, and you can restore from it or delete it.
