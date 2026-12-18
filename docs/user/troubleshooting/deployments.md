---
title: Troubleshooting deployments
description: Fix failed builds, missing images, failed health checks, failed pre-deploy commands, crashing services and pushes that don't deploy.
---

Start on the deployment's page. Why it failed is under the header, in red, with the service's
name first. The page opens on the card that failed, with its servers and logs. See
[Deployments](../deploy/deployments.md).

## Following a deploy in the CLI

`ployz deploy` shows progress on stderr. On a terminal, the live block
shows one row per Service, grouped under the depth at which it starts. The count on a
row is Servers, not replicas. A deploy downloads each image only onto the Servers that run it,
and a Service starts on a Server as soon as its own image is there, so one large image holds
up only the Services that run it. A Service whose image is downloading reads `pulling 0/3`.
A Service whose pull policy is Never has nothing to pull and reads `waiting` until it starts.
When a Server is
the one holding a row up, the row names it and what it's doing, as in
`booting 0/3 · waiting on web-2 · creating`. `--json` carries the same as the
row's `wait`. See [A slow Server](#a-slow-server). A booting Service counts each Server whose new
Containers are ready, so it can read `booting 1/3` while the others boot. Once every
Server is ready it reads `switching N/N` until they switch together, then
`switched N/N`. Under Stop first or Rolling, a new Container that fails its health check, or
can't start after Ployz stopped the old one, makes the row read `rolling back` while Ployz undoes
that Server's change, such as `rolling back (1 failed)`. It counts the Servers
whose new Container already serves, as in `rolling back 1/2`, and shows no count when none does. A row whose new Containers already serve shows a `draining old` line
until every Server that takes web traffic, or still runs a web server, routes to the new ones. A Service that replaces at most 4 replicas can skip that wait, unless a proxy still lists older replicas that are gone. The deploy then reads applied and removes the Containers it no longer needs. Old copies that a
replacement leaves behind drain on each Server after the switch, so they show in
`ployz ps`, not in the live block. A Service the deploy removes reads `waiting to remove`,
then `stopping` and `removing`, then `removed`, and the summary counts it as removed. A Service
the deploy keeps but only clears an old copy of reads `removing old`, then `switched`. When the
deploy leaves old replicas running, the row reads like `switched 3/3, 2 left running` and the
summary adds `2 copies left running`; see
[Old and new versions answer at once](#old-and-new-versions-answer-at-once). The block
ends with a summary that counts the Servers involved. When a Service doesn't end up serving its
new copies, `ployz deploy` follows the summary with a line per Service on stdout,
as `ployz deployment show` prints it, such as `a: serves its new copies`,
`b: not switched to its new copies` and `c: not started`. In CI or redirected output, Ployz
prints changes as lines and says `still waiting:` after 30 seconds without a change. To capture those lines through a pipe, use `ployz deploy 2>&1 | cat`.
`--json` keeps the result on stdout; progress stays on stderr. `--events FILE` also
records the existing Deployment events as NDJSON, each naming the Deployment's `id` and
`number`. Source builds appear against their
Service before the Deploy is planned, without a depth. A failure names the Server
where it happened.

A failed deploy shows the deepest cause, available failed-container log tails, and
`inspect:` and `retry:` commands. It adds at most one `inspect:` command per failed Service,
chosen from every Server where that Service failed, in this order:

1. `ployz logs --deployment N --build <service>` when its build failed.
2. `ployz logs <service>` when any of them failed while starting, health-checking, running a
   hook for, stopping or removing a Container, or failed at an unknown step and has a
   Container log.
3. Otherwise, `ployz get <service>.image` when any of them failed to pull the image. A Service
   built from source has no `image` setting, so it gets no `inspect:` line.
4. Otherwise no `inspect:` line. A failure before any Container exists, such as creating the
   Container or preparing its Volumes, leaves nothing new to inspect: `ployz logs` would show
   only the old Container.

So a Service that failed to pull on one Server and to start on another shows only
`ployz logs <service>`.

A failed build or an image that won't pull fails the same way again, so neither offers
`retry: ployz deploy`. Nor does a deploy Ployz refused for something in your own
configuration, such as two of your services claiming the same hostname, two services that
depend on each other, or a service you asked to remove that your configuration still
contains. Its message says what to change, and deploying again without a change fails the
same way. A hostname another service still publishes keeps the retry, even when this
deploy moves it: a deploy of that service can drop the hostname before you try again. An image that won't pull offers `undo: ployz history undo N` to go back
to the version before it, even when another Server's failure picked the `inspect:` line. When a newer deployment, such as a push, takes the place of the
one you were following without shipping all of its services, the CLI says
`Deployment #3 was superseded by #4 (push bbe4f9e).` and points at `ployz deployment show 4`.
When a newer deploy takes over the environment while one running on your machine is still going,
yours stops at its next step. What the CLI says depends on how far #3 got:

- If #3 started changing your servers and attempted no volume deletion, it records what it did
  as interrupted. The CLI says `Deployment #3 did not complete.`, or, if the plan blocked a
  service, that service's name and why it was blocked.
- If #3 stopped before it started changing your servers, or after it tried to delete a volume,
  whether or not the deletion worked, nothing is recorded for it. The CLI says
  `Deployment #3 was replaced by #4 before it finished.` and points at
  `ployz deployment show 4`, and anything #3 changed shows as unknown.

A failed deploy exits with code 1. A Deployment that applied but whose result is missing
a Server, or that left an old container running because its Server didn't answer, exits
with code 3. So does one that left a service waiting, for example on a volume with no writer:
it reads `applied, 1 waiting`, or `nothing applied, 1 waiting` when no other service changed, and
prints `db is waiting:` with what it waits on. So does a removal while a Server that may run one of the service's replicas is
down or can't be checked: it removes the replicas on the Servers that answer, reads
`rmme: removed 2/3; web-2 didn't answer, the next full deploy removes its copy once it is back`,
or `rmme: removed 0/0; couldn't check web-2, the next full deploy removes any copy there` when
it found none, and the service is removed either way. Your next deploy of the whole environment
removes the replica on web-2 once it is back. A warning that names an incomplete Server observation also
makes an otherwise successful invocation exit 3 when that Server was relevant to the selected
Services or their dependencies, or to observed work the deploy affected. A Server that didn't
answer or is down, that the deploy placed nothing on, and that your Servers' shared records show
holding nothing of this environment is only named: the deploy exits 0. A deploy that removes a
service, or a service that runs on every Server, still exits 3 for it. A warning that ingress
couldn't be checked doesn't change the exit code. An Entry's
Down observation is evidence from that Entry, not proof that somebody stopped the
Server. Missing telemetry and unknown membership values alone do not establish Down.
A Server whose membership the Entry doesn't recognize (`server ls` shows a state such as
`Left`) isn't asked either, so the CLI reports it as an incomplete observation, not as Down:
`this Entry doesn't recognize its membership, so it wasn't asked`. From 0.3.10 that counts as a
Server observation gap, so an otherwise successful deploy exits 3 when that Server is relevant,
as for a Down one. Before 0.3.10 it printed the Server's ID and exited 0.

