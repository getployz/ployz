---
title: Troubleshooting deployments
description: Fix failed builds, missing images, failed health checks, failed pre-deploy commands, crashing services and pushes that don't deploy.
---

Start on the deployment's page. Why it failed is under the header, in red, with the service's
name first. The page opens on the card that failed, with its servers and logs. See
[Deployments](../deploy/deployments.md).

## My deploy failed partway

**Failed**, with some services on the new version and others on the old one

Where a new replica didn't come up, the old ones keep serving. Ployz doesn't roll back. A service
that already switched keeps the new version, services that depend on the failed one stay as they
were, and services that don't depend on it may have switched already.

> [!WARNING]
> Ployz doesn't undo a pre-deploy command. If a migration ran and the deploy then failed, your
> database keeps the change while the old version of your app runs against it.

- Fix the cause with the entries below, and deploy again. A failed deploy in the CLI ends with
  `inspect:` and `retry:` commands. With no `retry:` line, deploying again without a change fails
  the same way: change what the message names first.
- To try the fix somewhere else first, [copy the environment](../environments/environments.md),
  like `ployz env new fix --from production`, and fix it there. Or go back to a version that
  worked in [History](../deploy/history-and-rollback.md).

## My build failed

`Build failed. web: …`

The deployment stopped before it changed anything, so your old version keeps running. Open the
service's build card on the deployment's page and read the end of its log: the failing step is
there. [Troubleshooting builds](builds.md) covers the common causes.

## Deploy says a service must build again from an earlier upload

`web must build again from an earlier upload than this Deployment's, and a Deployment builds from one upload. Deploy it on its own: ployz deploy web`

A deploy builds from one upload, and `web` was last uploaded on its own. Run the command it
gives, then deploy the rest.

## My image isn't found

**Failed at pull**, with `Image nginx:1.27-alpne not found, or its registry needs credentials`

The deploy stopped before any of its services changed. A registry answers the same way for a tag
that doesn't exist and for a private image you have no access to.

