---
title: ployz key
description: "Make and manage the keys CI and agents deploy with, or trust an install command's key"
---

## ployz key

Make and manage the keys CI and agents deploy with, or trust an install command's key

```sh
ployz key [OPTIONS] [COMMAND]
```

```text
If a key leaks, run ployz key rm <code>, then deploy on a Device, answering y. Don't rotate it: rotating keeps what it deployed running.
```

## ployz key add

With --ci, make a CI key on every server, and print its PLOYZ_KEY once. An agent gets its key from ployz login --agent.

With --visitor or --browser, trust a key that only connects, on every server, until it expires. It signs nothing, so it never deploys on its own.

With the key from an install command (pk1_…), trust it on this Server only. Run it on each Server that should trust it. Before a Server joins a Cluster, it replaces the key the Server trusts to join or found one, once you confirm at this Server's terminal.

```sh
ployz key add [OPTIONS] <line|--ci|--visitor <KEY>|--browser <KEY>>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--env <ENV>` | An environment the key may deploy to; repeat for more. At least one. |
| `--service <SERVICE>` | Only this service, in the one --env. |
| `--volume <SERVICE/VOLUME>` | A volume the key's deploys may mount, in each --env; repeat for more. |
| `--name <NAME>` | What to call the key, such as the pipeline that holds it. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `<line>` | The key from your install command (pk1_…), to trust on this Server. |
| `--ci` | A key for a CI pipeline. |
| `--visitor <KEY>` | Let this key read your servers for 29 days, as Ployz Cloud's Remote MCP does. It changes nothing. |
| `--browser <KEY>` | Let a browser with this key drive deploys you sign for 13 minutes. It never execs, tunnels or reads opened secrets. |
| `-y, --yes` | Trust a browser or visitor key without asking. |

```text
Examples:
  ployz key add --ci --env production --name github-actions
  ployz key add --ci --env production --volume db/data
  sudo ployz key add pk1_eyJraW5kIjoi…
```

See [servers/devices-and-keys.md](../../servers/devices-and-keys.md).

## ployz key ls

List CI and agent keys and where each may deploy

```sh
ployz key ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

See [servers/devices-and-keys.md](../../servers/devices-and-keys.md).

## ployz key rm

Stop trusting a CI or agent key on every server, for good

```sh
ployz key rm [OPTIONS] <code>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<code>` | The key's code from ployz key ls, or a browser or visitor key in full. |

```text
It removes CI and agent keys, and browser and visitor keys typed in full. Remove a device or passkey with ployz device rm.
If the key leaked, deploy on a Device afterwards, answering y.

Examples:
  ployz key rm mmg42klgyq
```

See [servers/devices-and-keys.md](../../servers/devices-and-keys.md).

## ployz key rotate

Replace a CI or agent key, and redeploy what it signed

```sh
ployz key rotate [OPTIONS] <code>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--events <FILE>` | Also write progress to FILE as NDJSON. |
| `<code>` | The key's code from ployz key ls. |

```text
If a key leaks, run ployz key rm <code>, then deploy on a Device, answering y. Don't rotate it: rotating keeps what it deployed running.

It follows each redeploy to the end, and removes the old key only once every one applied. If it stops before that, run the same command again. Put the new PLOYZ_KEY where CI deploys from as soon as it prints: a deploy with the old key keeps the old key trusted.

Examples:
  ployz key rotate mmg42klgyq
```

See [servers/devices-and-keys.md](../../servers/devices-and-keys.md).

## ployz key scope

Change where a CI or agent key may deploy, on every server

```sh
ployz key scope [OPTIONS] <code>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--env <ENV>` | An environment the key may deploy to; repeat for more. At least one. |
| `--service <SERVICE>` | Only this service, in the one --env. |
| `--volume <SERVICE/VOLUME>` | A volume the key's deploys may mount, in each --env; repeat for more. |
| `--name <NAME>` | What to call the key, such as the pipeline that holds it. |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `<code>` | The key's code from ployz key ls. |
| `--add-volume <SERVICE/VOLUME>` | Add a volume the key's deploys may mount, keeping everything else it holds. |
| `-y, --yes` | Fail instead of asking when the change widens the key or drops a volume or its name. |

```text
The flags name the whole new grant: a volume or name the key holds and the flags leave out is dropped. A change that only narrows the key goes through without asking. One that widens it, drops a volume or the name, or misses a server asks first.

Examples:
  ployz key scope mmg42klgyq --env production --service web
  ployz key scope mmg42klgyq --add-volume db/data
```

See [servers/devices-and-keys.md](../../servers/devices-and-keys.md).
