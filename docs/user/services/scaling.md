---
title: Scaling and multiple servers
description: Run more copies of a service, spread them over your servers, and know what to do when a server goes down.
---

When one copy of your app isn't enough, run more. Each copy is a replica, and Ployz spreads
replicas over your servers. Think of your servers as one pool: a visitor can land on any of
them, and that server hands the request to a healthy replica wherever it runs.

```mermaid
flowchart LR
  visitor(["Visitors"]) --> s1["Server 1"] & s2["Server 2"]
  s1 & s2 -.-> r1["web, on server 1"] & r2["web, on server 2"] & r3["web, on server 3"]
```

## Run more replicas

1. Open your service and set its **Replicas**.
2. Click [**Deploy**](../deploy/deployments.md#deploy-your-changes) in the bottom bar.

From the CLI, `ployz set web.replicas=3` stages the same.

Ployz gives each server one replica before any server gets a second, starting from a different
server for each service of each environment, so many projects with a `web` service don't all
start it on the same servers. Where servers are otherwise equal, one with more memory is more
likely to get a new replica. A replica that crashes gets no traffic until it recovers. A new replica
gets none until it passes its healthcheck; once it has, it keeps getting traffic if the check fails
later.

Cap each replica's **CPU** and **Memory** under the service's **Limits**. Steering replicas
toward or away from servers isn't in this release.

## Add a server

1. [Add a server](../servers/add-a-server.md#add-one-server-that-joins-right-away). It joins your other servers and takes web
   traffic, like the rest.
2. Run `ployz deploy`, even with nothing staged. Your global services start a replica on it, and
   services with replicas to spare move some there. The rest keep running untouched. Replicas only
   move when you deploy.

A replica the deploy restarts, for a new image, starts wherever a new replica of that service
would go, which may be another server. The deploy names each move, and the old replica stops once
the new ones serve. Replicas with a volume or a host port, and replicas of a service that updates
stop-first or rolling, restart on the server they ran on. `ployz deploy web` balances only `web`
and what it depends on, so it can place web's replicas elsewhere than a full deploy would.

To see what runs where, open a server on the **Servers** page. **Running here** lists its
services.

## Give servers different jobs

Every server runs services and takes web traffic. Turn either off to split the work,
for example a database server the internet can't reach:

```sh
ployz server set db-1 --accepts-ingress false
ployz server set edge-1 --accepts-services false
```

Running replicas move on your next deploy, or right away with
[`ployz server drain`](../servers/manage-servers.md#drain-a-server). Keep services on for a server
that holds a volume: the services that use it can only run there. While its services are off, a
deploy doesn't attempt those services, and says so, for example "db: Volume data is on db-1, which
doesn't run services. Turn them back on with ployz server set db-1 --accepts-services=true". The
rest of the deploy still goes ahead.

Turning web traffic off drops the server from your generated addresses and stops its web server.
To keep the internet out, also close ports 80 and 443 in its firewall. When no other online server
takes web traffic, through public ports or a [Cloudflare Tunnel](cloudflare-tunnel.md), turning it
off takes your domains dark, so the CLI asks first and names the door that would close. Add
`--yes` to skip the question.

## When a server goes down

> [!WARNING]
> Ployz has no automatic failover. A database lives on one server: while that server is
> down, so is the database, and if the server is lost, so is its data. Keep your own
> [backups](backups.md).

The **Servers** page shows the server **Offline**. Replicas on your other servers keep
serving, though some requests are slower for a while, and for up to an hour some visitors may
still be sent to the offline server. Services that ran only there are down.

If `ployz exec -T db -- true` cannot find a running container while a server is not answering,
it names the missing servers and exits 3. The service may still run there, so an incomplete
answer does not mean it is gone. `ployz ps` and `ployz logs` also name servers that did not answer.
They and `ployz status` give each server 3 seconds to answer, so a server that just went down
delays them about 3 seconds.

To bring services back:

1. Run `ployz deploy` in a terminal, even with nothing staged, or `ployz deploy web worker` for
   only some services. A service with a replica on another server gets its lost ones back there.

   For services only the offline server ran, it shows their image, domains, variables and secret
   names, and asks before starting them elsewhere. They keep their secrets and config files; other
   files outside a volume stay on the old server. Changes from the last 20 seconds may be missing.
   If the server is only cut off from you, both copies run until it's back and you deploy again.

   These don't start elsewhere:
   - A service with a volume or a host folder: its data is on the offline server.
   - A service whose built image was only there. Build it again.
   - A service someone had stopped, until you name it: `ployz deploy worker`.
   - A preview, until its pull request's next push.

   With `--yes`, in CI, from a coding agent or the dashboard, a deploy leaves these services
   out. To drop one, run `ployz service rm web`: it deletes its settings for good.

   A new service starts on your other servers, unless the offline server last ran one with its
   name or domain: then the deploy names the server and starts nothing until it's back.

   A server that stopped answering moments ago may not show **Offline** yet. The deploy skips it
   the same way: it names the server, starts nothing there, and exits 3. The new replicas start
   serving on your other servers, but the deploy finishes only once they mark that server
   offline. If that takes more than 5 minutes, the service fails and the deploy names the server.
   A service with a Docker volume isn't attempted when no answering server holds the volume,
   because it may be on that server. The same holds for an online server whose volume
   list doesn't arrive. Any service fails before it changes anything when the deploy
   can't read which replicas that server runs.
   If Ployz is stopped or frozen on a server that is still on, or
   [large packets to it are dropped](../troubleshooting/servers.md#large-packets-to-a-server-are-dropped),
   no server can confirm new routes. A service with a domain then fails before any new replica
   starts, as in `Ployz isn't answering on web-3`. Run `sudo systemctl restart ployz` there, or turn
   that server off, and deploy again.

   A service without a domain skips an online server the same way when it doesn't answer
   within 10 seconds. One that answers in time, however slowly, is deployed as usual. A skipped
   server's replicas start on your other servers. Each service whose replicas moved says so on its
   row, as in `switched 1/1; web-3 skipped, copies started on web-1, any copy on web-3 still answers`,
   and `--json` lists a `moved_off` warning. The next deploy that reaches
   web-3 replaces the replica left there and takes the extra one off web-1. If web-3's proxy
   may still send requests to replaced replicas, they keep running for it. The deploy names each
   by the CONTAINER ID column of `docker ps` on that server, and exits 3, like
   `my-app--production/web copy 3f9c1e2a7b04 left running on web-1, no longer serving (proxy on web-3 did not confirm). The next deploy removes it.`
   Once web-3 answers, `ployz deploy` removes them, even with nothing new to ship.
2. When the server comes back, its replicas start again. Within a few minutes it takes each
   replica the deploy in step 1 replaced out of traffic, but the replica keeps running until your
   next deploy removes it. It takes out only its own replicas, so an extra one on another server
   keeps answering until that server restarts. If it can't confirm the new replica, the old one
   answers beside it. See
   [Old and new versions answer at once](../troubleshooting/deployments.md#old-and-new-versions-answer-at-once).
3. If it's gone for good, [forget it](../servers/remove-a-server.md#forget-a-server-that-is-gone)
   with `ployz server forget web-2`. Then recover its
   volumes: see [When a volume's server goes down](move-copy-or-restore-a-volume.md#when-a-volumes-server-goes-down).

## Good to know

- **A size-limited volume takes one replica**: a deploy refuses more.
- **Nothing scales on its own.** There's no autoscaling: you choose the number of replicas.
- **Update your own A records.** If your custom domain's root points at your servers with A
  records, change them when you add or lose a server that takes web traffic. Generated
  addresses and CNAME records follow along on their own. See
  [Domains](domains.md#point-dns-at-your-servers).
