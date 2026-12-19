---
title: ployz volume
description: "Manage Volumes"
---

## ployz volume

Manage Volumes

```sh
ployz volume [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz volume add

Make a new Managed Volume that a staged Service mounts, as ployz service add SERVICE --volume NAME:/PATH staged it, on the Server you name, and start what mounts it there. Run it again to finish one that stopped.

```sh
ployz volume add [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<name>` | Volume name, as the staged Service mounts it. |
| `--server <SERVER>` | The Server that holds it [default: the only Server]. |
| `--size <GB>` | Size limit in GB, such as 10GB [default: what the Service declares]. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume inspect

Show a Volume, where it is mounted and where its data lives

```sh
ployz volume inspect [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume ls

List Volumes and what the next Deploy does to them

```sh
ployz volume ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume mirror

Copy a Volume read-only onto another Server; `mirror ls` lists them, `mirror rm` deletes one

```sh
ployz volume mirror [OPTIONS] --to <SERVER> <volume>
       ployz volume mirror <COMMAND>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |
| `--to <SERVER>` | The Server that gets the Mirror; it shows as VOLUME-SERVER. |
| `--wait` | Wait until the Mirror holds its first copy. |

See [services/move-copy-or-restore-a-volume.md](../../services/move-copy-or-restore-a-volume.md).

## ployz volume mirror ls

List a Volume's Mirrors and how far behind each is

```sh
ployz volume mirror ls [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |

See [services/move-copy-or-restore-a-volume.md](../../services/move-copy-or-restore-a-volume.md).

## ployz volume mirror rm

Delete a Volume's Mirror

```sh
ployz volume mirror rm [OPTIONS] <VOLUME-SERVER>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<VOLUME-SERVER>` | The Mirror, named by its Volume and Server, like data-web-2; or the Volume, with --on. |
| `--on <SERVER>` | The Server that holds the Mirror. |
| `-y, --yes` | Delete without asking. |

See [services/move-copy-or-restore-a-volume.md](../../services/move-copy-or-restore-a-volume.md).

## ployz volume rename

Rename a Volume: staged; its data and mounts stay

```sh
ployz volume rename [OPTIONS] <volume> <name>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |
| `<name>` | Its new name. |

## ployz volume restore

Restore a backup from the Cluster's bucket into a new Volume

```sh
ployz volume restore [OPTIONS] --backup <DIGEST> --into <NAME>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--backup <DIGEST>` | Restore this backup into a new Volume, Not in use, by the digest `ployz backup list` prints. |
| `--into <NAME>` | The new Volume's name. |

See [services/move-copy-or-restore-a-volume.md](../../services/move-copy-or-restore-a-volume.md).

## ployz volume rm

Remove a Volume and detach it; a Deploy of the removal deletes its data

```sh
ployz volume rm [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume rollback

Restore a Volume to one of its snapshots as a new Volume, mounted in its place

```sh
ployz volume rollback [OPTIONS] --to <SNAPSHOT> <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |
| `--to <SNAPSHOT>` | The snapshot, as `ployz volume snapshot` prints it. |
| `-y, --yes` | Roll back without asking. |

See [services/move-copy-or-restore-a-volume.md](../../services/move-copy-or-restore-a-volume.md).

## ployz volume set

Change a Volume's storage before its first deployment, resize a deployed one, or whether it allows shared writes

```sh
ployz volume set [OPTIONS] <--size <GB>|--docker|--shared-writes[=<shared-writes>]> <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--size <GB>` | Managed volume size limit in GB, such as 10GB; new Volumes default to 5GB. |
| `--docker` | Use a plain Docker volume, with no size limit (not recommended). |
| `<volume>` | Volume name. |
| `--shared-writes <shared-writes>` | Let more than one container write it: replicas of one Service, or several Services. =false refuses a second writer. One of `true`, `false`. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume snapshot

Take a snapshot of a Volume that Ployz keeps until you delete it

```sh
ployz volume snapshot [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume snapshots

List a Volume's snapshots, newest first

```sh
ployz volume snapshots [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume trash

List, restore and empty a Server's Trash

```sh
ployz volume trash [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz volume trash empty

Delete data in a Server's Trash for good

```sh
ployz volume trash empty [OPTIONS] [ID]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<ID>` | Trash entry IDs; with none, every entry. |
| `--keep-restoring` | Keep entries being restored, even when named. |
| `--server <NAME>` | Reach this Server through Ployz Cloud, with no SSH. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume trash ls

List the deleted Volume data a Server keeps for 7 days

```sh
ployz volume trash ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--server <NAME>` | Reach this Server through Ployz Cloud, with no SSH. |

See [services/volumes.md](../../services/volumes.md).

## ployz volume trash restore

Put deleted Volume data back from a Server's Trash

```sh
ployz volume trash restore [OPTIONS] <ID>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<ID>` | Trash entry ID, from ployz volume trash ls. |
| `--replace` | Put it back in place of the Volume's copy on that Server, which goes to its Trash. |
| `--even-with-data` | With --replace, replace a copy that holds data of its own too. |
| `--server <NAME>` | Reach this Server through Ployz Cloud, with no SSH. |

See [services/volumes.md](../../services/volumes.md).
