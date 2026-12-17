---
title: Deployments
description: Stage changes, deploy them, follow each deployment, and confirm a deploy that deletes data.
---

Nothing you change in the dashboard reaches your servers until you deploy it. Your edits pile up
as staged changes, like a draft, and **Deploy** makes your servers match. Each deploy becomes a
deployment, with its own page and logs.

## Stage changes

Settings save as you change them. Config files save when you click **Save**. Your services keep
running as they were. A staged field
turns pink until you deploy it (hover it to see what's running now), and the bottom bar counts
your changes, like **3 changes**.

![The bottom bar with one change to deploy](../images/bottom-bar-changes.png)

Deleting a service, volume, variable or domain is staged too; discard it and it comes back.

A few settings apply the moment you change them instead, and Discard doesn't undo them:
**Auto-deploy**, **Wait for CI**, **Watch paths**, **Preferred Builder** and a new secret for a
private image.

## Deploy your changes

1. In the bottom bar, click **Details** to review each change. Add a
   **Message (optional)** if you like.
2. Click **Deploy changes**. **Deploy** in the bottom bar deploys without opening Details; when
   your changes hold something risky, the bar lists just those lines first, with **Confirm**.

![Details: a message box, each staged change, and Discard all, Save only and Deploy changes](../images/review-changes.png)

The bottom bar shows the deploy's progress, and **Logs** opens its page. A deploy covers the whole environment, not only what you
changed: every GitHub service moves to the newest commit on its Git branch, and if you've added
or lost a server, replicas spread over the servers you have now (if a service's volume was on a
lost server, see [When a server goes down](../services/scaling.md#when-a-server-goes-down)).
Everything else keeps running as it is. Deploying only some services, such as with
`ployz deploy web`, also deploys the services they reference, with their saved changes, and the
deployment's page lists them. Each runs the image you approve for it, as a service you name
does, so if `web` reads `api` and `api`'s tag has moved, `api` runs the new image. A secret that is **Not set** never stops a deploy: the
deploy skips it, and any variable that references it, and warns. A
[broken reference](../services/variables.md#reference-another-services-variable), to a service or
variable that isn't there, doesn't either: the deploy leaves that variable out the same way, or
leaves the reference empty in a config file, along with any reference that reads it, and the
deployment's page and `ployz deploy` name each one.

A deploy of the whole environment, from **Deploy** or plain `ployz deploy`, removes every service
running in the environment that the environment doesn't hold: the ones you removed, such as with
`ployz service rm`, and any other, such as one started by another tool. A deploy a Git push starts
does the same when it ships every service. `ployz deploy` and `ployz deployment show` name each
service it removes, such as `db: removed 1/1 (not in this environment)`, and `ployz deploy --plan`
warns that it will. Their volumes and data stay. A deploy that can't check a server that should
answer skips pruning, still deploys, and says `Prune skipped: not every Server answered`. It doesn't
wait for a slow server either: one that hasn't answered by the time the deploy is planned skips the
prune the same way. A server Ployz already knows is down doesn't stop the prune: the replicas on the other servers are removed,
as below.

Before Ployz Cloud queues a whole-environment deploy that prunes, it asks your servers what runs
there, and the deploy removes only the services it saw then. If the deploy finds another one to
remove when it runs, it removes none of them and says `Prune skipped: this deploy found services to
remove that its review didn't cover`; deploy again to review them. A prune that removes a service
is destructive, like `ployz service rm`:

- Where destructive actions ask first, and for an agent's deploy that asks a person, what you
  review before you say yes lists each service the prune removes, such as **Removes service extra2**.
- A [CI key](../account/permissions.md#give-ci-one-job) can't remove one. Its deploy is refused with
  `You can't destroy anything here, and this deploy removes extra2, running in this environment but not part of it. Deploy with --no-prune to keep them.`
  When nothing else runs, it deploys as usual.
- When Cloud can't ask every server that should answer, a CI key's deploy is refused the same
  way. Any other deploy asks first where destructive actions do, and what it shows says it also
  removes any other service running in the environment. A server Ployz already knows is down isn't
  asked. When a server didn't answer because large packets to it are dropped, the refusal and the
  review say so, such as
  `Couldn't check every server: large packets to web-3 are dropped on the mesh path`. See
  [Large packets to a server are dropped](../troubleshooting/servers.md#large-packets-to-a-server-are-dropped).
- A redeploy of a deploy that pruned prunes again, and asks or is refused the same way, by what runs
  now. `ployz deployment redeploy` takes no `--no-prune`, so a CI key's refused redeploy says
  `Redeploy #16 once every server answers, or have an owner or admin redeploy it.`, or, when it
  names a service it removes, `Have an owner or admin redeploy #16.`

When Ployz Cloud asked your servers before queueing, a service started after the deploy was queued
isn't removed: the deploy skips pruning and says so. Otherwise it is removed without being listed.

Removing a service while a server that may run one of its replicas is down, or can't be checked,
still removes the replicas on the servers that answer. The service reads removed and names that
server, such as
`rmme: removed 2/3; web-2 didn't answer, the next full deploy removes its copy once it is back`,
and the deploy exits 3. When Ployz found no replica on the servers it could check, the service
reads `rmme: removed 0/0; couldn't check web-2, the next full deploy removes any copy there`.
Either way the service is removed from the environment. A replica on web-2 may serve again once
that server is back, until your next deploy of the whole environment removes it.

To keep those other services, pick **Deploy, keep other services** in the bottom bar's **⋮** menu,
or run `ployz deploy --no-prune`. It still removes the services you
removed, and names each one it keeps, such as `postgres: running, not in this environment; kept.`

Deploying only some services never removes another: after `ployz service rm big`,
`ployz deploy big` fails with `Service big is staged for removal; a full Deploy removes it`, and
plain `ployz deploy` removes it.

**Save only** in **Details**, in the bottom bar's **⋮** menu, or on **Deploy** while you hold Alt,
records your changes and optional message without deploying them. Ployz shows **Saved, not
deployed**. Your
next deploy takes them along, including one started by a push to GitHub; unsaved changes stay
behind. Saving again with no changes creates no new version. The CLI calls this
`ployz deploy --skip-deploy`, and accepts `--message`.

To undo, open a change's **⋮** menu and choose **Discard**, or open **⋮** in the bottom bar and
choose **Discard all changes**.
**Discard all changes** returns everything to your latest saved version, including a staged
rollback. Discarding a service or volume you never deployed deletes it. Discard does not save a
version. When part of your latest saved version is not deployed, for example because its deploy failed,
the bottom bar shows **Save #4 not deployed** with **Deploy** instead of a change count. A deploy
saves your changes before it starts, so one that ran nothing, for example because it was refused
while a server didn't answer, still leaves them saved. The bar then says **Save #4 · its deploy ran
nothing**, and `ployz diff` says `Saved as version #4. Its deploy ran nothing, so none of these
changes reached a server.` After you discard such changes, `ployz diff` and `ployz discard` name the
save as one whose deploy ran nothing beside each change they could bring back. While a
deploy of it is queued or running, for example `ployz deploy web` deploying web and the services
it references, the bar shows that deploy's status instead, **Queued**, **Preparing** or **Deploying · Save #4**, with **Deploy
next** for the rest. A deploy still waiting for CI isn't queued yet, so the bar keeps **Save #4 not
deployed**, or **Save #4 · its deploy ran nothing** after one that ran nothing. Neither its **⋮** menu nor Details offers **Discard all** then, since nothing is left to
discard.
A new service's change starts with what it runs, its image or its repository and branch, such as
`web.image: null → "nginx:1"`. Those rows have no Discard of their own: discard the service.
`ployz discard web.image` says so and names the command, `ployz discard web`.
If you discard saved changes back to what is deployed, Details still shows the draft reversal.
Saving records that reversal; Discard on its row returns it to the latest saved value.
In the CLI, `ployz discard` with no path drops every staged change in the environment, including
changes someone else staged from the dashboard or an agent, and lists each one it dropped. Pass a
path, such as `ployz discard web.env.KEY`, to drop only that change. It also names each saved change
it took out and the command that brings it back, such as `ployz discard web`. `ployz diff` lists
those rows and `ployz status` counts them. Plain `ployz discard` returns each service to what is
deployed, or, for a service a queued or running deploy is changing, to the value that deploy is
bringing in. `ployz discard --target review` matches the dashboard's **Discard all changes** and
goes back to your latest saved version.

The dashboard's **Deploy** needs a staged change. To ship the same commit and settings again,
click **Redeploy** on the newest deployment; see
[History and rollback](history-and-rollback.md#redeploy-or-cancel-a-deployment). To move GitHub
services to their branch's latest commit with nothing staged, use the CLI:

```sh
ployz deploy
```

## Deploy from an approved device

A server runs a service that reaches your data only from a spec an
[approved device](../servers/manage-servers.md#what-needs-an-approved-device) or
[your passkey](#deploy-from-the-dashboard) signed, or under an
[automatic deploy rule](github.md#approve-a-rule-for-deploys-on-push). A service reaches data
when it opens a sealed value, mounts a volume, pulls its image with a login, or asks for more of
its server than a plain container gets: a host port, a host path, added privileges or devices.
Run `ployz deploy` on that device. It works out what each service will run, prints what changes
for each service, and asks before it signs with your device key:

```text
! web     acme.com  Ployz login  on → off
! web     Variables  sealed ~SENTRY_DSN  ~LOG_LEVEL
! worker  Host access  adds NET_ADMIN  host port 9000
  web     Image  nginx:1.27-alpine → nginx:1.29-alpine  65645c7
  worker  Image  ghcr.io/acme/worker:2  9f2c1e0
          New service
Add --show-signed to see every detail and the exact text your key signs.
Deploy web, worker to shop-production? [y/N]
```

Each service lists one line per change since the version you last approved, or each of its
settings with `New service` when there is none. Lines that can lose data or open up access come
first, marked `!`: a volume whose data needs your yes, a domain's Ployz login turned off or held to
fewer paths, open paths added, a domain added or routed elsewhere, a sealed variable changed or
replaced, and anything new the service asks of its server. Variables and the pre-deploy hook's
variables show by name, `+` added, `~` changed, `-` removed, never their values. Configs show by
file name with where each is mounted, volumes with their path and whether they're read-only, ports as `hostname:public → container/protocol`,
and an image with the start of its digest. When no version you approved checks out against your
servers' keys, the service lists every setting, as a new one does, and ends with `First signed version`.

`--show-signed` adds its image, variables, storage, placement, start command and health check in
words. A sealed value shows by the name it was sealed as and the service it comes from, never its
value. Since the approval shows a sealed value's name and not its contents, Ployz Cloud could
replace a sealed value before a deploy you approve. `Host` lists anything the service asks of the
server: privileged mode, devices and GPUs, added capabilities, PID mode, sysctls, host ports, bind
mounts, Docker volumes it names itself or gives a driver or options beyond a plain or tmpfs volume,
the ingress network, and the pre-deploy hook when it runs privileged or the service reaches the
host anyway. A plain hook on a contained service shows only as `Pre-deploy command`. Labels Ployz
Cloud sets for itself and the default stop timeout don't show.

`--show-signed` also prints the exact text your key signs: every setting the signature covers that
isn't Ployz's default, by its name in the spec. An image named by digest shows its whole digest,
and a tag your CLI resolved itself shows the tag and the start of its digest. A setting added to
Ployz later shows there too. The dashboard shows the same lines, its risky ones first and the rest
under **Show** on each service.
The question names the namespace the signature is for. A deploy for a
[copy](../environments/environments.md) names the copy's own namespace, so if it names
another environment's, answer no.

In the exact text, a volume Ployz manages shows as one line for each place a service mounts it, saying whether it's a
managed or a Docker volume and whose data it holds, with its subpath, labels and the rest of what
the mount signs:

```text
  mounts managed volume uploads at /app/uploads, read-write: a new volume
  mounts managed volume previews at /srv/previews, read-write: data made as previews, 3 Nov 14:02 UTC, 16 days ago (Ployz Cloud calls it thumbs)
  mounts Docker volume shop-production_vol-db at /var/lib/postgresql/data, subpath pgdata, read-write: data from before this version of Ployz recorded where data began (Ployz Cloud calls it db)
```

The deploy that first mounts a volume shows it as a new volume, and every later deploy names that
data: the name it had then and when it began, with its name now in brackets when it changed. A
volume from before this version is named as your servers name it, with Ployz Cloud's name in
brackets.
Renaming a service or a volume keeps the data. A
[copy](../environments/environments.md) makes each of its volumes new on its first deploy.

Before it signs, `ployz deploy` checks each mount against two things: the last version of the
service you approved, checked against your servers' keys, and what your servers run now. When
both agree and nothing else about the mount changed, the mounts fold into one line:

```text
  2 volumes keep the data you approved (signed 3 Nov 14:02 UTC)
```

Anything else prints in full and needs your yes, before the usual question:

```text
Needs your yes:
  files: mounts managed volume thumbs at /srv/files, read-write: different data than the version you approved: was previews, 3 Nov 14:02 UTC, now thumbs, 9 Oct 08:15 UTC
Use the data marked above? [y/N]
```

That covers data that differs from your approved version, data your approved version mounted but
your servers no longer run, a move to another driver, the first time a service mounts data that
already exists, and a new volume that takes a path where other data was. The line says which
service uses the data now, or that no server lists a container using it. A server that doesn't
answer is named, since it may hold other data. Try again when it answers, or remove it with
`ployz server rm`. Answer no and nothing is signed. When Ployz can't ask, the deploy stops before
it signs and says why: no terminal, `CI` set, or a coding agent running it.

A volume from before this version passes only when the version you approved mounts it, or a
server lists a container that uses it. Otherwise the deploy stops and names the service and
volume. If a server didn't answer, try again when it does, or remove it with `ployz server rm`. If
the service's old container is gone, start it once from its last deploy, or restore the data into
a new volume.

`ployz deploy` reads your servers' keys and containers the way it reaches them: through Ployz
Cloud, as the approval page does, or over `--connect`, a context, or the local daemon. When it
can't reach them, it warns, every mount prints in full and asks, and a volume from before this
version is refused. See [Volumes from before 0.4](#volumes-from-before-04).

The signature doesn't cover where a service runs, how many replicas it runs, its
[count for each region](../services/regions.md#run-a-service-in-more-than-one-region), the order a
deploy replaces them in, its pull policy, its CPU and memory limits or the largest size of a
managed volume. None of them show here, and Ployz Cloud could change them on a deploy you approve.
That can stop or slow a service but can't reach more of your data. A service that mounts a volume
other than a tmpfs, whether a bind mount, an external volume or a volume Ployz manages, or that
asks anything of the host (privileged mode, devices, added capabilities, PID mode, sysctls, host
ports, the ingress or tunnel network, a privileged hook), keeps the servers it may run on in the
signature: its placement and the names of its regions. Two servers can hold a volume of the same
name with different contents, and a host-level setting acts on whichever server runs it. Only the
replica count inside each region stays open. A volume the service declares but never mounts
doesn't count.
Only a `node.id` constraint pins a service to one server. A region name limits where the service
runs only as far as the servers' labels are honest, and Ployz Cloud can relabel a server, the same
way it can mislabel one today.
Ployz Cloud relays the plan, so read these lines before you answer: a setting you didn't make
shows here even if Cloud put it there. A control character in a value prints as its escape,
such as `\u{1b}`, so a value can't redraw the lines around it. Answer no and nothing is signed
or deployed, and the command exits with 130. Without a terminal, `ployz deploy` refuses before it
signs, unless you add `--yes`: see [Deploy without a terminal](#deploy-without-a-terminal).

Each server checks every container it creates against what you signed: the image, command,
variables and sealed values, mounts, config files, ports, privileges, restart policy and hook. Ployz Cloud
carries the signature but can't change what it covers. A server logs each one, such as
`web admitted by signed version from [Device(3x4sgmns4e)] digest=cb8d3c6ef656`.

A server keeps no list of the versions it ran. Each new container it creates, on any server,
needs the signature with it, which Ployz Cloud sends as described below. A version stops
counting when you remove every device that signed it.

A server refuses a version signed more than 10 minutes ahead of its own clock. If a deploy says
so, check the clock on the device that signed it and on the server, for example with
`timedatectl`, then deploy again.

Ployz Cloud keeps every version you sign, and each deployment records the image each signed
service ran. **Roll back** or **Redeploy** runs the images that deployment ran and sends their
signatures, so every server runs them, even one that never ran that version, and even after
the tag moved. A service that deployment ran with no signature has none to send, so your
servers refuse it. A deploy that changes only how many
copies run, where they run or their CPU and memory limits runs the image the service last
ran, with its signature, as long as your settings still name the same tag. Change anything else, such as a variable, and it runs the image your
settings name now. Ployz Cloud can replay a version you signed, but it can't sign one.

A deployment made before Ployz Cloud kept signed versions has no signature of its own. Which
images a rollback or redeploy of it runs depends on how it was deployed:

- **Signed on a device with an older `ployz`.** Ployz Cloud kept the image that deploy pinned
  each service to, so a rollback runs those images even after the tag moved. This holds for
  every deployment an older `ployz` signed, however recent.
- **Not signed by a device.** Nothing recorded the images it ran. Each service runs the image
  your settings named then: an image written by digest runs that digest, and a tag runs the
  image it points to now.

Either way, Ployz Cloud sends a signature for a service only when an approved device or your
passkey has since signed that exact version: the same image and settings, in the same
environment. A server refuses the rest of its services that reach data. Deploy them from the
dashboard or run `ployz deploy` on an approved device to sign them.

A `ployz` from before signed versions sends a kind of signature Ployz Cloud no longer keeps.
Ployz Cloud refuses its deploy before anything is queued and names the update to run:

```text
This ployz signs deploys in an older form this Config Store no longer takes, so nothing was deployed. Update ployz, then deploy again.
next: curl -fsSL https://ployz.sh | sh
```

A server also keeps which devices approved each container it made, and checks they're still
approved before it creates the container and each time the dashboard starts it again. Once
you remove all of them, that container won't start from the dashboard. It keeps running if
it's running. Deploy it again to sign it with a device you kept.

Every image a device signs runs by digest, since a tag names whatever the registry holds under it now. For
a tag on a public registry, `ployz deploy` reads the digest from the registry itself and
signs it, so `web` above keeps `nginx:1.29-alpine` in your settings and runs that exact
image. The next `ployz deploy` reads the tag again, so a tag pushed again runs its new image
only after you deploy. **Deploy** in the dashboard may not read it again; see
[Ship a new version of your image](docker-image.md#ship-a-new-version-of-your-image). The digest
is the one the registry serves for the tag, a multi-arch index when the image has one. If you
write a digest yourself for servers that mix x86 and ARM, write the index digest, not one
platform's.

A private image can't be read without credentials, so write its digest. `ployz deploy` stops
before anything is queued:

```text
ghcr.io wants credentials to read web's image, so ployz can't pin it. Write its digest.
next: ployz set 'web.image=ghcr.io/acme/web@sha256:…'
```

If the registry doesn't answer within 10 seconds, `ployz deploy` stops and names it.

A narrowed deploy, such as `ployz deploy web`, checks only the services it ships. A service
that builds from source builds under its
[automatic deploy rule](github.md#approve-a-rule-for-deploys-on-push), which `ployz deploy` signs
with the deploy when it needs to. When no rule covers it, your device signs the latest commit of
its branch instead, and your servers build that commit themselves. After you revoked the rule,
`ployz deploy` shows it and your yes signs it again with the deploy. It also stops when it can't
read the rule, saying so. A Git push that builds from source with no rule, or under one you
revoked, fails at its build. Your servers refuse it with
`This server runs only builds an approved device starts.`

If `ployz deploy` can't reach your servers before it signs, it warns and deploys
without signing, and the servers refuse it.

### Deploy without a terminal

A script on your approved device has no terminal to ask in. Add `--yes` and it signs without
asking:

```sh
ployz deploy --yes
```

`--yes` is your yes to everything the deploy ships: every staged change, in any service, volume
or config, as Ployz Cloud planned it. It prints the same lines it would ask about, then signs
with your device key. Nobody reads those lines
first, so deploy at a terminal when you want to check what Ployz Cloud planned.

`--image web=ghcr.io/acme/web:1.5` saves that image to `web`'s settings before the deploy signs.
`--forget-older` works with `--yes` too.

Without `--yes`, a deploy with no terminal signs nothing, exits 4 and names the command to run
again with `--yes`, and the one with `--approve link`, which prints a link for a person to approve
with their passkey. Under a coding agent it names only the link, and with `--forget-older` only
`--yes`, since a link can't forget. See
[Wait for a person's yes](../cli/overview.md#wait-for-a-persons-yes).

### Deploy from CI with a key

A CI key ships a new image, variables and start command of a version a person approved, without
a device. Make one from your approved device with `ployz key add --ci --env ENV`; see
[Add a CI or agent key](../servers/manage-servers.md#add-a-ci-or-agent-key). It prints
`PLOYZ_KEY=...` once. Store that value as a secret in your CI, and deploy with `--image`. The key
also acts in Ployz Cloud, so CI needs no other secret:

```yaml
# GitHub Actions
- run: ployz deploy web --image web=ghcr.io/acme/web:${{ github.sha }} --var web.APP_VERSION=${{ github.sha }}
  env:
    PLOYZ_KEY: ${{ secrets.PLOYZ_KEY }}
```

With `PLOYZ_KEY` set, `ployz deploy` signs with the key instead of a device. It signs a new
version only of each service that these flags name, changing only what they say:

- `--image SERVICE=IMAGE` runs a new image.
- `--var SERVICE.NAME=VALUE` sets a variable, as plain text. Repeat it for more.
- `--start-command SERVICE=COMMAND` sets the start command.

A service that runs its image by a tag needs `--image` in the same deploy, so the key never ships
an older image of that tag.

Each deploy starts again from the last version a person approved, so name every variable and start
command the key changed since then, as a CI job that runs the same command each time does. One you
leave out stops the deploy and names what differs.

Each starts from the last version a person approved of the service, saves what it changes to the
service's settings and prints the lines it signs. Anything else changed in a service you name,
such as another variable, a volume, a domain or a port, stops the deploy and names what changed.
Every other service the deploy ships keeps the versions it already runs under, so when any other
change waits to deploy, in any service, volume or config, the deploy stops before it signs:

```text
error: api has a staged change at api.healthcheck. CI and agent keys ship only what --image, --var and --start-command name, so deploy it from a Device or discard it first. Nothing signed or deployed.
next: ployz discard api.healthcheck --project shop --env production
```

The deploy exits 1 and asks nobody to approve it, since an approval would ship that change too.
Deploy the change from a device, or discard it with the command `next:` names. Discarding drops
the change for everyone in the environment. `--forget-older` always needs a device.

If you set an image, variable or start command with `ployz set`, deploy it with the matching flag
in the same command: a deploy that ships a saved change no flag names stops before it signs. A
service built from source, by an automatic deploy rule, or deployed before Ployz signed deploys has
no approved version to start from. Switch it to an image and deploy it once on a device first.

A deploy that stops while it signs or uploads, such as one that says `Nothing signed or
deployed.`, sets back each setting it saved over another. It warns instead when it can't: for
a service that had no image, since the new image replaced its source, for a secret it replaced, or
when setting it back fails. If someone else edits the environment just as the deploy stages its
changes, the deploy stops with nothing staged and asks you to run it again. `ployz diff` then shows
what is staged. Once the deploy is sent to be queued, what you named stays in the service's
settings even if the deploy is refused or fails, and the next deploy ships it.

A server runs a CI key's version only when it builds on one a person approved, changes nothing
of it but the image, variables and start command, and stays within the environments, services and volumes the key was given, so a leaked CI key can't start a
service no person approved. Every server needs the current version of Ployz for this, and
`ployz deploy` names any older one so you can upgrade it. Removing the device that approved a
version stops CI deploys built on it, and stops scaling and moving the services that run it, until
a person deploys on a device again.

### Deploy with no key

A deploy from a computer with no device key or `PLOYZ_KEY` doesn't queue unsigned. When your passkey can sign every service it leaves unsigned,
`ployz deploy` prints a link to an approval page, and so does a coding agent's
deploy. Open it, check what it destroys and what changes, and tap once. The
deploy then starts as whoever asked. See [Deploy without a key](../cli/overview.md#deploy-without-a-key)
for how the CLI waits.

When a service builds from GitHub and no [automatic deploy rule](github.md#approve-a-rule-for-deploys-on-push)
approves it as it stands, the page shows the rule too, and the same tap signs it. The deploy then
builds that service, and later pushes to its branch deploy with no prompt. A deploy with only such
services to sign still gets a link.

Otherwise it's refused with what to do, and no link opens. A private tag needs its image written
by digest. When Ployz
Cloud can't reach every server, the deploy queues as before and each server checks it. A coding
agent's deploy that still has services to sign is refused instead.

### Upgrade servers before you sign

> [!IMPORTANT]
> The private 1.0 preview requires a fresh installation. Every service needs a signed
> deployment from the start. The upgrade instructions for unsigned services and old
> volumes below apply only to 0.x installations.

A server on Ployz 0.3 checks no signature, and a server on 0.4.0-beta.2 or earlier reads only
the older kind, so each refuses every version a newer `ployz` signs, and every rollback or
redeploy Ployz Cloud sends it. Upgrade each such server first, then update `ployz` on your
devices. Before it signs, `ployz deploy` asks every server whether it checks signed versions,
which a server advertises as `ployz.container.signed-version.v1`. When one doesn't, the deploy
signs nothing and names the server to upgrade:

```text
error: Upgrade web-1 first: it runs an older ployz that can't check this device's signature, so it would refuse this deploy. Nothing signed or deployed.
next: ployz server upgrade beta web-1
```

When a server doesn't say whether it checks signed versions and doesn't answer, because it's
stopped, cut off or still joining, the deploy names it and goes on to your other servers. Each
server checks the signature itself, so a copy placed on one that can't check fails there and
nothing else:

```text
! web-2 didn't answer, so this device couldn't confirm it can check its signature. A copy placed on it may fail there.
```

When no server answers at all, the deploy signs nothing and says so:

```text
error: Couldn't reach your servers, so this device can't sign the deploy. Nothing deployed.
inspect: ployz status
```

A deploy also confirms its routes by asking each server's web proxy what it sends requests to,
with one read per server that covers every service it waits on. A server advertises that read
as `ployz.serving.routes.live.v1`. A server that runs an older `ployz` refuses it, so the deploy
or `ployz server drain` can't confirm a route through that server and stops there, naming its
refusal. Upgrade every server together, then deploy again.

### After a server upgrade, deploy each unsigned service once

Containers already running keep starting, stopping and restarting after the upgrade. The next
deploy of a service that ran unsigned asks for a signature, even one that only scales it down.
Deploy each such service once: **Deploy** in the dashboard signs it, and so does `ployz deploy`.

A container from a release that kept no record of who approved it starts again only over its own
server's SSH, or when the deploy that stopped it brings it back. Any other start says
`This container was made before this server's upgrade ...`. Start it with
`ployz service start <service> --connect ssh://root@<that server>`.

Upgrading from 0.4.0-beta.2 or earlier, upgrade every server first, then deploy each environment
once with your passkey or `ployz deploy`. That deploy restarts each service once, including ones
that hold a volume. Until then, names from before the upgrade aren't
[kept signed](../services/private-networking.md#good-to-know).

### Volumes from before 0.4

A volume made before your servers ran 0.4 needs one deploy over SSH. In each environment with
one of those volumes, use a terminal. For a single server, run

```sh
ployz deploy --connect ssh://root@<server>
```

It asks `Use the data marked above?` for each of those volumes, then `Approve …?`. Answer `y` to
both. It asks `Approve …?` only on an approved device. If your computer isn't one, approve it first
with `ployz device approve --this-device --connect ssh://root@<server>` on each server.
For several servers, run the deploy with a [context](../cli/overview.md) that lists all their
connections. A single `--connect` reaches only that host. The signed deploy records where each
volume's data began, on the server whose containers use it, so afterwards they work like any volume made on 0.4:

- Deploys from CI with a key, **Deploy** in the dashboard and `ployz deploy` all work through
  Ployz Cloud.
- You can use `ployz service move` and `ployz volume mirror`. Only 0.x offers
  `ployz volume failover`. In the private 1.0 preview, [moving a writer](../services/move-a-volume.md)
  requires the current writer to hand over the volume.

A Mirror made before that deploy keeps the old data and never becomes ready to take over. Once the
deploy is done, remove it with `ployz volume mirror rm <volume> --on <server>` and mirror the
volume again.

The deploy records it only when every server answers and the containers using a volume run on
one server. Otherwise the volume keeps working as before but can't move or fail over.
Continue deploying over SSH and try again once every server answers.

### Deploy from the dashboard

**Deploy** at the bottom of an environment deploys your changes with one press. When they hold a
risky change, such as one that loses data, removes a service, opens up access, changes a sealed
variable, your automatic deploy rule or a picked commit, the bar grows to list just those lines and
its button reads **Confirm**. **Cancel** keeps your changes staged. **Details** lists every change as
in `ployz deploy`: risky lines always show, and **Show** opens the rest. A config's **View diff**
shows its changed lines. **Deploy** in **Details** is the approval itself and skips the bar's list.

When your servers need a signature, the browser's passkey prompt opens at once: one prompt covers
every service. The bar then shows the deploy queued, then each service as it deploys
(`Deploying web · 1 of 2`), then **Live**. If the deploy is refused, your changes come back staged
and the message says why, ending `Nothing deployed.`

For 15 minutes after you use your passkey, **Deploy** in that browser doesn't ask again, even when
it also signs your automatic deploy rule or a picked commit; see
[This browser](../account/security.md#this-browser).

When what the deploy saves isn't what your
[automatic deploy rule](github.md#approve-a-rule-for-deploys-on-push) approves, the same prompt
signs the rule too, and the sheet shows it the way Save does. A deploy with nothing else to sign
asks for the rule alone. When the prompt can't sign the rule, the deploy goes on without it and
tells you why, and pushes hold until you approve it.

The sheet checks each mount the way [`ployz deploy` does](#deploy-from-an-approved-device), with your
servers' keys and containers as Ployz Cloud relays them. Mounts that keep the data you approved
fold into one line. Lines that need your yes show under **Needs your yes**, above the button, and
approving says yes to them. A volume from before this version that nothing vouches for stops the
deploy before it asks, with the same words as the CLI.

A version someone already signed needs no prompt: a change of only replicas, placement or
limits, and a rollback or redeploy of a signed deployment.

Every server must trust your passkey. **Security** shows which ones do; see
[Add a passkey](../servers/manage-servers.md#add-a-passkey). Before it asks,
Deploy stops and says why, and deploys nothing, when:

- a service pulls a private tag: `web pulls a private tag. Write its image by digest (image@sha256:…).`
- a server runs an older `ployz`: `Upgrade web-1 first. Its ployz can't check your passkey.`
- Ployz Cloud can't read your servers: `Couldn't reach your servers. Try again.` A server that
  doesn't answer is named instead: `Couldn't reach web-1. Try again.`
- no passkey of yours is trusted on every server: `Your servers don't trust your passkey yet.`, with
  **Open Security**, which shows how to approve it. Until then, `ployz deploy` from an approved device works.

If your changes moved after you looked, Deploy asks nothing and says
`Your changes moved since you looked. Check them, then deploy again.` A deploy that deletes data
asks one last time, after you approve it: **Deletes data** lists what goes, and you type the
environment, like `shop/production`. Your one prompt covers it. Cancel that and the next deploy asks
for your passkey again.

**Deploy again** after a sync and **Redeploy** on a log card ask the same way.

A [switch to or from a Cloudflare Tunnel](../services/cloudflare-tunnel.md) asks for your passkey
when you click **Switch**, for the services it redeploys under their new addresses.

Ployz Cloud refuses a deploy nothing signed before it queues, and names the services:

```
Nothing signed what web would run now, so no server would start it. Nothing was deployed.
```

**Redeploy** of such a deploy is refused the same way. Deploy from the dashboard, run `ployz deploy`
on an approved device, or push under an automatic deploy rule instead. A server refuses a container
nothing signed too:

```
Nothing signed this deploy, so this server won't run it. Deploy from the dashboard, run ployz deploy on an approved device, or push under an automatic deploy rule.
```

The deployment page shows why, and what already runs keeps running. A service with a volume stops
its old container before it starts the new one, so the deploy asks each server first whether it
would take the new container. A server that would refuse it keeps the old one running, and no
other server in that step stops its copy either.

`ployz deploy --connect ssh://root@HOST` from a computer with no approved device signs nothing.
Only that host can receive the command. Approve this computer on each server with
`ployz device approve --this-device --connect ssh://root@HOST`, changing `HOST` each time.
Then deploy using a context with those connections or sign in and use Ployz Cloud.

A restore, a first deploy to a new server, or a redeploy or rollback of unsigned work still
needs approval. An organization token alone can't sign it. This applies to deployments from
the dashboard and [the agent](../account/agent-sidebar.md) too. Approve the work in the
dashboard, run `ployz deploy` on an approved device, or push under an
[automatic deploy rule](github.md#approve-a-rule-for-deploys-on-push). Running
`ployz deploy` with a device key in a script approves whatever is saved in Ployz Cloud at that
moment, without anyone looking.

## When another deployment is running

An environment runs one deployment at a time. While one runs, **Deploy** reads **Deploy next**
and yours waits as **Queued**. If you deploy again while one is waiting, the newest one takes its
place, and the one it replaced reads **Superseded**.

A deploy started outside that queue can still reach a service after a newer deploy did. It fails for that service and leaves the newer version serving.
See [A newer deploy is already serving](../troubleshooting/deployments.md#a-newer-deploy-is-already-serving).

On the canvas, **Deploying** shows only on the services the running deployment restarts. A service
it leaves running keeps its staged changes on its card.

## Follow a deployment

While a deployment runs, the bottom bar shows it. Once it ends, the bar shows **Deployed** for a
few seconds, or **Failed** until you dismiss it, with **Logs** to open its page. **Failed** stays
after a reload and in other tabs, as long as the failed deployment is the newest one.

**Runs**, under **Deployments** in the sidebar, lists every deployment, newest first. **All
services** narrows it to the deployments that ship one service, as `ployz deployment ls --service
web` does, and an agent's `deployment_list` with `service`. A deployment's page shows its status, who started it and, if it failed, the reason in red under the
header. A service that failed on its own reads Failed, and its failure is the reason, even when
you cancelled the deployment while it ran. A cancelled deployment shows no reason when nothing in
it failed on its own. `ployz deployment show` does the same, and `ployz deploy` then ends with
`Deployment #7 was cancelled.` Below that is one card for each build, service, volume and config it
touched, laid out left to right in the order they deploy. Click a card to see each server's progress and its
[logs](../observe/logs.md). A build's card shows the build output, and a service's card shows what
its new containers printed. A failed deployment opens on the card that failed.

![A failed deployment: its cards, with the failed service's servers and logs](../images/deployment-run.png)

| Status | What it means |
| --- | --- |
| **Waiting for CI** | Held until the push's checks pass. See [Wait for CI](github.md#wait-for-ci). |
| **CI failed** | A check failed, so the commit doesn't deploy. |
| **Queued** | Waiting for another deployment, or for GitHub Actions to build it |
| **Preparing** | Started: Ployz unpacks its upload, builds and plans. `ployz deployment ls` says `preparing`. |
| **Deploying** | Rolling out |
| **Deployed** | Every change it could make applied. **Deployed, 2 waiting** means two services have something that can't start yet. A whole service waits when it mounts a [volume with no writer](../services/volumes.md#when-a-volume-has-no-writer), or one on a [server that doesn't run services](../services/scaling.md#give-servers-different-jobs) or that is [down or not answering](../services/scaling.md#when-a-server-goes-down), runs in a [region](../services/regions.md) that has no server or that its volume is outside, or depends on a service that waits. It's left as it was and reads **Not attempted**. A service with counts in several regions can deploy its new replicas in some regions while [a region's replicas wait](../services/regions.md#when-no-server-is-in-the-region). Its line says how many replicas wait and how many still run the old version. The deployment says what each service waits on, and `ployz deploy` exits 3. Deploy again once the cause is fixed. `ployz deployment ls` says `applied, 2 waiting`. |
| **Nothing deployed, 2 waiting** | The only services with changes waited, whole or in some regions, so nothing changed on your servers and the Version isn't marked **Live**. `ployz deployment ls` says `nothing applied, 2 waiting`. |
| **Failed** | Something stopped it. A service marked **Not attempted** never started: it waited on a failed service, or it was left waiting as under **Deployed**, and the deployment still says what it waits on. A service you removed reads **Removed** even when a server that may run it is down or couldn't be checked: the deployment names that server, exits 3, and your next deploy of the whole environment removes the replica there. A service that already switched to its new replicas before the failure reads **Deployed**, even when an old replica it was removing is left running. Your next deploy of the whole environment removes that replica; a deploy of only some services, including one a Git push starts that doesn't ship this service, leaves it running. |
| **Cancelling** | A cancel is on its way. |
| **Cancelled** | Someone cancelled it. A service it stopped partway reads **Cancelled**, not **Failed**. |
| **Superseded** | A newer deployment took its place while it was queued. |
| **Unknown** | Ployz can't tell what applied. Redeploy it. |

If a deployment fails, see [My deploy failed partway](../troubleshooting/deployments.md#my-deploy-failed-partway).

### Old replicas left running

A deployment stops the old replicas it replaced while it runs. When it can't stop one, for example
because its server was cut off, it leaves that replica running and stops trying. The deployment's
page names each one, the server it runs on and why, such as
`web copy 3f9c1e2a7b04 left running on web-2 (web-2 did not answer). The next full deploy cleans it up.`
A service that failed to deploy keeps its old replica too, since that may be the one serving.

`ployz deploy` names the same replicas at the end and says whether each one still gets requests:

```text
! my-app-production/web copy 3f9c1e2a7b04 left running on web-2, no longer serving (web-2 did not answer). The next deploy removes it.
! my-app-production/web copy 8d21f0c9e5a3 left running on web-1 and may still get requests (proxy on web-2 did not confirm). The next deploy cleans it up.
```

A replica no longer serving gets no requests: every proxy confirmed it out of traffic. When that's
the only thing a deploy left, it exits 0. A replica that may still get requests can answer
alongside the new ones, so the deploy exits 3. Either way, to remove it, wait until
the server shows online on the **Servers** page, then deploy the whole environment again: click
**Redeploy** on the newest deployment, or run `ployz deploy`.

Work your cancel stopped reads **Cancelled**. Work that failed on its own reads Failed, even in a
cancelled deployment. So does work Ployz stopped for another reason, such as another service
failing. A service reads **Cancelled** when your cancel stopped its work, even if another service
failed.

Work Ployz stopped because the deployment lost its runner reads **Interrupted**. That happens when
another deployment takes the environment over, or when the runner stops reporting in time. The
deployment then reads **Unknown**. A build reads **Interrupted** when its deployment ended, or lost
its runner, before the build reported how it ended. Nothing says whether the build itself would
have failed, so deploy again to build it.

To follow and inspect deployments from the CLI, see
[Follow and inspect deployments](../cli/overview.md#follow-and-inspect-deployments).

## Confirm a deploy that deletes data

When a deploy would delete a volume's data, like a deleted volume or database, a removed mirror or
an old copy a move replaces, **Deletes data** lists what goes. When it makes a mirror the primary
because the primary's server isn't answering, the title reads **Data loss**, since the writes after
the mirror's last refresh are lost. Type your `project/environment`, like `my-app/production`, and
click **Deploy**. If you didn't mean it, cancel, then discard the change in **Details**.

**Save only** asks the same way, under **Next deploy deletes data**. Saving deletes nothing and
starts no deploy. Your confirmation is saved with the change, so the next deploy deletes that data
without asking again. That holds for a deploy you start and for one a Git push starts.

Deploying only some services, such as `ployz deploy web`, saves your changes too, so with a deleted
volume staged it asks the same way. It keeps that volume's data; your next deploy of the whole
environment deletes it without asking again.

Ployz asks again only when what it would delete changed since you confirmed. That happens when
another server starts holding that data, or someone stages a different copy change on that volume.
A Git push can't ask, so it keeps the data instead, and so does a push when Ployz can't reach your
servers to check. Your next deploy then asks.

If Ployz can't check your servers for that data, the deploy refuses and deletes nothing. It names
the server it couldn't reach or that didn't answer, or the server that answered with an error, and
shows any error on the `cause:` line. Try again once that server is back or the error is fixed. For the commands that
accept the loss from the CLI, see
[Follow and inspect deployments](../cli/overview.md#follow-and-inspect-deployments).

Next: [deploy without downtime](zero-downtime.md).
