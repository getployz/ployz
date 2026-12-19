---
title: ployz config
description: "Manage Configs: folders of text files Services mount"
---

## ployz config

Manage Configs: folders of text files Services mount

```sh
ployz config [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz config add

Add a Config; staged until you deploy

```sh
ployz config add [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<name>` | Config name, unique in the Environment. |
| `--mount <SERVICE:/DIR>` | Mount it into a Service at an absolute directory; repeatable. |

## ployz config inspect

Show a Config, its files' text and its mounts

```sh
ployz config inspect [OPTIONS] <config>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<config>` | Config name. |

## ployz config ls

List Configs and what the next Deploy does to them

```sh
ployz config ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |

## ployz config mount

Mount a Config into a Service at a directory

```sh
ployz config mount [OPTIONS] <SERVICE> <CONFIG> <DIR>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<config>` | Config name. |
| `<dir>` | Absolute directory, like /etc/nginx/conf.d. |

## ployz config put

Write one file into a Config, from --from or stdin; staged

```sh
ployz config put [OPTIONS] <config> <file>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<config>` | Config name. |
| `<file>` | Path inside the Config, like nginx.conf or conf.d/site.conf. |
| `--from <PATH>` | Read the file from PATH instead of stdin; - is stdin. |
| `--mode <OCTAL>` | Permission bits [default: 0444, or the file's current mode]. |
| `--executable` | Shorthand for --mode 0555. |
| `--uid <ID>` | Owning user ID [default: 0, or the file's current owner]. |
| `--gid <ID>` | Owning group ID [default: 0, or the file's current group]. |

See [services/configs.md](../../services/configs.md).

## ployz config rename

Rename a Config; its files and mounts stay

```sh
ployz config rename [OPTIONS] <config> <name>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<config>` | Config name. |
| `<name>` | Its new name, unique in the Environment. |

## ployz config rm

Remove a Config and unmount it everywhere

```sh
ployz config rm [OPTIONS] <config>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<config>` | Config name. |

## ployz config rm-file

Remove one file from a Config; staged

```sh
ployz config rm-file [OPTIONS] <config> <file>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<config>` | Config name. |
| `<file>` | Path of the file inside the Config. |

## ployz config unmount

Unmount a Config from a Service

```sh
ployz config unmount [OPTIONS] <service> <config>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<config>` | Config name. |