When the CLI says `Server machine-2: deployment observations are incomplete`, it includes
distinct failure causes in that Server's line and does not repeat its container or volume
omissions. The Server's observation can be incomplete even if the project has no volumes.
`--json` keeps every warning, including the individual omissions and failures.
If the CLI has no name for an observation failure yet, plain output prints the warning at
the next progress update or heartbeat, using the Machine ID if it still lacks a name.
Interactive progress can show it at once. If following stops first while progress is showing,
the warning still prints.

A failure on a Server that isn't relevant to the deploy is not a gap, so exit codes ignore it.
A deploy planned by 0.3.11 or later names that Server: `volume observation failed on Server
machine-3: …`. It prints the Machine ID instead when another Server has the same name, and
when an earlier release planned the deploy.

If Ployz cannot read every required Server's Containers and Volumes while deploying a Service
with an ingress hostname, it warns that hostname conflicts were not fully checked. Resolve the
observation warnings, then deploy again.

If Cloud stops answering while the CLI follows a Deployment, the CLI retries the read
up to three times. If Cloud still doesn't answer, the command exits 1 with
`Stopped following Deployment #N; it keeps running in Ployz Cloud.` and an `inspect:` line
for `ployz deployment follow N`. That command resumes watching without starting a new
Deployment. Ctrl-C stops following a Cloud Deployment and exits 130; an active Cloud Deployment
keeps running. The command returns its last known result when one is available, including
a completion observed during interruption. An active
Cloud request can take up to 15 seconds to return. For local execution, Ctrl-C requests
cancellation and waits for the steps under way and their cleanup to settle. Server enrollment that
already committed remains committed; follow the recovery hint if Global catch-up or
web traffic setup was interrupted.

## A slow Server

A slow Server just takes longer. The deploy waits for its slowest Server as long as that
Server keeps making progress, and the row says what it's waiting on, as in
`waiting on web-2 · creating`.

