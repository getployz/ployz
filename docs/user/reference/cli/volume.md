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

## ployz volume ls

List Volumes and what the next Deploy does to them

```sh
ployz volume ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |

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

## ployz volume mount

Switch a Service to another Volume that exists

```sh
ployz volume mount [OPTIONS] --service <SERVICE[:/PATH]> <volume>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | The Volume to switch to. |
| `--service <SERVICE[:/PATH]>` | The Service to switch, with the path when it mounts several Volumes. |
| `-y, --yes` | Switch without asking. |

See [services/backups.md](../../services/backups.md).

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

Make a new Volume from a snapshot or a backup and switch the Service to it. The old Volume stays as it is. A person confirms it at a terminal. If it stops partway, run the same command again to carry on. When the Service ran only on a Server that is gone, a backup starts it on another one.

```sh
ployz volume restore [OPTIONS] --from <COPY> <volume>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | The Volume the copy was taken of. |
| `--from <COPY>` | A snapshot from `ployz volume snapshots`, or a backup from `ployz backup list`. |
| `--service <SERVICE[:/PATH]>` | The Service to switch, when it isn't on this Volume now [default: every Service on it]. |
| `--server <SERVER>` | The Server to run it on, when the one it ran on is gone. |

See [services/backups.md](../../services/backups.md).

## ployz volume rm

Delete a Volume no running Service mounts; its data goes to its Server's Trash

```sh
ployz volume rm [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |
| `-y, --yes` | Delete without asking. |

## ployz volume set

Resize a Volume on the Server that writes it, while it runs

```sh
ployz volume set [OPTIONS] --size <GB> <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |
| `--size <GB>` | New size limit in GB, such as 20GB. |

## ployz volume snapshot

Take a snapshot of a Volume that stays unless its Server's disk fills up

```sh
ployz volume snapshot [OPTIONS] <volume>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<volume>` | Volume name. |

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

List the deleted Volume data in a Server's Trash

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
