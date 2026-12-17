---
title: Back up volumes
description: Keep copies of your volumes in your own S3 bucket, and restore one into a new volume.
---

Ployz backs up your volumes to an S3-compatible bucket you own, such as Cloudflare R2. Your
servers encrypt each backup before it leaves them, and only your servers can read it back.

## Add a bucket

Owners and admins add one bucket for the whole cluster. The bucket also keeps a copy of your
servers' key, locked with your [recovery code](../servers/recovery-code.md), so you can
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

In the private 1.0 preview, a server keeps using the bucket it has already
verified if you remove the device that approved it. A new server, or one
that missed a bucket change, needs approval from a device it still trusts.
Approve the current bucket again on a trusted device. A server that learns
of a newer destination stops sending backups to the old one.

Use a separate, empty bucket and separate credentials for the private 1.0
preview. The preview leaves another installation's backup record and recovery
key untouched. It can't adopt a 0.x bucket or restore its backups. Keep the
0.x bucket and its recovery code for use with 0.x.

Never give a 0.x cluster access to the preview's bucket. An older server can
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

These volumes aren't backed up: one that [allows shared writes](volumes.md#share-a-volume), one a
global service mounts, one in a preview environment, and one no service mounts. Their
backups stay until their **kept until** date, then go. So do a deleted volume's: you can restore
them until then.

A volume with no backup yet shows **Not protected yet**. A backup still uploading after 14 days
may be dropped, and the volume can stay unprotected. Use a faster link or a bucket closer to the
server.

## Back up now

To take a backup before a risky change, open the volume's **Backups** tab and click **Back up
now**, or run:

```sh
ployz backup now data
```

Anyone who can deploy can back up now. If nothing changed since the last backup, nothing is
uploaded.

## See your backups

```sh
ployz backup list
```

It lists every backup in the bucket by volume, newest first, with when it was taken, until when
it's kept, and its digest. The dashboard shows each volume in **Organization → Backups**, and its
backups by tier in its **Backups** tab.

**Checked at upload** means every part of the backup arrived intact when it was written. Anyone
with your bucket's keys can still delete it later, so keep those keys to yourself.

## Restore a backup

A restore always makes a new volume and leaves the original as it is. The new volume keeps the
size limit the backup lists. Owners and admins restore
from the volume's **Backups** tab: pick a backup, choose **Restore…**, and pick the server and the
new volume's name. The services that mount the original switch to the new volume on your next
deploy.

From a terminal, use the full digest `ployz backup list` prints:

```sh
ployz volume restore --backup <digest> --into data-restored
```

Ployz downloads the backup onto the server `ployz` is connected to, and checks each part as it
arrives. To pick the server, add `--connect ssh://root@<server>`. The new volume isn't in use yet: move the mount to it and deploy.

```sh
ployz unset db.mounts.data
ployz set db.mounts.data-restored=/var/lib/postgresql/data
ployz deploy
```

In the private 1.0 preview, retry a restore on the server you originally
approved. Run the same command or click **Try again** in the dashboard.
The new volume can start only after that server has received the copy.
To change servers, discard the pending restore and start a new one.

On 0.x, if a restore from the terminal stops partway, discard the restored
volume and restore again. In the dashboard, click **Try again**.
