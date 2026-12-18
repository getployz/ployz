---
title: ployz server
description: "Manage Servers"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz server

Manage Servers

```sh
ployz server [OPTIONS] [COMMAND]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

## ployz server add

Add a Server to your Organization through Cloud.

With DESTINATION, installs Ployz over SSH; without one, adds the Server this runs on.

Signed in, it asks Cloud for an enrollment token. Signed out, it asks for one at a hidden prompt, or reads --token-stdin, --token-file or PLOYZ_ENROLL_TOKEN.

--command prints one line to paste on the Server and the token beside it, then waits until it joins. With --json it returns both at once; --wait ENROLLMENT waits.

```sh
ployz server add [OPTIONS] [destination]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--label-add <KEY=VALUE>` | Set the label KEY to VALUE; repeat for more. |
| `--accepts-builds <accepts-builds>` | Whether it runs Builds. One of `true`, `false`. |
| `--accepts-services <accepts-services>` | Whether it runs Services' Containers. One of `true`, `false`. |
| `--accepts-ingress <accepts-ingress>` | Whether it serves web traffic through the Ingress Proxy. One of `true`, `false`. |
| `--name <name>` | Name the Server; it takes its hostname when omitted. |
| `--region <KEY>` | Put the Server in region KEY; it starts in default when omitted. |
| `--no-install` | Skip installing Ployz; the Server runs it already. |
| `--storage <storage>` | zfs sets up Managed volumes [Cloud default]; zfs:<device> uses an empty disk; none is Docker only. |
| `--public-ip <public-ip>` | The public IP it advertises; auto finds it, none advertises none. Default `auto`. |
| `-i, --ssh-key <ssh-key>` | SSH private key for DESTINATION. Default `~/.ssh/id_ed25519`. |
| `--replace-docker` | Replace a Docker Ployz can't use with Docker's own packages; Docker restarts. |
| `--accept-new-host-key` | Trust DESTINATION's SSH host key if this computer has none for it; a changed key is still refused. |
| `--wg-endpoint <IP[:PORT]>` | Where peers reach this Server over WireGuard. |
| `--wg-mtu <wg-mtu>` | MTU of this Server's WireGuard interface. |
| `-y, --yes` | Don't ask: reset an initialized Server, and take --storage none unless given. |
| `<destination>` | SSH destination such as root@host to install on; omit to add this Server. |
| `--token-stdin` | Read the enrollment token from Cloud as one line on stdin. |
| `--token-file <token-file>` | Read the enrollment token from a file; PLOYZ_ENROLL_TOKEN also passes it. |
| `--command` | Print one line to paste on the Server, then wait for it to join. |
| `--code <code>` | Add this Server with the code from an install command in Ployz Cloud. |
| `--key <key>` | Trust this key, from the line --command printed, when this Server joins. |
| `--wait <ENROLLMENT>` | Wait for the Server that runs a printed command to join. |
| `--cloud-url <cloud-url>` | Cloud that issued the enrollment token [default: ployz.dev]. Reads `PLOYZ_CLOUD_URL`. |
| `--network <network>` | Cluster network, when this Server founds the Cluster. Default `10.210.0.0/16`. |
| `--cluster-name <NAME>` | Name the new Cluster, when this Server starts one. |
| `--ingress-closed` | Start the new Cluster with ports 80 and 443 closed, when this Server starts one; open a Door after with ployz ingress use. |
| `--reset` | Reset an initialized Server before enrollment. |
| `--abandon-sealing-key <SEALING_KEY>` | Start a new Cluster in place of the one with this Sealing Key, which you no longer have; its sealed values can't be opened again. |
| `--show-recovery-code` | Print the recovery code under --json when founding a Cluster. |
| `--trust-passkey <CODE>` | Trust this passkey of yours on the Cluster this Server founds; repeat for more. Its code is on Security in Ployz Cloud. |
| `--no-passkeys` | Found the Cluster without trusting your passkeys; approve one later with ployz device approve. |
| `--bucket <URL>` | Found the Cluster awaiting the Sealing Key backed up in this bucket, as https://<endpoint>/<bucket>; then run ployz recover --bucket. |
| `--bucket-region <bucket-region>` | The bucket's region. Default `auto`. |
| `--credentials-stdin` | Read the bucket's access key ID and secret access key from stdin, one per line. |

See [servers/add-a-server.md](../../servers/add-a-server.md).

## ployz server build-cache-clear

Clear this execution host user's Ployz build cache. Run on the build host as the user running its Builds (including the daemon). Refuses while a Build runs, or while any process of a Build that never confirmed its end still runs; preserves completed images and unrelated Docker data. No daemon is required.

Host configuration: ~/.ployz/build.yaml. Optional cpu_cores and memory_bytes limit BuildKit and Railpack preparation, independently of Service runtime limits. Both are disabled when omitted. Optional cache_bytes and min_free_bytes are retention/GC targets, not hard peak disk quotas. Unconfigured GC uses pinned BuildKit defaults.

```sh
ployz server build-cache-clear [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

See [builds/build-resources-and-cache.md](../../builds/build-resources-and-cache.md).

## ployz server clean

Remove a Namespace the Servers run that no Environment owns, such as one a failed teardown left behind: its containers, and its Volumes with their data. Without --namespace, lists those Namespaces. It lists the Volumes whose data goes and asks yes or no; --yes answers it, and without a terminal or --yes it fails with exit 4. Signed in to Cloud without --context or --connect, Cloud removes it once you say yes.

```sh
ployz server clean [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--namespace <NAMESPACE>` | The Namespace to remove; without it, lists them. |
| `-y, --yes` | Remove it without asking. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server drain

Turn off the Server's services role, then move each replicated Service's Containers off it one at a time: a new Container starts on another Server from the same image and serves before the old one stops. No hooks run and no Deployment is recorded. Rerun to act on what remains. Turning the services role back on does not move anything back. Signed in to Cloud without --context or --connect, Cloud runs the drain.

```sh
ployz server drain [OPTIONS] <server>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<server>` | Server name or ID. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server forget

Forget a Server: take it out of the Cluster and revoke its keys, as ployz server rm does. It lists the Volumes only that Server holds and asks yes or no. When Cloud manages the Server, Cloud forgets it even with --context or --connect.

Without a Server, forget every Server of the Organization when they were deleted. Cloud tries each Server first, waiting up to ten seconds for it, and refuses while any answers. Projects, settings and Deployment history stay; Volume data on these Servers can't be recovered, and the Organization's enrollment tokens are deleted. The next ployz server add starts over; run ployz deploy afterwards to deploy your Environments to it.

Either form asks yes or no first; --yes answers it. Without a terminal or --yes it fails with exit 4, naming what goes.

```sh
ployz server forget [OPTIONS] [server]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<server>` | Server name or ID; omit to forget every Server. |
| `-y, --yes` | Forget without asking. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server joins

List the Servers waiting for you to approve their join

```sh
ployz server joins [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

Needs `servers:add`. See [servers/add-a-server.md](../../servers/add-a-server.md).

## ployz server logs

Show Server daemon logs

```sh
ployz server logs [OPTIONS] [service]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `-f, --follow` | Keep streaming new lines. |
| `-m, --machine <machine>` | Only these Servers. |
| `--since <since>` | Lines after this time: 10m, 2h, 7d, 2026-01-31, 2026-01-31T10:30:00, an RFC 3339 timestamp or Unix seconds. |
| `-n, --tail <tail>` | Lines from the end of the log; all for everything. Default `100`. |
| `--until <until>` | Lines before this time: 10m, 2h, 7d, 2026-01-31, 2026-01-31T10:30:00, an RFC 3339 timestamp or Unix seconds. |
| `--utc` | Show times in UTC. |
| `<service>` | ployz or docker [default: ployz]. |

## ployz server ls

List Servers

```sh
ployz server ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server rm

Remove a Server: take it out of the Cluster and revoke its keys. Nothing is sent to the Server, so it keeps whatever is on its disk and runs its containers until you stop them. Removing the last Server lets go of the Cluster. It lists the Volumes only that Server holds and asks yes or no; --yes answers it. Without a terminal or --yes it fails with exit 4, naming what goes. When Cloud manages the Server, Cloud removes it even with --context or --connect.

```sh
ployz server rm [OPTIONS] <server>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<server>` | Server name or ID. |
| `-y, --yes` | Remove without asking. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server set

Change a Server's name, labels, region, pool, roles, public IP or build concurrency. When a new region takes Services off the Server on the next deploy, it lists which move and which wait for a Server in their region, and asks first. --accepts-ingress=true also starts the Ingress Proxy on that Server; rerun the same command to finish a start that failed. --accepts-ingress=false stops advertising the Server in Hosted DNS from the next sync and removes its Ingress Proxy once every Server is upgraded. When no other online Server takes web traffic, through public ports or a tunnel, --accepts-ingress=false asks first; pass --yes to skip the question, which non-interactive runs need.

```sh
ployz server set [OPTIONS] <server>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `--label-add <KEY=VALUE>` | Set the label KEY to VALUE; repeat for more. |
| `--accepts-builds <accepts-builds>` | Whether it runs Builds. One of `true`, `false`. |
| `--accepts-services <accepts-services>` | Whether it runs Services' Containers. One of `true`, `false`. |
| `--accepts-ingress <accepts-ingress>` | Whether it serves web traffic through the Ingress Proxy. One of `true`, `false`. |
| `--label-rm <KEY>` | Remove the label KEY; repeat for more. |
| `--name <name>` | Its new name. |
| `--region <KEY>` | Move the Server to region KEY; '' moves it to default. |
| `--pool <NAME>` | Put the Server in pool NAME, so only replicas set to that pool run on it; '' takes it out. |
| `--public-ip <IP|none>` | The public IP it advertises; none advertises none. |
| `--build-concurrency <N|auto>` | Builds this Server runs at once; auto follows its roles and RAM. |
| `--wg-endpoint <IP[:PORT]>` | Where peers reach this Server over WireGuard; every other Server the command reaches dials the first one now, even if this Server is unreachable. |
| `-y, --yes` | Go ahead without asking when it moves Services off the Server or turns off web traffic on the last Server taking it. |
| `<server>` | Server name or ID. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server show

Show a Server: telemetry, round-trip times and its latest upgrade attempt

```sh
ployz server show [OPTIONS] <server>
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<server>` | Server name or ID. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server upgrade

Upgrade the daemon on explicitly selected Servers, one at a time, stopping at the first failure. When every daemon upgraded and any selected Server holds the ingress role, every Server with that role then moves its Ingress Proxy to the Caddy that release ships. Signed in to Cloud without --context or --connect, Cloud runs each upgrade along the Organization's Release Channel; an exact version needs --context. --all has Cloud upgrade every Server behind the Release Channel, one at a time, as the dashboard's Upgrade does, and follows each to its outcome; Ctrl-C stops following, not the upgrade.

```sh
ployz server upgrade [OPTIONS] [VERSION] [server]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<server>` | Server name or ID, in upgrade order. |
| `--all` | Upgrade every Server behind the Release Channel through Cloud. |
| `--allow-downgrade` | Move a Server to an older version than it runs without asking. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server volumes

When a Server removes a container that no new copy replaces, as a drain or scale-down does, it keeps the container's anonymous volumes so their data survives. This lists them: the Service each came from, when it was kept and its size. With prune, it deletes them: every one, the ones you name, or with --older-than only those kept at least that long ago. It shows what it will delete and asks first; --yes skips the ask, and outside a terminal it fails with confirmation_required. It never deletes a volume the Server didn't keep, or one a container uses.

```sh
ployz server volumes [OPTIONS] <server> [action] [volume]...
```

| Argument | What it does |
| --- | --- |
| `-c, --context <context>` | Act through this local context instead of the current one. Reads `PLOYZ_CONTEXT`. |
| `<server>` | Server name or ID. |
| `<action>` | prune deletes the kept volumes. One of `prune`. |
| `<volume>` | Volumes to delete, by name or the start of one; without any, every kept volume. |
| `--older-than <DURATION>` | Delete only volumes kept at least this long ago, such as 30d or 12h. |
| `-y, --yes` | Delete without asking. |

See [troubleshooting/servers.md](../../troubleshooting/servers.md).

## ployz server upgrade-policy

Show or change how your servers upgrade

```sh
ployz server upgrade-policy [OPTIONS] [COMMAND]
```

## ployz server upgrade-policy set

Change the Release Channel or automatic upgrades

```sh
ployz server upgrade-policy set [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--channel <channel>` | The Release Channel every upgrade follows. One of `stable`, `beta`. |
| `--automatic <automatic>` | Whether Servers behind the channel upgrade on their own. One of `true`, `false`. |

See [servers/manage-servers.md](../../servers/manage-servers.md).

## ployz server upgrade-policy show

Show the Organization's upgrade policy: the Release Channel its Servers follow and whether they upgrade automatically

```sh
ployz server upgrade-policy show [OPTIONS]
```

```text
Examples:
  ployz server upgrade-policy show
```

Needs `servers:read`.
