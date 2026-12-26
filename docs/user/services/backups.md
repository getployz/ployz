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

Use a bucket only Ployz writes to, and don't add lifecycle rules to it: Ployz deletes old backups
itself, and a rule that deletes earlier can break the backups that build on them.

In the private 0.5 preview, a server keeps using the bucket it has already
verified if you remove the device that approved it. A new server, or one
that missed a bucket change, needs approval from a device it still trusts.
Approve the current bucket again on a trusted device. A server that learns
of a newer destination stops sending backups to the old one.

Use a separate, empty bucket and separate credentials for the private 0.5
preview. The preview leaves another installation's backup record and recovery
key untouched. It can't adopt a 0.4 bucket or restore its backups. Keep the
0.4 bucket and its recovery code for use with 0.4.

Never give a 0.4 cluster access to the preview's bucket. An older server can
replace its backup record and recovery key, leaving you unable to recover
the backups even if the data files are still there.

## What gets backed up

Each volume a service mounts is backed up on a fixed schedule, from the server that runs the
service:

| Backup | How often | Kept for |
| --- | --- | --- |
| Hourly | Every hour | 2 days |
| Daily | Every day | 7 days |
| Weekly | Every week | 4 weeks |
| Monthly | In place of a weekly, once the last monthly is 30 days old | 90 days |

An hourly or daily backup holds only what changed since an earlier backup it can build on, and is
skipped when nothing was written since. With none to build on, it holds everything. Weekly and monthly backups are
always full, so a volume nobody writes to still has a backup you can restore.
A backup that others build on is kept until they're gone too, and its **kept until** date shows
that.

These volumes aren't backed up: one that allows shared writes, from an earlier release, one a
global service mounts, and one no service mounts. Their
backups stay until their **kept until** date, then go. So do a deleted volume's: you can restore
them until then.

To back up a volume right away, such as before a risky change, run `ployz backup now data`. It
starts the upload on the volume's server; `ployz backup list` shows the backup once it's done.

A volume with no backup yet isn't listed in the dashboard. A backup still uploading after 14 days
may be dropped, and the volume can stay unprotected. Use a faster link or a bucket closer to the
server.

## See your backups

```sh
ployz backup list
```

It lists every backup in the bucket by volume, newest first, with when it was taken, until when
it's kept, and its digest. **Organization → Backups** in the dashboard lists each backed-up volume;
click one to see its backups.

**Checked at upload** means every part of the backup arrived intact when it was written. Anyone
with your bucket's keys can still delete it later, so keep those keys to yourself.

## Restore a backup

Restoring copies the backup into a new volume and switches your service to it. The old volume
stays as it is, so you can go back.

```sh
ployz backup list
ployz volume restore data --from <digest>
```

It names the service, when the backup was taken and the server, then asks once. Your service keeps
running while the copy is made and stops briefly for the switch. Anything it wrote after the
backup stays in the old volume.

A person confirms every restore at a terminal, so an agent or CI can't run one. If it stops
partway, run the same command again and it carries on with the same copy. The server needs room
for a second volume with the same storage limit.

To go back, run the command the restore prints, such as:

```sh
ployz volume mount data --service db
```

The volume your service left isn't backed up any more. Once you're sure you don't need it, delete
it with `ployz volume rm data`.
