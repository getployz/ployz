---
title: Back up volumes
description: Keep copies of every managed volume in your own S3 bucket, and restore one into a new volume.
---

Ployz backs up every managed volume to an S3-compatible bucket you own, such as Cloudflare R2.
Your servers encrypt each backup before it leaves them, and only your servers can read it back.

## Add a bucket

Owners and admins add the bucket once for the whole cluster. In the dashboard, open
**Organization → Backups**, enter the bucket as `https://<endpoint>/<bucket>` with an access key
that can read, write and delete in it, and confirm. From a terminal on a server, or with
`--connect`:

```sh
ployz backup add https://<account>.r2.cloudflarestorage.com/backups
```

It asks for the access key ID and the secret access key without showing them. Pass
`--credentials-stdin` to read them from stdin instead, one per line.

The credentials are sealed to your servers before they leave your browser or terminal. Ployz Cloud
never sees them.

Use a bucket only Ployz writes to, and don't add lifecycle rules to it: Ployz deletes old backups
itself, and a rule that deletes earlier can break the backups that build on them.

## What gets backed up

Every managed volume that a service mounts is backed up on a fixed schedule, from the server that
writes it:

| Backup | How often | Kept for |
| --- | --- | --- |
| Hourly | Every hour | 2 days |
| Daily | Every day | 7 days |
| Weekly | Every week | 4 weeks |
| Monthly | The first weekly of each month | 3 months |

An hourly or daily backup holds only what changed, and is skipped when nothing did. Weekly and
monthly backups are always full, so a volume nobody writes to still has a backup you can restore.
A backup that others build on is kept until they're gone too, and its **Kept until** date shows
that.

A volume that no service mounts isn't backed up. Its backups stay until their **Kept until**
date, then go. So do a deleted volume's: you can restore them until then.

A volume with no backup yet shows **Not protected yet**. If a volume's full backup takes longer than
14 days to upload, it never finishes, and the volume stays unprotected. Use a faster link or a
bucket closer to the server.

## Back up now

To take a backup before a risky change, open the volume's **Backups** tab and choose **Back up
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

It lists every backup in the bucket, newest first, with when it was taken, until when it's kept,
and its digest. The dashboard shows the same list in **Organization → Backups**, and each volume's
own in its **Backups** tab.

**Checked at upload** means every part of the backup arrived intact when it was written. Anyone
with your bucket's keys can still change or delete it later, so keep those keys to yourself.

## Restore a backup

A restore always makes a new volume and leaves the original as it is. Owners and admins restore
from the volume's **Backups** tab, or with:

```sh
ployz volume restore --backup 3b9b8ff7… --into data-restored
```

Use the digest `ployz backup list` prints. Ployz downloads the backup onto one of your servers and
checks every part before it uses any of it. The new volume isn't in use yet: mount it and deploy.

```sh
ployz set db.mounts.data-restored=/var/lib/postgresql/data
ployz deploy
```

If the restore stops partway, run the same command again. It finishes that restore instead of
making another volume.