- Check the name and tag under **Settings → Source**, and that the tag is published.
- For a private image, add **Registry credentials**, or replace an expired token. See
  [Use a private image](../deploy/docker-image.md#use-a-private-image).
- To go back to the version before, run the CLI's `undo: ployz history undo N`.

**Failed at pull**, with `this Server won't pull the image with its registry login`, and why:

- `the registry credentials are for ghcr.io, and the image is on quay.io`: enter the new
  registry's credentials under **Settings → Source**.
- `Docker on this Server reaches … without TLS`: the registry is in the server's
  `insecure-registries`. Serve it over TLS.
- `Docker on this Server pulls Docker Hub images through a mirror`: remove `registry-mirrors` from
  the server's Docker settings, or use a public image.
- `write the image's registry in lowercase`: fix the image name, like `ghcr.io/acme/web`.

**Failed at pull**, with `Host registry.example.invalid does not resolve, so the image could not be pulled. Check the image's registry, or this Server's DNS`

Check the registry part of the image name for typos. If it's right, the server's DNS can't
resolve it.

## My new image didn't deploy

Pushing an image to your registry deploys nothing, and **Deploy** may keep the image a service
already runs while its tag, like `latest`, is unchanged. Give each release a new tag and set
**Container image** to it. See
[Ship a new version of your image](../deploy/docker-image.md#ship-a-new-version-of-your-image).

## My server's disk is full

**Failed at full disk**, with `Server machine-3's disk is full: 48 MB free under /var/lib/containerd. Free space there, then deploy again`

Services the deploy hadn't replaced yet keep running. A **Stop first** service can be left with
its old replica stopped until you deploy again. The path names the full disk: Docker keeps images
under `/var/lib/containerd`, everything else under `/var/lib/docker`, and Ployz keeps its records
under `/var/lib/ployz`.

1. Free space on that disk, as in
   [The server's disk is filling up](servers.md#the-servers-disk-is-filling-up).
2. If you mount a data disk for Docker, mount one at `/var/lib/containerd` too.
3. Deploy again.

`ployz status` warns before it happens:
`machine-3 = Its disk is nearly full. Pulling an image onto it can fail until you free space.`

## My new version never becomes healthy

`The Container failed its health check`, with a cause like
`did not become healthy within 30s; last check: HTTP 503` or
`running (health: unhealthy); last check exited 127: sh: pg_isready: not found`

A new replica didn't pass its **Healthcheck** in time. Ployz stopped it and kept the old version
serving. The cause ends with what the last check said.

- **Check the command.** Exit code 127 means the image doesn't have it. Run it in the image
  yourself, and use `127.0.0.1` to reach the service from inside. On an image with no shell, pick
  **Direct** in the menu before the command.
- **Listen on the checked port**: your domain's port, or `PORT` (`8080` unless you set it). Or set
  the healthcheck's **Port**.
- **Listen on `0.0.0.0`**, not `127.0.0.1`. See
  [This app didn't respond](app-not-reachable.md#this-app-didnt-respond).
- **Answer with a 2xx status, not a redirect** to `https://` or `/login`. See
  [Deploy without downtime](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy).
- **Give it time to boot.** Raise the healthcheck's **Timeout** under **Settings → Deploy**
  (300 seconds by default, up to 3600), or make your app start faster.

If its server stops answering, Ployz can't stop the new replica and names it as `left running`.
That replica never gets requests, and the next deploy removes it.

## My new version runs out of memory

`The Container ran out of memory under its 16 MiB memLimit`, with
`next: ployz set 'web.memLimit=32MiB' …`

A process in the new replica went over the service's **Memory limit**. Ployz stopped the replica
and kept the old version serving. The `next:` command doubles the limit; set the size your app
needs under **Settings → Scale**, or make it use less memory.

## My new limit didn't apply

A deploy that only changes the CPU limit or raises the Memory limit applies it to the running
replica in place. When that fails, the message says which case you're in:

- `web: Server edge did not apply the new limits. The Container keeps its previous limits.` The
  container was changed outside Ployz, for example with `docker update`, and the server won't
  lower its Memory limit. Change another setting of the service as well, such as a variable, so
  the deploy replaces the replica.
- `web: Server edge found the Container not running, so the new limits do not apply.` Run the
  `retry:` command; a stopped replica is replaced with the new limits.
- `web: Server edge could not confirm the new limits.` Run the `retry:` command; a replica that
  already has them passes.

## My app exits as soon as it starts

`Replica 3f9c1e2a7b04 on Server web-2 exited with code 1`, `… exited with code 1 and is
restarting`, `… is restarting` or `… stopped`

The new replica stopped after it started. If it stopped before its old replicas did, the old
version kept running. If after, the old replicas are gone and the stopped one stays for its logs.
The cause is the last line your app printed.

- Read the service's card on the deployment's page for the rest of what it printed.
- Check the service's **Variables** for one your app needs that's missing or wrong.
- Fix the **Start command**, or clear it to run the image's own command. If the image's
  `ENTRYPOINT` didn't expect your command as its arguments, pick **Replace entrypoint** in the
  menu before it.
- Code `137` usually means the replica went over its **Memory limit**. Raise or clear it under
  **Settings → Scale**.

## A service waits on another that never comes up

`Dependency … failed its health gate`

This service references another in its variables, or names it under **Start after**, and that
one didn't come up healthy, so Ployz didn't start this one. Fix the service the message names
first; its **Logs** say why. If the cause says a server `did not answer`, see
[When a server goes down](../services/scaling.md#when-a-server-goes-down).

## My pre-deploy command failed

`The setup or pre-deploy command failed` with `exited with code 1`, or `timed out`

None of the service's replicas were replaced, so the old version keeps running.

- Read the service's card on the deployment's page: the command's output is there.
- `This image has no shell. Run the command directly`: pick **Direct** in the menu before the
  command, or set it as a list in the CLI.
- `timed out`: it ran longer than its
  [Pre-deploy timeout](../reference/service-settings.md#pre-deploy-timeout), 5 minutes by default.
  Raise it, make the command faster, or run the slow part outside the deploy.
- To try the command in a running replica (CLI-only for now):

  ```sh
  ployz exec api npm run migrate
  ```

## A slow server

`booting 0/3 · waiting on web-2 · creating`

A slow server just takes longer. The deploy waits for it as long as it keeps making progress, and
the row names it and what it's doing.

A server that stops making progress fails the deploy with
`Server web-2 stopped making progress while creating`. Check that server as in
[Can't reach your servers right now](servers.md#cant-reach-your-servers-right-now).

## My deploy lost its connection to a server

`cause: connection to the daemon closed`, `cause: operation timed out` or
`cause: stream closed because of a broken pipe`

The server your CLI deploys through lost power, lost its network, or Ployz restarted on it, as it
does during an upgrade. After a restart the deploy reconnects for up to a minute and finishes if
it can. Otherwise it fails and exits 1: services it already switched run the new version, the
others keep their old replicas. Deploy again once the server is back:

```sh
ployz deploy
```

Do it right away when the service deploys **Stop first**, the default for a single replica with a
volume: its old replica may already be stopped, so it's down until the next deploy.

`The connection to Server web-1 dropped during pull image, so it may have happened anyway` means
the step may have worked. A replica created that way takes no traffic, and `ployz status` names it
as `1 copy no deploy brought into routing takes no traffic`. The next deploy removes it.

## A server was removed during my deploy

`Server web-2 was removed while the deploy ran`

Removing the server stopped the replicas the deploy was starting there, so the deploy failed.
Your app didn't crash. Deploy again to run the new version on the servers you kept:

```sh
ployz deploy
```

## My upload or log stream fails on a slow connection

`keep-alive timed out`

Your connection moves less than about 17 KB/s, so the CLI gives up as if the server had stopped
answering. It happens while a build uploads your code, or while a busy `ployz logs -f` waits on
you, such as when you scroll it in `less`. Run the command again from a faster connection, such as
a CI runner.

## A newer deploy is already serving

`error: web: A newer deploy is already serving my-app-production/web.`

A deploy that started after yours brought its version of `web` online first. Yours fails, exits 1
and removes the replicas it started, and the newer version keeps serving. Under **Stop first** it
also says `A newer deploy is already serving; the old Container will not serve again.`
`ployz deployment show` lists the service as `web: a newer deploy serves it`.

If you want your version, deploy again. Deploys are ordered by when they start, by the clock of the
computer that runs them, so set that clock right first.

## My deploy exited with code 3

`applied, 1 waiting`, `rmme: removed 2/3; web-2 didn't answer, the next full deploy removes its copy once it is back` or `Server machine-2: deployment observations are incomplete`

The deploy applied, but part of it didn't happen or couldn't be checked. The lines before the exit
say what:

- **A service is waiting**, as `db is waiting:` with what it waits on, such as a volume with no
  writer. See [Follow a deployment](../deploy/deployments.md#follow-a-deployment), fix the cause and
  deploy again.
- **An old replica was left running.** See
  [Old and new versions answer at once](#old-and-new-versions-answer-at-once).
- **A removal couldn't reach a server**, or `couldn't check web-2`. Once that server is back, your
  next `ployz deploy` of the whole environment removes its replica.
- **A server couldn't be checked**, as `deployment observations are incomplete` or
  `this Entry doesn't recognize its membership, so it wasn't asked`. A deploy of a service with a
  domain then also warns that hostname conflicts were not fully checked. Bring the server back,
  see [Troubleshooting servers](servers.md), then deploy again.

For every exit code, see [Deploy from CI](../cli/overview.md#deploy-from-ci).

## The CLI stopped following my deploy

`Stopped following Deployment #3; it keeps running in Ployz Cloud.`

Ployz Cloud stopped answering while the CLI followed the deployment, so it exits 1. Ctrl-C on a
Ployz Cloud deployment also stops only the following, and exits 130. Pick it up again with
`ployz deployment follow 3`.

`Deployment #3 was superseded by #4 (push bbe4f9e).` or
`Deployment #3 was replaced by #4 before it finished.` means a newer deployment took its place.
See it with `ployz deployment show 4`. For the rest, see
[Follow and inspect deployments](../cli/overview.md#follow-and-inspect-deployments).

## Old and new versions answer at once

`If web-2 restarts and confirms the new copies within a few minutes of starting, it takes its replaced copies out of traffic. Otherwise they keep answering beside the new copies. Either way they keep running, and a left worker still takes jobs, until the next deploy.`
or `my-app-production/web copy 3f9c1e2a7b04 left running on web-2 and may still get requests (web-2 did not answer). The next deploy cleans it up.`

The deployment's page says `The next full deploy cleans it up` instead.

A deploy couldn't reach web-2 to retire its old replicas: web-2 was cut off, powered off or had
Ployz stopped. Its proxy keeps sending requests to the replicas it knew, so visitors can get either
version, and an old worker keeps taking jobs.

1. Wait until every server shows online on the **Servers** page.
2. Deploy again. With nothing staged, click **Redeploy** on the newest deployment, or run
   `ployz deploy web`.

See [Old replicas left running](../deploy/deployments.md#old-replicas-left-running).

## Some requests get the wrong answer after a server lost power

`proxy on web-1 did not confirm`

After web-2 lost power, some requests get an old version, a redirect or a 404. A server that keeps
Ployz's state on tmpfs can lose its last changes in a power cut, and `ployz server ls` warns
`web-2 stores its state on tmpfs, so it can lose its last changes in a power cut.`

Restart each service that runs on web-2: open the service, click **⋮**, then **Restart**, or run
`ployz service restart web`. A **Redeploy** with nothing changed doesn't help. If some requests
still reach old replicas a minute later, restart again.

## My deployment stays Queued

- Another deployment of the environment is running. Yours runs after it; cancel that one from
  **Deployments** if it's stuck.
- It's building on GitHub Actions, and the run hasn't started or finished. The service's build
  card on the deployment's page shows where it is.
- The bottom bar shows **Add server**: see
  [The bottom bar shows Add server instead of Deploy](servers.md#the-bottom-bar-shows-add-server-instead-of-deploy).
- Nothing else is running: click **Deploy now** on the deployment's page.

## My push didn't deploy

- **Auto-deploy** is off under **Settings → Source**, or the push went to another Git branch.
  **Deploy** still builds the branch's newest commit.
- `Automatic deploys from this branch were revoked, so this push deploys nothing. Your next deploy signs a new rule.`
- **Watch paths** are set and the push changed none of those files.
- **Wait for CI** is on: the deployment reads **Waiting for CI** until the checks pass, or **CI
  failed**. If no checks ran, it waits for your next push. See
  [Wait for CI](../deploy/github.md#wait-for-ci).
- The repository is public and connected without the Ployz GitHub App. See
  [Deploy a public repository without the app](../deploy/github.md#deploy-a-public-repository-without-the-app).
- `This Organization has no servers yet, so nothing deployed. Add one, then deploy again.`
  [Add a server](../servers/add-a-server.md).

## Deploy says a service has nothing to run

`api has nothing to run yet: add an image or connect a repository`

The service has no source, and its card shows **No source**. Open its **Settings → Source** and
click **GitHub repository** or **Container image**, or delete the service.

## Deploy asks me to confirm it deletes data

**Deletes data**, **Data loss** or **Next deploy deletes data**

This deploy would delete a volume's data. If you meant it, type your `project/environment` and
click **Deploy**. If not, cancel and discard the change in **Details**. See
[Confirm a deploy that deletes data](../deploy/deployments.md#confirm-a-deploy-that-deletes-data).

## A deploy says deleting a volume's data failed

`postgres-data: deleting its data failed: it is still in use on Server web-1`

You deleted a volume, and the deploy couldn't delete its data on a server, so the data is still
there. The end of the message says why:

- `Server web-1 did not answer` or `the Cluster could not be reached`: wait until the server is
  online on the **Servers** page.
- `it is still in use on Server web-1`: stop what uses the volume on that server.
- `Server web-1 refused`: see [Troubleshooting servers](servers.md).

Then deploy again to delete the data.

## My deploy says a server holds no Sealing Key

`this Machine holds no Sealing Key`, or `does not open with this Cluster's Sealing Key`

Your servers can't open a sealed value, usually after you lost every server and added one again.

- The first message, and the server shows **Needs access**: open the **Servers** page in Ployz
  Cloud, and another server gives it the key within a few seconds. Then deploy again.
- The first message, and the server's page says **Sealed values are locked**, or no other server
  has the key: give it your recovery code with `ployz recover`, then deploy again. See
  [When sealed values are locked](../servers/recovery-code.md#when-sealed-values-are-locked).
- The second message names a variable sealed with a key no server has any more. Delete the
  variable, add it again with its value, then deploy.

## My running service fails its healthcheck

A replica passed its **Healthcheck** once and fails it now. It keeps getting traffic, so the
service stays **Online**, with an amber **⚠** on its card.

- Read the service's **Logs** for what changed: a dependency down, a full disk, a slow request.
- If the check is wrong, fix it under **Settings → Deploy** and click **Deploy**.

## My service shows Crashed or Stopped

None of the service's replicas is running. **Crashed** means one exited with an error or keeps
restarting. **Stopped** means they all exited cleanly, or you stopped them. During a first deploy,
**Crashed** can show for a few seconds; if the deployment ends **Deployed**, there's nothing to fix.

- Read the last lines in the service's **Logs**. If they end with no error, it may have run out
  of memory: raise **Memory limit**.
- A start command that finishes, instead of running a server, restarts over and over or stops.
  Set **Start command** to the command that runs your app.
- If something outside your app stopped it, like a database that was down, open the service,
  click **⋮**, then **Restart**. `ployz ps` names the command that brings it back.

## My service shows Not seen running

Part of your servers' report hasn't arrived yet, and none of the replicas in the part that did is
running. Wait a few seconds for the rest.

## My service shows Server offline

Every replica of the service is on a server that's **Offline**. See
[A server shows Offline](servers.md#a-server-shows-offline) and
[When a server goes down](../services/scaling.md#when-a-server-goes-down).

## My services show Can't reach servers

Ployz can't reach your servers, so it can't deploy to them or read their logs. See
[Troubleshooting servers](servers.md). Once a server answers again, click **Redeploy** on the
deployment that failed.

## Status says a service serves fewer copies than it should

`api   Serving 0 of 2 copies. web-1 exited with code 1, web-2 restarting.`

Fewer of the service's replicas serve than its last deploy started. Status names each one with
its state:

- **Restarting, exited or unhealthy.** The replica crashes or fails its health check. Read why,
  then fix the app and deploy again:

  ```sh
  ployz logs api
  ```

  `restarted 6 times, up 3 s` counts as not serving until it stays up for 10 seconds.
  `exited with code 0` means your app stopped without an error, as a start command that finishes
  does. `running, starting` clears once the replica passes its check.
- **The storage pool on web-2 is missing.** Reconnect the server's disk; the replica starts again
  once it's back. See
  [A deploy says a server's storage pool is missing](volumes.md#a-deploy-says-a-servers-storage-pool-is-missing).
- **Draining.** Too few replicas are in routing. With nothing staged, `ployz deploy api` starts
  the ones it's short.

## Status says a deploy is replacing a service

``web = A deploy is replacing it on web-2, or stopped partway there. If no deploy is running, run `ployz service start web` to bring the old version back.``

A **Stop first** or **Rolling** deploy stopped the old replica to start its new one. If no deploy
is running, bring the old version back, then fix what stopped the deploy and deploy again:

```sh
ployz service start web
```

See [When a deploy stops partway](../deploy/zero-downtime.md#when-a-deploy-stops-partway).

## Status says a service runs no copies

`api = No copies running. For a global Service, no Server matches its placement.`

The service has no replica on any of your servers, for example after `ployz server rm` removed
the only server it ran on. Deploy it to start replicas on the servers you have:

```sh
ployz deploy api
```

For a global service, change its placement or a server's labels first. If you removed the service
from your config, run plain `ployz deploy` to finish removing it.

## A server hasn't picked up the new version

`web = web-2 has not picked up the new copies. Check its network.`

Web-2 is up, but its proxy still routes `web`'s old copies, so visitors who reach web-2 can get the
old version.

- **Check web-2's network.** Your servers need UDP port 51820 open between them. See
  [Troubleshooting servers](servers.md).
- **Wait for it to catch up.** Usually under a minute after a server rejoins. Run status again
  before you act.

## A server routes a replica at an old address

`web = web-3 routes a copy to 10.210.2.2, which its owner does not report. Check its network.`

Web-3's proxy still sends traffic to an address the replica no longer has, so visitors who reach
web-3 can fail to reach `web`. Right after a deploy or a move it can show briefly; run status again
before you act. If it stays, check web-3's network as above.

`web-3 has not confirmed what its proxy serves` usually clears within 2 seconds of a restart or
upgrade. If it stays, check that web-3's disk has free space and that its proxy is running. See
[Troubleshooting servers](servers.md).

## A started or restarted replica gets no requests

`Container … is out of rotation and cannot start again. Deploy the Service again.`,
`Container … is left Pending and not routed: no Deploy brought it In. Deploy the Service again to route it.`
or `Container … is left Held and not routed: copy … of app/web is In at gen …, newer than this copy's gen …`

`ployz service start` and `ployz service restart` bring back only replicas that were serving. A
replica a deploy retired, one a failed deploy left before it ever served, or one a newer replica
replaced stays out of routing, so two versions never answer at once. The command exits 3. Deploy
the service:

```sh
ployz deploy web
```
