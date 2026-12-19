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

Give a Service a domain: HOST for a custom one, none for a generated one

```sh
ployz domain add [OPTIONS] <service> [host]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<host>` | Custom hostname, like app.example.com. |
| `--prefix <prefix>` | Generated domain's prefix [default: a free one when the Service has no generated domain]. |
| `--port <port>` | Container port it reaches [default: the container's PORT]. |
| `--login <login>` | Ask visitors to sign in with Ployz first; =off lets everyone in again. One of `on`, `off`. |
| `--login-open <PATH>` | A path anyone reaches without signing in, like /webhook/\*; repeat for more. |
| `--login-only <PATH>` | Ask for the login only on this path, like /admin/\*; repeat for more. |
| `--login-user-header <HEADER>` | Send who signed in to the app in this header too, like X-WEBAUTH-USER. |

See [services/domains.md](../../services/domains.md).

## ployz domain check

Re-check a domain's DNS and certificate now

```sh
ployz domain check [OPTIONS] <domain>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<domain>` | Hostname, or a generated domain's prefix. |

See [services/domains.md](../../services/domains.md).

## ployz domain ls

List domains: Ready, Setting up or Needs attention, and what to do

```sh
ployz domain ls [OPTIONS] [service]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Only this Service's domains. |

See [services/domains.md](../../services/domains.md).

## ployz domain rm

Remove a domain; it serves until a Deploy

```sh
ployz domain rm [OPTIONS] <domain>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<domain>` | Hostname, or a generated domain's prefix. |

## ployz domain set

Change a Service's domain: a generated one's prefix, its port or its Ployz login; staged until you deploy

```sh
ployz domain set [OPTIONS] <service> <prefix>
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `<service>` | Service name. |
| `<prefix>` | The domain to change, or a new prefix for its generated domain: one DNS label, unique among the Organization's generated domains. |
| `--domain <domain>` | Which generated domain, by hostname or prefix, when it has several. |
| `--port <port>` | Container port it reaches [default: the container's PORT]. |
| `--login <login>` | Ask visitors to sign in with Ployz first; =off lets everyone in again. One of `on`, `off`. |
| `--login-open <PATH>` | A path anyone reaches without signing in, like /webhook/\*; repeat for more. |
| `--login-only <PATH>` | Ask for the login only on this path, like /admin/\*; repeat for more. |
| `--login-user-header <HEADER>` | Send who signed in to the app in this header too, like X-WEBAUTH-USER. |
| `--patch <JSON>` | Set the domain's login from an object shaped like its --json, for example '{"login":{"open":["/webhook/\*"]}}'; null removes it. |

See [services/domains.md](../../services/domains.md).
