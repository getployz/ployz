---
title: ployz backup
description: "Back up Volumes to an S3 bucket"
---

## ployz backup

Back up Volumes to an S3 bucket

```sh
ployz backup [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz backup add

Signs a bucket record with this computer's Device key and hands it to the Server, which keeps the credentials sealed to the Sealing Key. The bucket also gets a copy of the Sealing Key under your recovery code; a Cluster without one gets a new recovery code, printed once. Runs on the Server or over --connect; never through Cloud.

```sh
ployz backup add [OPTIONS] <url>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<url>` | The bucket, as https://&lt;endpoint>/&lt;bucket>. |
| `--bucket-region <bucket-region>` | The bucket's region. Default `auto`. |
| `--credentials-stdin` | Read the access key ID and the secret access key from stdin, one per line. |
| `--show-recovery-code` | Print a new recovery code under --json. |

See [services/backups.md](../../services/backups.md).

## ployz backup adopt

After ployz recover --bucket, signs the bucket's record again for this Cluster so its Servers back up to it and restore from it. Runs on the Server or over --connect; never through Cloud.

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

Lists every backup the bucket holds, including those of deleted Volumes, until Ployz prunes them. Restore one with ployz volume restore --backup DIGEST --into NAME.

```sh
ployz backup list [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

See [services/backups.md](../../services/backups.md).

## ployz backup now

Back up a Volume to the bucket now

```sh
ployz backup now [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |

See [services/backups.md](../../services/backups.md).
