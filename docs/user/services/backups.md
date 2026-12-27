---
title: Back up volumes
description: Keep copies of your volumes in your own S3 bucket, and restore one into a new volume.
---

Ployz backs up your volumes to an S3-compatible bucket you own, such as Cloudflare R2. Your
servers encrypt each backup before it leaves them, and only your servers can read it back.

## Add a bucket

Owners and admins add one bucket for the whole cluster. The bucket also keeps
[copies of your servers' key](../servers/recovery-code.md), so you can
[recover from the bucket](../servers/recovery-code.md#recover-from-your-backup-bucket) if you
lose every server.

In the dashboard, open **Organization → Backups**, click **Add bucket**, and enter the bucket as
`https://<endpoint>/<bucket>` with an access key that can read, write and delete in it. The
dashboard needs a recovery code first: run `ployz recovery rotate`.

From a computer whose device your servers trust:

```sh
ployz backup add https://<account>.r2.cloudflarestorage.com/backups --connect ssh://root@203.0.113.10
```

It never goes through Ployz Cloud, so run it on a server or pass `--connect`. It asks for the
access key ID and the secret access key without showing them. Pass
`--credentials-stdin` to read them from stdin instead, one per line, and `--bucket-region` for a
bucket outside R2.

- **Signed in, and Ployz Cloud has your recovery code:** the bucket's copy opens with that code.
- **Otherwise:** `ployz backup add` makes a new code for the bucket's copy and prints it once.
  It's separate from any code Ployz Cloud has, so keep both.

The credentials are sealed to your servers before they leave your browser or terminal. Ployz Cloud
never sees them.

Use a bucket only Ployz writes to, with no lifecycle rules: Ployz deletes old backups itself, and
a rule that deletes earlier can break the backups that build on them.

If you remove the device that approved the bucket, servers that already use it keep using it. A new
server, or one that missed a bucket change, needs you to approve the bucket again on a trusted
device.

Use a separate, empty bucket with its own credentials for the private 0.5 preview. It can't adopt a
0.4 bucket or restore its backups, so keep that bucket and its recovery code for 0.4.

Never give a 0.4 cluster access to the preview's bucket. An older server can
replace its backup record and recovery key, and then nothing opens the backups.

## What gets backed up

Each volume a service mounts is backed up on a fixed schedule, from the server that runs the
service:

| Backup | How often | Kept for |
| --- | --- | --- |
| Hourly | Every hour | 2 days |
| Daily | Every day | 7 days |
| Weekly | Every week | 4 weeks |
| Monthly | In place of a weekly, once the last monthly is 30 days old | 90 days |

An hourly or daily backup holds what changed since an earlier one, and is skipped when nothing
did. Weekly and monthly ones are always full.
A backup that others build on is kept until they're gone too, and its **kept until** date shows
that.

A volume that a global service, or no service, mounts isn't backed up, nor is one from an earlier
release that allows shared writes. You can restore any backup until its **kept until** date.

To back up a volume right away, run `ployz backup now data`. `ployz backup list` shows it once it's
done.

The dashboard hides a volume with no backup. A backup still uploading after 14 days may be
dropped: use a faster link or a closer bucket.

## See your backups

```sh
ployz backup list
```

It lists each volume's backups, newest first, with the services that mount it, when each was taken,
until when it's kept, and its digest. A volume your servers no longer know shows an ID for a name.
**Organization → Backups** in the dashboard lists each backed-up volume; click one to see its backups.

**Checked at upload** means every part of the backup arrived intact when it was written. Anyone
with your bucket's keys can still delete it, so keep them safe.

## Restore a backup

```sh
ployz volume restore data --from <digest>
```

It copies the backup into a new volume, then switches your service to it with a brief stop. Only a
person at a terminal can confirm it. If it stops, run it again. The server needs room for both.

The old volume keeps everything written since the backup, but isn't backed up any more. Go back
with the command the restore prints, such as `ployz volume mount data --service db`.

### When the server is gone

About 5 minutes after a server goes off, the same command starts its service on another one, with
its secrets and settings. Pick the server with `--server web-2`. All the service's data must be in
one volume.

> [!WARNING]
> Anything written since the backup is only on the old server. If it comes back, it runs the service
> too, and apps may write to either one. Run `ployz deploy` then to stop the old one.
