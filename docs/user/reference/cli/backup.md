---
title: ployz backup
description: "Back up Volumes to your S3 buckets"
---

## ployz backup

Back up Volumes to your S3 buckets

```sh
ployz backup [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz backup add

With a bucket's URL, adds it to this Cluster. Its credentials are sealed to the Sealing Key, and it gets a copy of that key under your recovery code; a Cluster without one gets a new recovery code, printed once. This runs on the Server or over --connect; never through Cloud. With Volume names, backs those up to a bucket from then on. Nothing restarts.

```sh
ployz backup add [OPTIONS] <target>...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<target>` | A bucket, as https://&lt;endpoint>/&lt;bucket>, or the Volumes to back up. |
| `--bucket <BUCKET>` | The bucket to back the Volumes up to [default: the only one]. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--bucket-region <bucket-region>` | The bucket's region. Default `auto`. |
| `--credentials-stdin` | Read the access key ID and the secret access key from stdin, one per line. |
| `--show-recovery-code` | Print a new recovery code under --json. |

See [services/backups.md](../../services/backups.md).

## ployz backup adopt

After ployz recover --bucket, signs the bucket's record again for this Cluster so its Servers restore from it and can back up to it. Runs on the Server or over --connect; never through Cloud.

```sh
ployz backup adopt [OPTIONS] <url>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<url>` | The bucket, as https://&lt;endpoint>/&lt;bucket>. |
| `--bucket-region <bucket-region>` | The bucket's region. Default `auto`. |
| `--credentials-stdin` | Read the access key ID and the secret access key from stdin, one per line. |

See [servers/recovery-code.md](../../servers/recovery-code.md).

## ployz backup list

Lists every backup the buckets hold, including those of deleted Volumes, until Ployz prunes them. Restore one with ployz volume restore VOLUME --from BACKUP.

```sh
ployz backup list [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

See [services/backups.md](../../services/backups.md).

## ployz backup now

Back up a Volume to its bucket now

```sh
ployz backup now [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |

## ployz backup rm

With Volume names, stops backing those up. Their backups can still be restored until each one's kept-until date. With a bucket's URL, stops using a bucket no Volume is backed up to; what it holds stays in it.

```sh
ployz backup rm [OPTIONS] <target>...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<target>` | The Volumes, or a bucket as https://&lt;endpoint>/&lt;bucket>. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |

See [services/backups.md](../../services/backups.md).
