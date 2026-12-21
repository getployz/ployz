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

Give a Service a domain you own; staged until you deploy. A hostname behind a Ployz login on any Service keeps it, and a Service behind one gives it that login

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
| `--login <on\|off>` | Ask visitors to sign in with Ployz first; off lets everyone in. One of `on`, `off`. |
| `--login-open <PATH>` | A path anyone reaches without signing in, like /webhook/\*; repeat for more. |
| `--login-only <PATH>` | Ask for the login only on this path, like /admin/\*; repeat for more. |
| `--login-user-header <HEADER>` | Send who signed in to the app in this header too, like X-WEBAUTH-USER. |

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

List domains, each with its Service, port and Ployz login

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

Change a domain's port or its Ployz login, which the login flags given replace; staged until you deploy

```sh
ployz domain set [OPTIONS] <domain>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<domain>` | Hostname, like app.example.com. |
| `--port <port>` | Container port it reaches. |
| `--login <on\|off>` | Ask visitors to sign in with Ployz first; off lets everyone in. One of `on`, `off`. |
| `--login-open <PATH>` | A path anyone reaches without signing in, like /webhook/\*; repeat for more. |
| `--login-only <PATH>` | Ask for the login only on this path, like /admin/\*; repeat for more. |
| `--login-user-header <HEADER>` | Send who signed in to the app in this header too, like X-WEBAUTH-USER. |
