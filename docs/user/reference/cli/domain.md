---
title: ployz domain
description: "Manage public domains"
---

## ployz domain

Manage public domains

```sh
ployz domain [OPTIONS] [COMMAND]
```

## ployz domain add

Give a Service a domain you own; staged until you deploy

```sh
ployz domain add [OPTIONS] <service> <host>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<host>` | Hostname, like app.example.com. |
| `--port <port>` | Container port it reaches [default: the Service's PORT variable, else 80]. |

## ployz domain check

Check that a domain's DNS reaches your Servers

```sh
ployz domain check [OPTIONS] <domain>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<domain>` | Hostname, like app.example.com. |

## ployz domain ls

List domains, each with its Service and port

```sh
ployz domain ls [OPTIONS] [service]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Only this Service's domains. |

## ployz domain rm

Remove a domain; it serves until you deploy

```sh
ployz domain rm [OPTIONS] <domain>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<domain>` | Hostname, like app.example.com. |

## ployz domain set

Change the container port a domain reaches; staged until you deploy

```sh
ployz domain set [OPTIONS] --port <port> <domain>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<domain>` | Hostname, like app.example.com. |
| `--port <port>` | Container port it reaches. |
