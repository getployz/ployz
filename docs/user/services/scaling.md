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

1. Open your service and set its **Replicas**, up to 50.
2. Click [**Deploy**](../deploy/deployments.md#deploy-your-changes) in the bottom bar.

From the CLI, `ployz set web.replicas=3` stages the same.

Ployz gives each server one replica before any server gets a second, starting from a different
server for each service of each environment, so many projects with a `web` service don't all
start it on the same servers. Where servers are otherwise equal, one with more memory is more
likely to get a new replica. A replica that crashes gets no traffic until it recovers. A new replica
gets none until it passes its healthcheck; once it has, it keeps getting traffic if the check fails
later.

Running replicas only on chosen servers, steering them toward or away from servers, and setting
CPU and memory limits aren't available in this release.

## Add a server

1. [Add a server](../servers/add-a-server.md#add-one-server-that-joins-right-away). It joins your other servers and takes web
   traffic, like the rest.
2. Run `ployz deploy` to spread your replicas onto it. Replicas only move when you deploy.

A replica the deploy restarts, for a new image, starts wherever a new replica of that service
would go, which may be another server. The deploy names each move, and the old replica stops once
the new ones serve. Replicas with a volume or a host port, and replicas of a service that updates
stop-first or rolling, restart on the server they ran on. `ployz deploy web` balances only `web`
and what it depends on, so it can place web's replicas elsewhere than a full deploy would.

To see what runs where, open a server on the **Servers** page. **Running here** lists its
services.

## Give servers different jobs

Every server runs builds, runs services and takes web traffic. Turn jobs off to split the work,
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

1. Deploy. Services that don't use a volume on the offline server start on your other servers.
   A service whose volume is on the offline server isn't started: the deploy reports it, and
   every service that depends on it, as not attempted, naming the server. This works from **Deploy** in the dashboard or `ployz deploy`. To deploy only
   some services, name them:

   ```sh
   ployz deploy web worker
   ```

   A server that stopped answering moments ago may not show **Offline** yet. The deploy skips it
   the same way: it names the server, starts nothing there, and exits 3. The new replicas start
   serving on your other servers, but the deploy finishes only once they mark that server
   offline. If that takes more than 5 minutes, the service fails and the deploy names the server.
   A service with a Docker volume isn't attempted when no answering server holds the volume,
   because it may be on that server. From 0.3.10 the same holds for an online server whose volume
   list doesn't arrive: only the services with a volume on it aren't attempted, where before the
   whole deploy failed. Any service fails before it changes anything when the deploy
   can't read which replicas that server runs.
   A server the others still count as online is skipped the same way when it doesn't answer
   within 10 seconds: Ployz is stopped or frozen there, it is overloaded, or
   [large packets to it are dropped](../troubleshooting/servers.md#large-packets-to-a-server-are-dropped).
   A server that answers within 10 seconds, however slowly, is deployed as usual. A skipped
   server's replicas start on your other servers. Each service whose replicas moved says so on its
   row, as in `switched 1/1; web-3 skipped, copies started on web-1, any copy on web-3 still answers`,
   and `--json` lists a `moved_off` warning naming the service, the skipped server and where its
   replicas started. Before 0.4 the row read only `switched 1/1`. The next deploy that reaches
   web-3 replaces the replica left there and takes the extra one off web-1, and that service's row
   reads `switched 1/1, removed from 1 other server`. A service that
   references another, such as a cache running on a different server, no longer fails with
   `Dependency … failed its health gate`. Its proxy keeps sending requests to the replicas it
   knew, so the deploy doesn't wait for it to confirm the switch. Instead the replicas the switch
   replaced keep running and answering beside the new ones, the deploy names each one, and it
   exits 3. Until 0.3.12 the deploy waited 5 minutes for that proxy, then failed with
   `proxy on web-3 did not confirm`. Another deploy while Ployz is still stopped there leaves
   those replicas running too, names them again and exits 3, even for a service it doesn't
   change. In 0.3.12 it failed with `no other In copy … is acked by every live proxy`. From
   0.3.14, when such a deploy replaces or scales down replicas an earlier one started while
   Ployz was stopped, it removes them, since that server's proxy never sent them requests. Only
   the replicas that proxy knew stay beside the new ones. Until 0.3.14 each deploy left one more set
   running. From 0.3.14 each `left running` warning names its replica by the CONTAINER ID column
   of `docker ps` on that server, not the name's suffix, like
   `my-app--production/web copy 3f9c1e2a7b04 left running on web-1 (proxy on web-3 did not confirm)`.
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

- **A service with a volume runs one replica**, on the volume's server.
- **Nothing scales on its own.** There's no autoscaling: you choose the number of replicas.
- **Update your own A records.** If your custom domain's root points at your servers with A
  records, change them when you add or lose a server that takes web traffic. Generated
  addresses and CNAME records follow along on their own. See
  [Domains](domains.md#point-dns-at-your-servers).