A Server that stops making progress fails the deploy with
`Server web-2 stopped making progress while creating`. Check that Server as in
[Can't reach your servers right now](servers.md#cant-reach-your-servers-right-now). A real
failure, such as an image that won't pull or a Container that fails its health check, still
fails the deploy as soon as it happens.

## My deploy failed partway

**Failed**, with some services on the new version and others on the old one

Where a new replica didn't come up, the old ones keep serving. Ployz doesn't roll back. A service
that already switched keeps the new version, services that depend on the failed one stay as they
were, and services that don't depend on it may have switched already.

> [!WARNING]
> Ployz doesn't undo a pre-deploy command. If a migration ran and the deploy then failed, your
> database keeps the change while the old version of your app runs against it.

- Fix the cause with the entries below, and deploy again.
- To try the fix somewhere else first, [copy the environment](../environments/environments.md),
  like `ployz env new fix --from production`, and fix it there. Or go back to a version that
  worked in [History](../deploy/history-and-rollback.md).

## My build failed

`Build failed. web: …`

The deployment stopped before it changed anything, so your old version keeps running. Open the
service's build card on the deployment's page and read the end of its log: the failing step is
there.
[Troubleshooting builds](builds.md) covers the common causes.

## My new version never becomes healthy

`container … failed health monitoring: did not become healthy within 30s; last check: HTTP 503`, or
`running (health: unhealthy); last check exited 127: sh: pg_isready: not found`

A new replica didn't pass its **Healthcheck** in time. Ployz stopped it and kept the old version
serving. The message ends with what the last check said: a status code, `connection refused`,
or a command's exit code and output.

- **Check the command.** Exit code 127 means the shell didn't find it in the image. Run it in
  the image yourself, and use `127.0.0.1` to reach the service from inside its container. On an
  image with no shell, pick **Direct** in the menu before the command.
- **Listen on the checked port.** The health check calls the port your domains send traffic to.
  With no domain, or domains on different ports, it calls `PORT`, `8080` unless you set it. Make
  your app listen there, or set the healthcheck's **Port**, the domain's port or `PORT` to the port it
  uses.
- **Listen on `0.0.0.0`**, not `127.0.0.1`. See
  [This app didn't respond](app-not-reachable.md#this-app-didnt-respond).
- **Answer with a 2xx status, not a redirect** to `https://` or `/login`. See
  [Deploy without downtime](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy).
- **Give it time to boot.** If you lowered **Healthcheck timeout** under **Settings → Deploy**,
  raise it. Otherwise make your app start faster.

If the server doesn't answer while Ployz stops the new replica, Ployz keeps trying for up to a
minute. If it still can't stop it, the deploy names the replica, with why in parentheses, for
example `my-app-production/web copy 3f9c1e2a7b04 left running on web-2 and may still get requests (web-2 did not answer). The next deploy cleans it up.`
The reason can also read `transport error` when the connection to the server failed.
If the connection dropped while the replica was being created, the deploy says the create may
have happened anyway instead, since Ployz never learned the replica's ID. Either way that replica
never gets requests. Each deploy of a service first removes the replicas that earlier failed
deploys of it left on servers that answer, so retrying a failing deploy leaves at most one extra
replica of that service. A replica it can't remove that way is named in the same words, and the
deploy goes on. So is one that started getting requests after the deploy planned.

## My new version runs out of memory

**The Container ran out of memory under its 16 MiB memLimit**, with the health check's last
result as the cause, and `next: ployz set 'web.memLimit=32MiB' …`

Docker killed a process in the new replica for going over the service's **memLimit**. Ployz
stopped the replica and kept the old version serving. The `next:` command doubles the limit,
up to the most **memLimit** allows, 1024 GB; set the size your app needs. A service already at
1024 GB gets no `next:` command: it has to use less memory. Nor does a service without a
**memLimit**.

## My new limit didn't apply

**web: Server edge did not apply the new limits. The Container keeps its previous limits.**,
with the server's reason as the cause, and `retry: ployz deploy …`

A deploy that only changes the CPU limit or raises the Memory limit applies it to the running
replica in place (see [Changing a limit](../services/settings.md#changing-a-limit)). Here the
server refused before changing anything, so the replica keeps its old limits. The
usual cause is a Container changed on the server outside Ployz, for example with `docker update`:
the server refuses a Memory limit below the one the Container runs with, since lowering it could
kill the Container. Ployz has no command that only replaces a replica. Deploy a change to another
setting of the service at the same time, such as a variable, and the deploy replaces the replica
with the new limits.

**web: Server edge found the Container not running, so the new limits do not apply.**

The replica had stopped before the server could change it. Run the `retry:` command. A replica
still stopped is replaced with one that has the new limits, and one its restart policy brought
back gets the new limits in place.

**web: Server edge could not confirm the new limits.**, with Docker's reason or the lost
connection as the cause

The server asked Docker for the change and got an error, read back other limits, found the
replica stopped right after the change, or didn't answer in time. Which limits the replica runs with now is not known. Run the `retry:` command: a
replica already on the new limits passes as up to date, and any other is updated again.

## My running service fails its healthcheck

A replica passed its **Healthcheck** once and fails it now. It keeps getting traffic, so the
service stays **Online**, with an amber **⚠** on its card.

- Read the service's **Logs** for what changed: a dependency down, a full disk, a slow request.
- If the check is wrong, fix it under **Settings → Deploy** and click **Deploy**.

## My app exits as soon as it starts

**Replica 3f9c1e2a7b04 on Server web-2 exited with code 1**, **… exited with code 1 and is
restarting**, **… is restarting** or **… stopped**

The new replica stopped after it started. If it stopped before its old replicas did, the old
version kept running. If it stopped after, the deploy still fails but keeps what it changed:
the old replicas are gone and the stopped one stays for its logs. Any exit code can show here. The cause is the last line your app printed, from the same logs the service's card
on the deployment's page shows; it's left out when the logs couldn't be read, or couldn't be checked for Sealed values.

- Read the service's card on the deployment's page for the rest of what your app printed before
  it stopped.
- Check the service's **Variables** for one your app needs that's missing or wrong.
- Fix the **Start command**, or clear it to run the image's own command. If the image's
  `ENTRYPOINT` didn't expect your command as its arguments, pick **Replace entrypoint** in the
  menu before it.
- Code `137` usually means the replica went over its **Memory limit**. Raise or clear it under
  **Settings → Scale**.

## A service waits on another that never comes up

`dependency … failed health gate`

This service references another in its variables, or names it under **Start after**, and that
one didn't come up healthy, so Ployz didn't start this one. Fix the service the message names first; its **Logs** say why.

If the cause says a server `did not answer`, that server didn't answer while Ployz checked the
other service. From 0.3.12, a server whose Ployz is stopped is skipped instead, and the deploy
names it. See [When a server goes down](../services/scaling.md#when-a-server-goes-down).

## My pre-deploy command failed

`The setup or pre-deploy command failed` with `exited with code 1`, or `timed out`

None of the service's replicas were replaced, so the old version keeps running. Before a service
starts, Ployz runs its pre-deploy command, and when it fails the deploy stops.

- Read the service's card on the deployment's page: the command's output is there.
- `This image has no shell` means the command ran in `sh -c` on an image without one. Pick
  **Direct** in the menu before the command, or set it as a list in the CLI.
- `timed out` means it ran longer than its timeout, 5 minutes by default. Raise the service's
  [Pre-deploy timeout](../services/settings.md#pre-deploy-timeout) up to an hour, make it faster,
  or run the slow part outside the deploy.
- To try the command in a running replica, use the CLI (CLI-only for now):

  ```sh
  ployz exec api npm run migrate
  ```

## My service shows Crashed or Stopped

None of the service's replicas is running. **Crashed** means one exited with an error or keeps
restarting; **Stopped** means they all exited cleanly, or you stopped them, and weren't restarted.
A replica you stopped reads **Stopped** whatever code your app exited with, and `ployz ps` shows
it as `stopped`. One that exited on its own before your stop reached it still reads **Crashed**.
While a deploy starts the service and none of its replicas exists yet, including while its
pre-deploy command runs, the card reads a grey **Starting**. Until the dashboard knows whether
the running deploy starts it, as just after you open the page, the line shimmers instead, and
reads a grey **Status unavailable** if the deployment can't be read. A replica that crashes during a
first deploy can read **Crashed** for a few seconds: if the deployment ends **Deployed**, there's
nothing to fix.

- Read the last lines in the service's **Logs**. If they end with no error, it may have run out of
  memory: raise **Memory limit**.
- A start command that finishes, instead of running a server, restarts over and over or stops.
  Set **Start command** to the command that runs your app.
- If it stopped because of something outside your app, like a database that was down, restart
  it: open the service, click **⋮**, then **Restart**.

`ployz ps` names each service that crashed or isn't running below its table, with the command that
brings it back: `ployz service start`, or `ployz deploy` when its first deploy didn't finish. When
Ployz Cloud reads your servers for you, as it does for a member, starting a service needs an owner
or admin, and deploying needs someone who can deploy. A service you stopped isn't named.

A service with some replicas still serving can crash in the rest. `ployz status` names those
replicas. See
[Status says a service serves fewer copies than it should](#status-says-a-service-serves-fewer-copies-than-it-should).

## Status says a service serves fewer copies than it should

```text
api   Serving 0 of 2 copies. web-1 exited with code 1, web-2 restarting.
```

`ployz status` prints this when fewer of a service's replicas serve than its last deploy gave it.
It names each replica that doesn't serve, with the state `ployz ps` shows for it. A deploy that
ended **Deployed** doesn't watch its replicas after they start, so a replica that crashes later
shows up here.

- **Restarting, exited, unhealthy, or `running, starting`.** The replica crashes or fails its
  health check. `running, starting` clears on its own once the replica passes its check within its
  start period. If it stays, read why in its logs, then fix the app and deploy again:

  ```sh
  ployz logs api
  ```

  `restarted 6 times, up 3 s` means Docker restarted the replica after it crashed, less than 10
  seconds ago, and it is running again. Status doesn't count it as serving until it stays up for
  10 seconds, so a replica that crashes every few seconds shows here even while it is briefly
  running. A replica that crashes more than 10 seconds after each start reads as serving for most
  of each run, so check its logs if one keeps coming and going.

  `exited with code 0` means your app stopped on its own without an error. A start command that
  finishes, instead of running a server, does that.
- **The storage pool on web-2 is missing.** The replica uses a managed volume, and its server's
  storage pool didn't come back, for example after a reboot with its disk detached. Reconnect the
  disk; the replica starts again on its own once the pool is back. See
  [A deploy says a server's storage pool is missing](volumes.md#a-deploy-says-a-servers-storage-pool-is-missing).
- **Draining.** The replica is out of routing but still running, and too few replicas in routing
  are left. An older Ployz daemon could leave replicas like that after it restarted.
  `ployz deploy api` deploys what is staged for the service. With nothing staged, it starts the
  replicas the service is short:

  ```sh
  ployz deploy api
  ```

The line goes away once enough replicas serve. A replica removed outside Ployz, for example with
`docker rm`, is unseen, so status can't name it.

## Status says a deploy is replacing a service

``web = A deploy is replacing it on web-2, or stopped partway there. If no deploy is running, run `ployz service start web` to bring the old version back.``

A **Stop first** or **Rolling** deploy stopped the old replica to start its new one. While that
deploy runs, the line clears once the new replica takes over. If no deploy is running, the deploy
ended first. Bring the old version back:

```sh
ployz service start web
```

That stops the deploy on those servers, even if it's still running. Then fix what stopped it and
deploy again. A deploy of `web` also brings the old version back first, then stops and asks you to
deploy again. See [When a deploy stops partway](../deploy/zero-downtime.md#when-a-deploy-stops-partway).

## Status says a service runs no copies

`api = No copies running. For a global Service, no Server matches its placement.`

`ployz status` prints this when a deployed service has no replica on any of your servers. It
checks only when every server answered and none is down. Removing the only server a service ran
on with `ployz server rm` leaves it like this, since removal doesn't move replicas. Deploy the
service to start its replicas on the servers you have:

```sh
ployz deploy api
```

If you removed the service from your config, status suggests plain `ployz deploy` instead, which
finishes removing it.

A global service runs only on servers its placement matches. When none matches, deploying it
places no replica and the line stays. Change its placement or a server's labels, then deploy.

## My service shows Not seen running

Part of your servers' report hasn't arrived yet, and none of the replicas in the part that did
is running. A replica may still be running where the report is missing, so the service doesn't
count as down. Wait a few seconds for the rest of the report.

## My service shows Server offline

Every replica of the service is on a server that's **Offline**, so the service is down. See
[A server shows Offline](servers.md#a-server-shows-offline) and
[When a server goes down](../services/scaling.md#when-a-server-goes-down). A service with replicas
on other servers keeps serving from them, and reads **Degraded** while fewer serve than it asks
for.

## Old and new versions answer at once

In the private 0.5 preview, a restarting server needs a current list of
copies from every server and confirmation from every listed proxy before
it can take its replaced copies out of traffic. It waits up to 30 seconds
for the lists to settle. If any server stays away, old copies can keep
answering. Bring all servers back online and deploy again.

`If web-2 restarts and confirms the new copies within a few minutes of starting, it takes its replaced copies out of traffic. Otherwise they keep answering beside the new copies. Either way they keep running, and a left worker still takes jobs, until the next deploy.`
or `my-app-production/web copy 3f9c1e2a7b04 left running on web-2 and may still get requests (web-2 did not answer). The next deploy cleans it up.`

On the deployment's page in the dashboard the same lines say "the next full deploy", such as
`web copy 3f9c1e2a7b04 left running on web-2 (web-2 did not answer). The next full deploy cleans it up.`,
after `web-2 is down, so this deployment couldn't check it.` when the deploy found web-2 down.

A deploy couldn't reach web-2 to retire its old replica, because web-2 was cut off or powered
off. From 0.3.12 this also happens when Ployz is stopped on web-2. Its proxy keeps sending
requests to the replicas it knew, so the deploy leaves the replicas it replaced, on any server,
running beside the new ones. If web-2 restarts and confirms the new replicas within a few minutes of starting, it takes
its old replica out of traffic on its own, but the replica keeps running. That includes a replica a
deploy replaced while the server was offline, even with nothing changed. Otherwise the replica
answers beside the new ones, so visitors get either version. That happens when web-2 comes back
from a network cut without restarting, when it can't confirm the new replicas in time, when the
server running a newer replica doesn't answer, when the newer replicas differ from each other
because a limit change reached only some of them, or when the deploy only raised a memory or CPU
limit and the replica isn't one too many. Either way an old worker takes jobs until the next
deploy. A server takes out only its own replicas, so an extra replica on another server stays
until that server restarts. Then deploy again.

1. Wait until web-2 shows online on the **Servers** page.
2. Deploy again. With nothing staged, click **Redeploy** on the newest deployment, or run:

   ```sh
   ployz deploy web
   ```

The deploy stops the old replica, and the warning doesn't come back.

## Some requests get the wrong answer after a server lost power

`proxy on web-1 did not confirm`

After web-2 lost power and came back, some requests through your other servers get the wrong
answer: an old version of your app, a redirect, or a 404 from something else on web-2. Deploys can
wait several minutes and then fail with the message above. On an earlier Ployz release, web-2 could
lose its last changes when the power went, and your other servers kept an out-of-date view of its
replicas. Ployz now saves each change on the server before the others see it, so this no longer
starts. A view that went out of date before you upgraded stays until web-2 reports those replicas
again.

1. [Upgrade Ployz](../servers/manage-servers.md#upgrade-ployz-on-a-server) on every server.
2. [Restart](../services/services.md#restart-stop-or-open-a-shell) each service that runs on
   web-2: open the service, click **⋮**, then **Restart**. Or run:

   ```sh
   ployz service restart web
   ```

The restart makes web-2 report its replicas again, and every server sends requests to them. A
deploy or **Redeploy** with nothing changed doesn't help, because it leaves the replicas as they are.
If some requests still reach web-2's old replicas a minute later, restart the service again.

A server whose root disk uses tmpfs can still lose its last changes in a power cut, and so can a
server on ZFS or Btrfs that runs an older Ployz. If that happens, restart the services on it, as
above. `ployz server ls` names each such server, and `ployz server show` adds a `store` line that
says so.

## My deploy failed when a server lost power or its network

`cause: operation timed out` or `cause: stream closed because of a broken pipe`

The server your CLI connects through stopped answering, so the deploy failed and exited 1, within
about a minute and a half. Services it had already switched run the new version, and the others
keep their old replicas. Once the server is back, deploy again to finish the rest:

```sh
ployz deploy
```

When the connection drops in the middle of a step, the deploy can't tell whether the server did
it. It says so instead of blaming the step: `db: The connection to Server web-1 dropped during
pull image, so it may have happened anyway`, with `cause: connection lost`. Your image and your
change are fine, so the deploy doesn't point you at them. A step that created or started a
replica may have left the new replica running beside the old one. If only Ployz on that server
restarted, as after a crash, the deploy connects to it again for up to a minute: it removes the new
replica, or carries on and finishes. Otherwise the new replica takes no traffic, `ployz status`
names it as `1 copy no deploy brought into routing takes no traffic`, and the next deploy removes
it.

## A server was removed during my deploy

**Server web-2 was removed while the deploy ran**

The server was removed while the deploy started replicas on it, so the deploy failed. Your app
didn't crash: removing the server stopped its replicas. A server removed while the deploy was only
stopping its old replicas doesn't fail the deploy. The deploy removes any replica it had started
on that server, as it does after any failed start. Deploy again to run the new version on the
servers you kept:

```sh
ployz deploy
```

A server on Ployz 0.3.1 or earlier reports this as **The Container exited with code 0**, with
your app's shutdown lines as the cause. A client on 0.3.1 or earlier reads a newer server's
answer the same way.

## My upload or log stream fails on a slow connection

`keep-alive timed out`

Your connection moves less than about 17 KB/s (140 kbit/s), so the server's answers to the CLI's
checks wait behind your upload or download for more than a minute, and the CLI gives up as if the
server had stopped answering. It happens during builds that upload your code, and
when a busy `ployz logs -f` waits on you, such as while you scroll it in `less`.

Run the command again from a faster connection, such as a CI runner.

## A server hasn't picked up the new version

`web = web-2 has not picked up the new copies. Check its network.`

`ployz status` prints this when web-2 is up but its proxy hasn't picked up `web`'s current copies,
so visitors who reach web-2 can get the old version. It doesn't flag a copy a deploy reported as
left running: that copy keeps serving beside the new ones until the next deploy, and the deploy's
exit 3 line is what says so. See
[Old and new versions answer at once](#old-and-new-versions-answer-at-once).

- **Check web-2's network.** Your servers need UDP port 51820 open between them. See
  [Troubleshooting servers](servers.md).
- **Wait for it to rejoin.** Once web-2 catches up, the line goes away. A server that's down
  shows as **Down** instead, and catches up once it's back.

After a server rejoins, until every proxy catches up, usually under a minute, status can name
servers that still see another one as Down. Run it again before you act.

A `read` or `deploy` token without server access doesn't show this line yet, because Ployz Cloud
reads for it.

## A server routes a replica at an old address

`web = web-3 routes a copy to 10.210.2.2, which its owner does not report. Check its network.`

`ployz status` prints this when web-3's proxy sends a replica's traffic to an address that the
server running the replica doesn't report for it. This happens when the replica's address changed,
or the replica was removed, and web-3 hasn't caught up, so visitors who reach web-3 can fail to
reach `web`. A server that doesn't answer the check adds no line. For a removed replica, status
names no server when any server that may have run the replica didn't answer or is Down.

Status skips this check while a deploy is in progress. Right after a deploy or a move, a proxy that
hasn't caught up can still route a replica that was just removed, so the line can show briefly and
go away by itself. Run status again before you act.

When status warns that `web-3 has not confirmed what its proxy serves`, one of these happened:

- Web-3's daemon has just started.
- Web-3 wrote a new proxy config without reaching the proxy.
- Web-3's proxy restarted, and web-3 hasn't loaded its config into the new proxy yet.
- Web-3 couldn't save its proxy config to disk, and a later load wasn't confirmed. A restarted
  proxy would serve the older file, so web-3 claims nothing until a load is confirmed again. Check
  free space and permissions on web-3's disk.
- Web-3's proxy refused a certificate, and web-3 hasn't read the cluster's state since.
- Status couldn't read what web-3 routes within 3 seconds, which a slow link between servers can
  cause.

Until web-3's proxy loads a config web-3 can see, status doesn't check what web-3 routes.
The warning goes away once the proxy answers, usually within 2 seconds of a daemon restart or
upgrade. If it stays, web-3's proxy isn't answering its daemon, web-3 can't load its config into
the proxy, or web-3 can't write its proxy files to disk. See [Troubleshooting servers](servers.md).

- **Check web-3's network.** Your servers need UDP port 51820 open between them. See
  [Troubleshooting servers](servers.md).
- **Wait for it to catch up.** Once web-3's proxy routes the replica at its current address, the
  line goes away.

A `read` or `deploy` token without server access doesn't show this line yet.

## A newer deploy is already serving

`error: web: A newer deploy is already serving my-app-production/web.`

Another deploy that started after yours brought its version of `web` online while yours ran.
Yours fails and exits 1.
It removed the replicas it had started for `web`, and the newer version keeps serving. When the
service deploys **Stop first** ([Service settings](../services/settings.md)), yours also removes
the old replica it stopped, and says
`A newer deploy is already serving; the old Container will not serve again.` A deploy that loses
this way shows no log tail, because nothing failed to start. `ployz deployment show` lists the
service as `web: a newer deploy serves it`. If you want your version, deploy again.

Deploys are ordered by when they start, read from the clock of the computer or Cloud that runs
them. A deploy also always orders after every replica its plan saw, so a computer whose clock runs
behind loses only to replicas on a server that didn't answer when it planned. Set that computer's
clock right before you deploy again.

## A stopped replica won't start

`Container … is out of rotation and cannot start again. Deploy the Service again.`

`ployz service start` brings back only replicas you stopped. A deploy retired this one, so it
can't serve again. Deploy the service instead:

```sh
ployz deploy web
```

## A started replica gets no requests

`Container … is left Pending and not routed: no Deploy brought it In. Deploy the Service again to route it.`

A deploy that failed left this replica behind before it ever served. `ployz service start` and
`ployz service restart` run it, but never send it requests, because two versions would answer at
once. The command exits 3. Deploy the service to put a replica in service:

```sh
ployz deploy web
```

## A restarted replica is left out of routing

`Container … is left Held and not routed: copy … of app/web is In at gen 1843200001228800, newer than this copy's gen 1843199998771201. The newer copy serves the Service; ployz deploy web replaces this one.`

A later deploy changed the service and started a newer replica, but this older one still runs the
old version. `ployz service restart` and `ployz service start` keep it out of routing, because the
newer version serves the service. The command exits 3. Deploy the service to replace the old
replica:

```sh
ployz deploy web
```

A replica a deploy kept as it was, such as the existing ones when you only raised the replica
count, goes back into routing. To tell the two apart, Ployz asks the server that runs the newer
replica for its full settings, variable values and config file contents included. So if a deploy
changed only those and couldn't replace the replica on a server, for example because that server
was unreachable, the old replica serves there once the server is back, until a restart or the next
deploy, and a restart keeps it out. If that server doesn't answer within a few seconds, Ployz
can't tell, and the restart routes the old replica as before. Deploy the service to replace it.

## Ployz restarted on a server during my deploy

`cause: connection to the daemon closed` or `cause: stream closed because of a broken pipe`

Ployz restarted on the server your deploy connects through, as it does during an upgrade or after
a crash. The deploy connects to it again for up to a minute. If the restart didn't cut off a step's
answer, the deploy carries on and finishes. If it did, as for a replica being created at that
moment, the deploy removes the new replicas, exits 1 within about a minute, and the deployment
reads Failed. Deploy again, or redeploy the failed deployment, and Ployz finishes the switch and
removes anything the failed deploy left behind:

```sh
ployz deploy
```

Do it right away when the service deploys **Stop first**, the default for a single replica with a
volume ([Service settings](../services/settings.md)): the failed deploy may already have stopped the
old replica, so the service is down until the next deploy. Otherwise a replica that was serving
before the deploy keeps serving, sometimes beside a new one. A service's first deploy has no old
replica: it serves only if its new replica was already taking traffic before the failure; otherwise deploy again.

When Ployz restarts on another server the deploy uses, the deploy waits for it and carries on.

A server on an earlier Ployz release keeps the connection open when it restarts, so the deploy
hangs on `still waiting:` instead of failing. That includes the restart that upgrades a server to
this release. Stop the command and deploy again.

## My deployment stays Queued

- Another deployment of the environment is running. Yours runs after it; cancel that one from
  **Deployments** if it's stuck.
- It's building on GitHub Actions, and the run hasn't started or finished. The service's build
  card on the deployment's page shows where it is.
- The bottom bar shows **Add server**: your organization has no server yet.
  [Add one](../servers/add-a-server.md). **Deploy now** says
  `This Organization has no servers yet, so nothing deployed. Add one, then deploy again.`
- Nothing else is running: click **Deploy now** on the deployment's page.

## My push didn't deploy

- **Auto-deploy** is off under **Settings → Source**, or the push went to another Git branch.
  **Deploy** still builds the branch's newest commit.
- You revoked automatic deploys under **Settings → Automatic deploys**. The next **Deploy** of
  the service shows `Approves pushes from acme/web on main` and signs the rule again with it.
- **Watch paths** are set and the push changed none of those files.
- **Wait for CI** is on: the deployment reads **Waiting for CI** until the checks pass, or
  **CI failed** when one failed. If no checks ran, it waits for your next push. Re-run the check
  on GitHub, or push again. See [Wait for CI](../deploy/github.md#wait-for-ci).
- The repository is public and connected without the Ployz GitHub App. See
  [Deploy a public repository without the app](../deploy/github.md#deploy-a-public-repository-without-the-app).
- Your organization has no servers. [Add one](../servers/add-a-server.md). A deploy you start
  says `This Organization has no servers yet, so nothing deployed. Add one, then deploy again.`

## My new image didn't deploy

Pushing an image to your registry deploys nothing, and **Deploy** in the dashboard may keep the
image a service already runs while its tag, like `latest`, is unchanged. `ployz deploy` from an
approved device asks the registry again. Give each release a new tag, or a new digest for a
private image, and change **Container image** to it. See
[Ship a new version of your image](../deploy/docker-image.md#ship-a-new-version-of-your-image).

## My image isn't found

**Failed at pull**, with `Image nginx:1.27-alpne not found, or its registry needs credentials`

Your servers couldn't download the image, so the deploy stopped before any of its services
changed. A version that was already running keeps running. A registry answers the same way for a tag that
doesn't exist and for a private image you have no access to.

- Check the name and tag under **Settings → Source**. Look for typos, and check that the tag is
  published on the registry.
- If the image is private, add **Registry credentials**, or replace a token that expired. See
  [Use a private image](../deploy/docker-image.md#use-a-private-image).

**Failed at pull**, with `this Server won't pull the image with its registry login`

The cause line under it says why:

- `the registry credentials are for ghcr.io, and the image is on quay.io`: the image moved to
  another registry. Enter its credentials again under **Settings → Source**.
- `Docker on this Server reaches … without TLS`: the registry is in the server's
  `insecure-registries`, or its address is. Serve the registry over TLS.
- `Docker on this Server pulls Docker Hub images through a mirror`: remove `registry-mirrors` from
  the server's Docker settings, or use a public image.
- `write the image's registry in lowercase`: fix the image name, like `ghcr.io/acme/web`.

See [Use a private image](../deploy/docker-image.md#use-a-private-image).

A server that can't look up a hostname while pulling says so instead:

**Failed at pull**, with `Host registry.example.invalid does not resolve, so the image could not be pulled. Check the image's registry, or this Server's DNS`

The host is usually the registry in the image name, so check that part for typos. It can also be
the registry's sign-in service or a proxy the server pulls through. If the name is right, the
server's DNS can't resolve it.

## My server's disk is full

**Failed at full disk**, with `Server machine-3's disk is full: 48 MB free under /var/lib/containerd. Free space there, then deploy again`

The named server ran out of disk space during the deploy: while it downloaded an image, created a
container, or wrote Ployz's own records under `/var/lib/ployz`. A service whose deploy failed
before it stopped or replaced its old copies keeps running its current version on every server,
including the servers with room. A Stop first service can be left with its old copy stopped; once
there's room, deploy it again, as in [A stopped replica won't start](#a-stopped-replica-wont-start).
The cause line under it is the error that ran out of room. The deploy suggests
`ployz server show machine-3`, then a retry. `server show` reports free space under Docker's
root directory; when the named directory is on another disk, check that disk on the server, for
example with `df -h /var/lib/containerd`.

The directory is the one on the full disk. Docker keeps images under `/var/lib/containerd`,
everything else under `/var/lib/docker`, and Ployz keeps its records under `/var/lib/ployz`. These
can be on different disks.

- Free space on that server: remove files you don't need, or remove old images with
  `docker image prune`. Every hour Ployz removes images your deploys pulled or built once newer
  ones replace them. It keeps the three newest unused images of each repository and removes
  older ones unused for a week, or keeps only the newest when under a fifth of the disk is free.
  It never removes an image a container uses, or one only you pulled.
- Give the server a bigger disk if it fills up again. If you mount a data disk for Docker, mount
  one at `/var/lib/containerd` too. A data disk at `/var/lib/docker` alone doesn't hold images.
- Run the deploy again.

You can catch a filling disk before a deploy fails on it. `ployz status` adds the line
`machine-3 = Its disk is nearly full. Pulling an image onto it can fail until you free space.`, and
`ployz server ls` warns `Server machine-3's disk is nearly full. …`. Both flag a server with less
than 1 GB free under Docker's root directory, usually `/var/lib/docker`. They don't measure
`/var/lib/containerd` when it is on a different disk. In `ployz status --json` the row has reason
`disk_full` and the server in `machine`. It doesn't change status's exit code. Each server checks
its own disk every 30 seconds and tells the others only when it drops under 1 GB free, or climbs
back over 1.1 GB, so both commands read it without asking every server. `ployz server show` reads
the server's free space live. A server that is down keeps its last warning. A server that can't reach
Docker publishes nothing, and nothing says so. With a CI key or a Read only token, status asks
Cloud instead of your servers, and checks no disk.

## Deploy says a service has nothing to run

`api has nothing to run yet: add an image or connect a repository`

The service has no source, and its card shows **No source**. Ployz won't deploy the environment
until it has one. Open its **Settings → Source** and click **GitHub repository** or **Container
image**, or delete the service.

## My branch is now an environment of its own

Environments no longer have branches. When Ployz upgraded, it made each branch an environment
of its own, copied from its old parent: its settings show **Copied from production**. Nothing
deployed and no data was deleted. Each value it read from a service of its parent, like the
database's address, is now staged in it as a plain value. A value that needed one of the
parent's secrets is **Not set**: choose **Set value** on it, then deploy.

## A volume change didn't finish when my deploy failed

**Not reached** beside a volume change in **Details**, `Restore failed. Restore again.`, or
`the restore waits for the next Deploy.`

A failed deploy drops the volume change it failed on. Volume changes it never got to go back to
your staged changes, and **Details** marks them **Not reached**. Deploy again to run them. What
the dropped change leaves behind depends on how far it got:

- A move that failed before the handover leaves the volume on its old server, with all its data.
  Stage the move again when you're ready.
- A move that failed after the handover is not undone. The volume belongs to the new server, and
  your service stays down until the move finishes there. The move stays in your changes, so
  deploy again to finish it. See [A move failed partway](volumes.md#a-move-failed-partway).
- A restore that failed is taken back. Your services mount the old volume again, and the new
  volume goes away. If Ployz can't take it back when the deploy fails, your next deploy fails with
  `Restore failed. Restore again.` and takes it back then. Restore again once you fix the cause.
  Redeploying that deployment is refused.
- A deploy that shipped a restore it couldn't claim fails before it copies anything, with
  `the restore waits for the next Deploy.` The restore stays staged, so deploy again.

## Deploy asks me to confirm it deletes data

**Deletes data**, **Data loss** or **Next deploy deletes data**

This deploy would delete a volume's data: a volume you deleted, a database service, which takes
its volume with it, or a mirror or detached copy you removed. **Data loss** means it also uses a
mirror while the primary isn't answering, so changes after the mirror's last refresh are lost.

- If you meant it, type your `project/environment` and click **Deploy**.
- If you didn't, cancel, then open **Details** in the bottom bar, open the volume's or service's
  **⋮** menu and choose **Discard**.
- From **Save only**, confirming saves without deleting anything yet. The next deploy deletes the
  data, including one a push starts.

## A deploy says deleting a volume's data failed

`postgres-data: deleting its data failed: it is still in use on Server web-1`

You deleted a volume, and the deploy couldn't delete its data on a server, so the data is still
there. The end of the message says why:

- `Server web-1 did not answer` or `the Cluster could not be reached`. Wait until the server is
  back online on the **Servers** page.
- `it is still in use on Server web-1`. Something on that server still uses the volume. Stop what
  uses it.
- `Server web-1 refused`. See [Troubleshooting servers](servers.md).

Then deploy again to delete the data.

## My services show Can't reach servers

**Can't reach servers**

Ployz can't reach your servers, so it can't deploy to them or read their logs. See
[Troubleshooting servers](servers.md). Once a server answers again, click **Redeploy** on the
deployment that failed.

## My deploy says a server holds no Sealing Key

`this Machine holds no Sealing Key`, or `does not open with this Cluster's Sealing Key`

Your servers can't open a sealed value. Usually this happens after you lose every server and add
one again.

- The first message, and the server shows **Needs access**: another of your servers still has
  the key. Open the **Servers** page in Ployz Cloud. Ployz Cloud has that server give the key
  to this one within a few seconds. Then deploy again. If no other server has the key any more,
  give this one your recovery code with `ployz recover` instead.
- The first message, and the server's page says **Sealed values are locked**. Give it your recovery code with
  `ployz recover`, then deploy again. See
  [When sealed values are locked](../servers/recovery-code.md#when-sealed-values-are-locked).
  Without the code, [start fresh](../servers/recovery-code.md#start-fresh).
- The second message names a variable sealed with a key no server has any more. Delete the
  variable and add it again with its value, then deploy again.
