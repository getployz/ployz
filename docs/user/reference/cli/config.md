---
title: ployz config
description: "Manage a Service's config files: text files mounted read-only in its containers"
---

## ployz config

Manage a Service's config files: text files mounted read-only in its containers

```sh
ployz config [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz config add

Add a config file to a Service, from --from or stdin; staged

```sh
ployz config add [OPTIONS] <service> <file>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<file>` | File name, like app.toml. |
| `--from <PATH>` | Read the content from PATH instead of stdin; - is stdin. |
| `--at <PATH>` | Absolute path it's mounted at in the containers [default: /FILE]. |
| `--mode <OCTAL>` | Permission bits [default: 0444]. |
| `--executable` | Shorthand for --mode 0555. |
| `--uid <ID>` | Owning user ID [default: 0]. |
| `--gid <ID>` | Owning group ID [default: 0]. |

## ployz config inspect

Show a config file's text and where it's mounted

```sh
ployz config inspect [OPTIONS] <service> <file>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<file>` | File name. |

## ployz config ls

List config files and where each is mounted

```sh
ployz config ls [OPTIONS] [service]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Only this Service's files. |

## ployz config mount

Mount a config file at one more path; staged

```sh
ployz config mount [OPTIONS] <service> <file> <path>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<file>` | File name. |
| `<path>` | Absolute path, like /etc/nginx/nginx.conf. |
| `--mode <OCTAL>` | Permission bits [default: 0444]. |
| `--executable` | Shorthand for --mode 0555. |
| `--uid <ID>` | Owning user ID [default: 0]. |
| `--gid <ID>` | Owning group ID [default: 0]. |

## ployz config put

Replace a config file's content, from --from or stdin; staged

```sh
ployz config put [OPTIONS] <service> <file>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<file>` | File name. |
| `--from <PATH>` | Read the content from PATH instead of stdin; - is stdin. |

## ployz config rename

Rename a config file; its content and mounts stay

```sh
ployz config rename [OPTIONS] <service> <file> <name>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<file>` | File name. |
| `<name>` | Its new name. |

## ployz config rm

Remove a config file and its mounts; staged

```sh
ployz config rm [OPTIONS] <service> <file>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<file>` | File name. |

## ployz config unmount

Stop mounting a config file at a path, or anywhere; staged

```sh
ployz config unmount [OPTIONS] <service> <file> [path]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<file>` | File name. |
| `<path>` | The path to unmount [default: every one]. |
