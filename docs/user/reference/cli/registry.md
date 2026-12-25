---
title: ployz registry
description: "Save the logins your Servers pull private images with"
---

## ployz registry

Save the logins your Servers pull private images with

```sh
ployz registry [OPTIONS] [COMMAND]
```

## ployz registry login

Save a login for one registry. Every Server pulls that registry's images with it, including Servers you add later. The token is sealed to the Cluster on this computer, and Ployz never shows it again. Saving again replaces the login.

```sh
ployz registry login [OPTIONS] --username <username> <registry>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<registry>` | The registry's host, such as ghcr.io or docker.io. |
| `-u, --username <username>` | Your username at the registry. |
| `--password-stdin` | Read the token or password from stdin instead of asking for it. |
| `--not-on-ployz` | Say that the registry and its sign-in don't run on Ployz. |

```text
Examples:
  ployz registry login ghcr.io --username octo
  ployz registry login ghcr.io --username octo --password-stdin < token.txt
  ployz registry login registry.acme.com --username octo --not-on-ployz
```

See [deploy/docker-image.md](../../deploy/docker-image.md).

## ployz registry logout

Stop using the login saved for a registry. Services keep running, but a Server that doesn't hold a private image can't pull it any more. Your Servers still store the old login, sealed, so revoke the token at the registry too.

```sh
ployz registry logout [OPTIONS] <registry>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<registry>` | The registry's host, such as ghcr.io. |

```text
Examples:
  ployz registry logout ghcr.io
```

See [deploy/docker-image.md](../../deploy/docker-image.md).

## ployz registry ls

List the registries with a saved login. Usernames and tokens stay sealed.

```sh
ployz registry ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

```text
Examples:
  ployz registry ls
  ployz registry ls --json
```
