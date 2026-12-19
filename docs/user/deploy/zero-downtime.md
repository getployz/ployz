---
title: Deploy without downtime
description: Keep your app serving through a deploy, choose how replicas are replaced, and what happens when a server is cut off.
---

With **Start first**, the default for a service without a volume, Ployz starts the new replicas
alongside the old ones and waits until they're all healthy. Then every server starts sending
the service's requests to the new replicas. Once every server has, the old replicas get no new
requests, finish the ones they have, and stop. An old replica with no open connection stops at
once; one still answering a request gets up to 3 seconds. A replica that listens on no port,
such as a worker, gets the 3 seconds whenever it holds a connection to anything outside itself.
The deploy reads applied as soon as every server has switched. The old replicas stop after
that, all at once, and one that won't stop is a warning, not a failed deploy.
Your app keeps serving the whole time.

## Keep your app serving through a deploy

- **Set a health check.** Under **Settings → Deploy**, set **Healthcheck** to an HTTP path like
  `/up` or a command like `pg_isready -h 127.0.0.1`. A new replica is ready when the path answers
  with a 2xx status or the command exits 0. A redirect, to `https://` or `/login`, fails the
  check. Without a health check, the old replica stops about a second after the new one
  starts, ready or not. A new replica that crashes after that second doesn't fail the deploy;
  `ployz status` names it. Databases Ployz creates come with one.
- **A service with a [volume](../services/volumes.md) has a short gap.** Its old replica stops
  first, so two never write the same files. To change it, see
  [Choose how a deploy replaces replicas](#choose-how-a-deploy-replaces-replicas).
- **Migrations run first.** A **Pre-deploy command**, like `npm run migrate`, runs once with the
  new code before any replica is replaced. If it fails or runs past its
  [timeout](../reference/service-settings.md#pre-deploy-timeout), 5 minutes by default, the deploy
  fails and the old version keeps running.
- **Services that depend on each other start in order.** If `web`'s
  [variables](../services/variables.md) reference `${{ postgres.DATABASE_URL }}`, `postgres`
  switches first, and passes its health check first if it has one. Services that don't depend on
  each other deploy at the same time. Name a dependency no variable shows, like a
  worker's queue, under **Start after**.

## Choose how a deploy replaces replicas

Under **Settings → Deploy**, **Update order** picks how a deploy swaps old replicas for new ones.
With **Start first** or **Stop first**, visitors reach the new version only once every new replica
is ready. With **Rolling**, they reach each server's new replica as soon as it's ready.

| Update order | What happens | Downtime |
| --- | --- | --- |
| **Start first** | New replicas start beside the old ones, and the old ones stop once the new ones are ready. Two copies run for a moment. | None |
| **Stop first** | On every server at once, each old replica stops, then its replacement starts. Traffic moves to the new replicas when they're all ready. | From the stop until every new replica is ready |
| **Rolling** | Stop first, one server at a time. A server's new replica takes traffic once it's ready, before the next server's old replica stops, so old and new versions serve together. If a server's new replica fails, the servers after it keep the old version. | None with replicas on two or more servers. On one server, as Stop first |
| **Automatic** | **Stop first** for a service with a volume, **Start first** for the rest. | As above |

**Automatic** is the default. A service with a volume can use **Start first** only when the volume
allows shared writes, because both copies write to it at once. Otherwise Ployz refuses the change
and says to choose **Stop first** or allow shared writes.

If a new replica fails, Ployz starts the old replicas it stopped again, whichever order you chose.

Whichever order you pick, a server keeps each old replica's address until the deploy's traffic
switch, so it needs a free address for every new replica too. A server has 253 addresses for
all its containers, so it can replace about 125 in one deploy. Before it starts anything, a
deploy that wouldn't fit is refused. Add a server to make room.

## When a deploy stops partway

With **Stop first** or **Rolling**, a deploy stops the old replica before its new one takes over.
If the deploy stops too, for example because the computer running `ployz deploy` lost its
connection, the old replica stays stopped. `ployz status` can't tell a running deploy from one that
stopped, so it says:

```text
web = A deploy is replacing it on web-2, or stopped partway there. If no deploy is running, run `ployz service start web` to bring the old version back.
```

To bring the old version back:

```sh
ployz service start web
```

On each of those servers, Ployz removes the deploy's new replica, starts the old one, and sends it
requests once it's healthy. That stops the deploy on those servers, even if it's still running.
Where the deploy already switched to its new replica, the new replica stays. `ployz service
restart` never does this.

A deploy that was still running ends with:

```text
`ployz service start` took web back while this deploy ran. This deploy stopped.
```

Your next deploy of `web` brings the old version back the same way, then stops before it changes
anything else:

```text
web's last deploy stopped partway. Its old version is back. Deploy again.
```

Deploy again to replace it. If a server couldn't bring the old version back, the message names it
and says why. When several services stopped partway, it names each one.

## When a server is cut off during a deploy

For a service with a domain, Ployz checks the routes that each server has loaded before it
takes the last serving replica out of traffic. This includes private DNS on servers where
you turned off web traffic. If a server can't confirm the switch, the old replica can keep
serving alongside the new version. Restore connectivity and deploy again.

Ployz waits up to five minutes for each server to switch. If a server is cut off or powered off,
the deploy keeps the new replicas, leaves the old one running there, exits 3, and says so. When
web-2 was already down as the deploy started:

```text
! If web-2 restarts and confirms the new copies within a few minutes of starting, it takes its replaced copies out of traffic. Otherwise they keep answering beside the new copies. Either way they keep running, and a left worker still takes jobs, until the next deploy.
```

When web-2 stopped answering during the deploy:

```text
! my-app-production/web copy 3f9c1e2a7b04 left running on web-2 and may still get requests (web-2 did not answer). The next deploy cleans it up.
```

Removing a service while a server that may run one of its replicas is down, or Ployz couldn't
check it, removes the replicas on the servers that answer, without waiting for the proxies to
drop them. The service reads removed, the deploy names that server and exits 3:

```text
rmme: removed 2/3; web-2 didn't answer, the next full deploy removes its copy once it is back
```

When Ployz found no replica on the servers it could check, the service still reads removed and
names the server it couldn't check:

```text
rmme: removed 0/0; couldn't check web-2, the next full deploy removes any copy there
```

A replica on web-2 may serve again once that server is back. Your next deploy of the whole
environment, with pruning on, removes it and names it.

If web-2 stops answering in the middle of the switch, the deploy can fail instead, with
`failed (2/3 ready)`, and exit 1, even though the new replicas serve
([#2600](https://github.com/getployz/ployz/issues/2600)). Deploy again once web-2 is back.

If the connection to a server drops while a new replica starts, the deploy fails with `create
Container failed` and a cause such as `connection lost`. The server may have started that replica
anyway. It keeps running beside the old ones but takes no requests, and the old replicas keep
serving. `ployz ps` lists both, and the deployment doesn't mention the extra one. Your next deploy
removes it, whatever you changed.

Until you deploy again, that server can keep answering with the old version. See
[Old and new versions answer at once](../troubleshooting/deployments.md#old-and-new-versions-answer-at-once).
