---
title: Back up volumes
description: Keep copies of your volumes in your own S3 bucket, and restore one into a new volume.
---

Add an S3-compatible bucket you own, such as Cloudflare R2, then add a backup to each volume you
want to keep. Only your servers can read the backups.

## Add a bucket

Owners and admins can add several. Each one also keeps a copy of your servers' key, so you can
[recover from any of them](../servers/recovery-code.md#recover-from-your-backup-bucket) if you
lose every server.

In the dashboard, open **Organization → Backups**, click **Add bucket**, and enter the bucket as
`https://<endpoint>/<bucket>` with an access key that can read, write and delete in it. The
dashboard needs a recovery code first: run `ployz recovery rotate`.

From a computer whose device your servers trust:

```sh
ployz backup add https://<account>.r2.cloudflarestorage.com/backups --connect ssh://root@203.0.113.10
```

Run it on a server or pass `--connect`. It asks for the access key ID and the secret access key, or
reads them from stdin, one per line, with `--credentials-stdin`. Pass `--bucket-region` for a bucket
outside R2.

- **Signed in, and Ployz Cloud has your recovery code:** the bucket's copy opens with that code.
- **Otherwise:** the copy opens with your other buckets' code. For a first bucket,
  `ployz backup add` prints a new code once. Keep it as well as any code Ployz Cloud has.

Ployz Cloud never sees the credentials.

Use a bucket only Ployz writes to, with no lifecycle rules: Ployz deletes old backups itself, and
a rule that deletes earlier can break the backups that build on them.

**Replace key** gives a bucket a new access key. You can remove a bucket once no volume is backed up
to it.

If you remove the device that approved a bucket or a backup, servers that already use it keep using
it. A new server, or one that missed the change, needs you to approve it again on a trusted device.

Use an empty bucket with its own credentials for the private 0.5 preview. It can't restore 0.4
backups, and a 0.4 server that can reach its bucket can make the backups there unreadable.

## Add a backup to a volume

Click the volume on the canvas, then **Add backup** beside **Backup**. To add several volumes at
once, use **Add backup** under **Organization → Backups**.

```sh
ployz backup add data
ployz backup add data uploads --bucket backups
ployz backup rm data
```

Owners and admins can do this, and nothing restarts. The first backup starts within the hour, or
right away with `ployz backup now data`.

After you remove a volume's backup, or delete the volume, you can still restore what it has until
each one's **kept until** date. A deleted volume stays under **Organization → Backups** until then.

## When backups run

Ployz backs up each volume from the server that runs its service:

| Backup | How often | Kept for |
| --- | --- | --- |
| Hourly | Every hour | 2 days |
| Daily | Every day | 7 days |
| Weekly | Every week | 4 weeks |
| Monthly | In place of a weekly, once the last monthly is 30 days old | 90 days |

An hourly or daily backup holds what changed since an earlier one, and is skipped when nothing
did. Weekly and monthly ones are always full.
A backup that others build on is kept until they're gone too, as its **kept until** date shows.

You can't back up a global service's volume. A volume that no service mounts, or one from an
earlier release that allows shared writes, gets no new backups.

A backup still uploading after 14 days may be dropped: use a faster link or a closer bucket.

If a volume's backups can't be read, **Organization → Backups** and `ployz backup list` say why. If
its last backup failed, the dashboard says why, as does `ployz backup list` on that volume's server.

## See your backups

```sh
ployz backup list
```

Or click a volume under **Organization → Backups**. `ployz volume ls` shows each volume's bucket, or
`none`.

**Checked at upload** means every part of the backup arrived intact when it was written. Anyone
with your bucket's keys can still delete it.

## Restore a backup

```sh
ployz volume restore data --from <digest>
```

It copies the backup into a new volume, then switches your service to it with a brief stop. Only a
person at a terminal can confirm it. If it stops, run it again. The server needs room for both.

The new volume is backed up to the same bucket. The old one keeps everything written since the
backup. Go back with the command the restore prints, such as
`ployz volume mount data --service db`.

### When the server is gone

About 5 minutes after a server goes off, the same command starts its service on another one, with
its secrets and settings. Pick the server with `--server web-2`. All the service's data must be in
one volume.

> [!WARNING]
> Anything written since the backup is only on the old server. If it comes back, it runs the service
> too, and apps may write to either one. Run `ployz deploy` then to stop the old one.
