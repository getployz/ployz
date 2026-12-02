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

1. Open your service and go to **Settings → Scale**.
2. Set **Replicas**, up to 50.
3. Run `ployz deploy` on an approved device. Your servers refuse **Deploy** in the dashboard in
   this version of Ployz, see [Deploy from the dashboard](../deploy/deployments.md#deploy-from-the-dashboard).

![Settings → Scale: Replicas with a region and a count on each row, and Resource limits](../images/service-settings-scale.png)

Ployz gives each server one replica before any server gets a second, starting from a different
server for each service, and a server with a [slow disk](#servers-with-a-slow-disk) comes last in
that order. A replica that crashes gets
no traffic until it recovers. A new replica gets none until it passes its
[healthcheck](settings.md#healthcheck); once it has, it keeps getting traffic if the check fails
later, and the dashboard warns.

### Servers with a slow disk

Each server times one small synced write to its data directory every minute, and `ployz server ls`
shows the median of its last five in the **DISK** column, such as `0.4 ms, as of 3m ago`. The
reading is published again when it moves by at least half or double and at least 1 ms, or when it
has moved at all and the published one is ten minutes old, so **as of** is when it last moved, not
when it was last taken. A server shows `slow` there when its
reading is above 10 ms and more than ten times the median of every server's reading.

A deploy that starts or replaces replicas puts a slow server last in each service's order, so it
gets a new replica only when the service has as many replicas as the servers it may run on, or no
other server takes one. It keeps the replicas it already runs that the deploy doesn't change, and
the ones a volume, host port or placement holds there. A replica it runs that the deploy replaces
starts on another server when there's room. When a slow server misses a replica it would
otherwise have got, the deploy says so in one line, as in
`web-3 has a slow disk (120 ms per synced write, Cluster median 0.4 ms), so this deploy puts new
copies of web on other Servers.`, and `--json` lists a `slow_disk` warning. A slow server is never
refused: a service that can only run there, such as one pinned to it or holding a volume there,
deploys there as before, and a deploy that would run out of room with slow servers last places
its replicas as if no disk were slow. Global services are unaffected, and a deploy preview shows
the same choice. A deploy goes by each server's latest published reading, which lags behind the
disk, so a server that slows down during or just before a deploy may still get new replicas.

To run a set number of replicas in each of your [regions](regions.md#run-a-service-in-more-than-one-region),
click **Add region** under **Replicas**, or use the CLI: `ployz set web.replicas='{"fsn":2,"syd":1}'`.

### Run replicas on chosen servers

To run replicas only on some of your servers, give `replicas` a list of rows. Each row counts the
replicas that run on servers in its region that carry its labels:

```sh
ployz set web.replicas='[{"region":"eu","pool":"boat","count":3},{"region":"eu","labels":{"disk":"nvme"},"without":["spot"],"count":1}]'
```

`region` defaults to the environment's region, `labels` names labels each server carries, and
`without` names labels none of them carries. A server's `pool` label, set with
`ployz server set <server> --pool boat`, keeps it for the rows that name that pool: a service with a
count, or a row without `pool`, doesn't run on it, though global services still do. Rows that fit
the same server share it. When a row has no matching server, its replicas wait, and the deploy
names the row, for example `eu · pool boat: 1 waiting (no matching Server)`. `ployz deploy --plan`
shows each row first with the number of servers it matches, as in `web → eu · pool boat 3: on 2 Servers`. A service with a
volume takes one row, and waits as a conflict while its volume is on a server that row doesn't match.
A row whose only matching servers run an older Ployz waits until they're upgraded. A misspelled
field is refused with its row, such as `replicas[1]: unknown field ...`.

When a row matches fewer servers than its count, its replicas share them, and both
`ployz deploy --plan` and the deploy say so, as in `web → eu · pool boat 2: 2 copies share boat-1, no other matching Server`.

### Steer where replicas go

Within the servers a service may run on, `placement` says which ones its new replicas go to first
and which ones they skip:

```sh
ployz set web.placement='{"prefer":{"servers":["db-1"]},"avoid":{"services":["postsell-mysql"],"labels":{"spot":"true"}}}'
```

`prefer` and `avoid` each name servers by `servers` (server names), `services` (servers running a
replica of another service in the environment, by the name its replicas run under) or `labels`
(label values compared without case). A server matches when it matches any of them. New replicas
go to preferred servers first, so a service with no more replicas than preferred servers runs only
on them, and the rest spread over the other servers as usual. An avoided server gets no new
replica while another server can take one; when none can, the replicas go there anyway, so
`placement` never holds a deploy back. A new volume is created on the server its service would
rather run on. Changing `placement` never restarts a replica where it runs, and never moves one off
a server just because that server is now avoided. Replicas that had to share a server because the
others were avoided spread out again on the next deploy. `services` sees where that service has a
running replica now, plus where this deploy has placed it if it deploys first; a volume that
several services share picks its first server by running replicas alone. A drain moves a replica by
the same rules. Rows still decide which servers a replica may run on: `region` and `pool` belong in a
row, not in `labels`. `ployz deploy --plan` shows each service's rules on one line, as in
`web: prefers db-1 · avoids postsell-mysql, spot=true`. `ployz unset web.placement` drops them.

### Move a replica

To move one replica to a particular server, name the service and the server:

```sh
ployz service move web --to s2
```

The new replica starts on `s2` from the image the old one runs. Once it serves, traffic switches to
it and the old one stops: `web  moved to s2, old copy stopped  done`. A service with replicas on
more than one server needs `--from` to say which one moves. Run it again to move the next replica.
Ctrl-C removes the new replica only until the move asks its server to put it in rotation. After
that, both replicas can be left in rotation; run the same command again to finish the move.

The move is refused, and nothing changes, when the server doesn't take services, can't be reached, or fits
none of the service's rows, or when it has no room or a host port the service publishes is taken
there. A service with a volume moves with its volume: `ployz volume move data --to s2`. An avoided
server is no reason to refuse: the move goes ahead and says `web avoids spot=true; its copy went to s2 anyway`.

In the dashboard, open the service and pick **Move to server…** from its **⋮** menu. Pick the server
to move to, and the server to move from when it runs on more than one, then **Move**. Servers it
can't move to are greyed out with the reason. The header shows **Moving…** until it lands.

Nothing is pinned. The next deploy places replicas by its usual spread, so it may move this one
again, even when the service has no rows or `placement`.

**CPU limit** and **Memory limit** in the same section cap what each replica can use. Ployz
doesn't check that a server has room for them, so leave some headroom.

## Add a server

1. [Add a server](../servers/add-a-server.md#add-one-server-that-joins-right-away). It joins your other servers and takes web
   traffic, like the rest.
2. Deploy again to spread your replicas onto it. Replicas only move when you deploy, and the
   dashboard's **Deploy** needs a staged change, so for now this takes the CLI:

   ```sh
   ployz deploy
   ```

   A replica the deploy restarts, for a new image or `--recreate`, starts wherever a new
   replica of that service would go, which may be another server. The deploy names each move,
   as in `web: switched 1/1 (moved copy from s001 to s017)`, and the old replica stops once the
   new ones serve. Replicas with a volume or a host port, replicas that a placement constraint
   other than a region holds, and replicas of a service that updates stop-first or rolling
   restart on the server they ran on.

   A deploy spreads each service's replicas over its servers and balances the services it
   starts across them, so no server takes far more than its share. It balances only the
   services it includes: `ployz deploy web --recreate` balances `web` and what it depends on,
   so its replicas can land elsewhere than a full deploy would put them, and a later full
   `--recreate` can place them differently again.

To see what runs where, open a server on the **Servers** page. **Running here** lists its
services.

## Give servers different jobs

Every server runs builds, runs services and takes web traffic. Turn jobs off to split the
work, for example a build server that keeps builds away from your app, or a database server
the internet can't reach. **Run builds here**, **Run services here** and **Takes web traffic** are
on each server's page. To keep an environment's services on some of your servers, such as the ones nearest
your users, give it a [region](regions.md). The [Ployz agent](../account/agent-sidebar.md) turns web traffic off but
not on.

For a build server, also turn off **Run builds here** on your other servers. Running replicas
move on your next deploy, or right away when you click **Drain** on the server's page (see
[Change what a server does](../servers/manage-servers.md#change-what-a-server-does)). Keep services on for a server that holds a volume: the services that
use it can only run there. While its services are off, a deploy doesn't attempt those services,
for example "db: Volume data is on db-1, which doesn't run services. Turn them back on with
ployz server set db-1 --accepts-services=true". The rest of the deploy still goes
ahead, and the deployment reads **Deployed, 1 waiting**, counting each service it left. While a drain runs, wait for it to end before you turn
services back on.

Turning **Takes web traffic** off drops the server from your generated addresses and stops its web
server. `ployz server set --accepts-ingress=false` only drops it from your addresses, and leaves it
serving anyone who reaches the server directly until you remove the server. To keep the internet
out, also close ports 80 and 443 in its firewall.

When no other online server takes web traffic, through public ports or a
[Cloudflare Tunnel](cloudflare-tunnel.md), turning it off takes your domains dark, so the CLI asks
first and names the door that would close. Add `--yes` to skip the question. Without a terminal, or with `--json`,
it refuses and names the command with `--yes`. Turning web traffic on never asks.

## When a server goes down

> [!WARNING]
> Ployz has no automatic failover. A database lives on one server: while that server is
> down, so is the database, and if the server is lost, so is its data. Keep your own
> [backups](databases.md#back-up-a-database).

The **Servers** page shows the server **Offline**. Replicas on your other servers keep
serving, though some requests are slower for a while, and for up to an hour some visitors may
still be sent to the offline server. Services that ran only there are down.

If `ployz exec -T db -- true` cannot find a running container while a server is not answering,
it names the missing servers and exits 3. The service may still run there, so an incomplete
answer does not mean it is gone. `ployz ps` and `ployz logs` also name servers that did not answer.
They and `ployz status` give each server 3 seconds to answer, so a server that just went down
delays them about 3 seconds, not 10. Before 0.4.0 they waited 10 seconds.

To bring services back:

1. Deploy. Services that don't use a volume on the offline server start on your other servers.
   A service whose volume is on the offline server isn't started: the deploy reports it, and
   every service that depends on it, as **Not attempted**, naming the server, and the deployment
   reads **Deployed** with the number left waiting, as in **Deployed, 2 waiting**. This works from **Deploy** in the dashboard or `ployz deploy`. To deploy only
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
   A server that answers within 10 seconds, however slowly, is deployed as usual. Before 0.4 a
   deploy skipped only a server with dropped large packets (from 0.3.8) or with Ployz stopped
   (from 0.3.12), and any other silence failed it with `Machine web-3 did not answer`. A skipped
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
   of `docker ps` on that server, not the name's suffix, such as
   `my-app-production/web copy 3f9c1e2a7b04 left running on web-1 (proxy on web-3 did not confirm)`.
2. When the server comes back, its replicas start again. Within a few minutes it takes each
   replica the deploy in step 1 replaced out of traffic, but the replica keeps running until your
   next deploy removes it. It takes out only its own replicas, so an extra one on another server
   keeps answering until that server restarts. If it can't confirm the new replica, the old one
   answers beside it. See
   [Old and new versions answer at once](../troubleshooting/deployments.md#old-and-new-versions-answer-at-once).
3. If it's gone for good, [forget it](../servers/manage-servers.md#forget-a-server-that-is-gone)
   with **Forget server** on its page or `ployz server forget web-2`. Then bring
   each of its volumes back from its mirror with **Use mirror** under the volume's **Copies**, see
   [When its server goes down](volumes.md#when-its-server-goes-down), and the others from your
   backups.

## Good to know

- **A service with a volume runs one replica**, on the volume's server, unless the volume
  [allows shared writes](volumes.md#share-a-volume).
- **Nothing scales on its own.** There's no autoscaling: you choose the number of replicas.
- **Preview environments run one replica** of each service, whatever you set here. A service
  with a count for each region runs it in the region with the most replicas.
- **Update your own A records.** If your custom domain's root points at your servers with A
  records, change them when you add or lose a server that takes web traffic. Generated
  addresses and CNAME records follow along on their own. See
  [Domains](domains.md#point-dns-at-your-servers).
