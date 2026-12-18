---
title: ployz account
description: "Commands: notifications, session, agent"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz account

Commands: notifications, session, agent

```sh
ployz account [OPTIONS] [COMMAND]
```

## ployz account notifications

Show or change which emails Ployz Cloud sends you. Your choices apply in every Organization you belong to

```sh
ployz account notifications [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--crashes <CRASHES>` | Crashed Services: email or none. Leave it out to keep it as it is. One of `email`, `none`. |
| `--deploys <DEPLOYS>` | Failed GitHub deploys: email or none. Leave it out to keep it as it is. One of `email`, `none`. |
| `--disks <DISKS>` | Server disks past 90% full: email or none. Leave it out to keep it as it is. One of `email`, `none`. |
| `--offline <OFFLINE>` | Offline Servers: email or none. Leave it out to keep it as it is. One of `email`, `none`. |
| `--upgrades <UPGRADES>` | Failed automatic Server upgrades: email or none. Leave it out to keep it as it is. One of `email`, `none`. |
| `--uptime <UPTIME>` | Uptime incidents: when a check goes down, and when it recovers: email or none. Leave it out to keep it as it is. One of `email`, `none`. |
| `--volumes <VOLUMES>` | Volumes past 90% full: email or none. Leave it out to keep it as it is. One of `email`, `none`. |

```text
Examples:
  ployz account notifications
  ployz account notifications --crashes none
  ployz account notifications --deploys email
```

Needs `org:read`.

## ployz account agent

Commands: ls, rm

```sh
ployz account agent [OPTIONS] [COMMAND]
```

## ployz account agent ls

List the agents you connected to Ployz Cloud that can still use it, newest first

```sh
ployz account agent ls [OPTIONS]
```

```text
Examples:
  ployz account agent ls
```

Needs `org:read`.

## ployz account agent rm

Disconnect one of your connected agents. It stops at once

```sh
ployz account agent rm [OPTIONS] <AGENT>
```

| Argument | What it does |
| --- | --- |
| `<AGENT>` | The agent's ID, from ployz account agent ls. |

```text
Examples:
  ployz account agent rm 0b5d6c1e-1f0e-4a8e-9a43-3f4b7c2d9e10
```

Needs `org:read`.

## ployz account session

Commands: ls, rm

```sh
ployz account session [OPTIONS] [COMMAND]
```

## ployz account session ls

List every browser and computer where you're signed in, most recently active first

```sh
ployz account session ls [OPTIONS]
```

```text
Examples:
  ployz account session ls
```

Needs `org:read`.

## ployz account session rm

Sign out one of your sessions at once. A signed-out CLI also loses its access to your Servers

```sh
ployz account session rm [OPTIONS] <SESSION>
```

| Argument | What it does |
| --- | --- |
| `<SESSION>` | The session's ID, from ployz account session ls. |

```text
Examples:
  ployz account session rm 0b5d6c1e-1f0e-4a8e-9a43-3f4b7c2d9e10
```

Needs `org:read`.
