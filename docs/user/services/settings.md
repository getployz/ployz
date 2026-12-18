---
title: Service settings
description: "Every field in a service's Settings: what it does, its default, and when to change it."
---

Open a service on the canvas, then click **Settings**. Your changes are staged until you
[deploy](../deploy/deployments.md), except the few marked **Takes effect at once**.

From the CLI, `ployz get web` prints each setting with its value and default, then the
service's domains. Text prints in quotes, like `"nginx:1"`, and `-` means unset. A setting
whose unset value has a name prints it, like `No limit (default)` or `"rolling" (default
Automatic)`. A setting with no default, such as `image`, says `(no default)` beside its value. An invisible
character, such as a right-to-left override, prints as its code, like `\u{202e}`, so text
reads as stored. A deploy message in `ployz history`, a Config file name in the `ployz config`
commands, and a name an error message or deploy warning repeats print the same way. `ployz get
web.domains` prints only the domains; change them with the `ployz domain` commands, not
`ployz set`. `ployz get` with no service prints only the settings you changed, and ends by
saying how many it left out at their default; `ployz get --all` prints those too.
`ployz explain web.memLimit` describes one setting with an example, and `ployz explain memLimit`
describes it for any service. Setting names match whatever their case.
`ployz diff` shows what you staged, and `ployz discard` undoes it. When other changes are
already staged in the environment, `ployz set` says how many, such as
`2 other changes are staged in shop/production.`, and points at `ployz diff`. With `--json`,
the count is in `others_staged`.

## Source

A repository service shows **Repository** through **Watch paths**, an image service shows
**Container image** and **Registry credentials**, and an empty service shows **No source**.
A service uploaded from a directory shows only a note to connect a repository or add an image.

![Settings → Source for a repository: Repository, Branch, Root directory, Auto-deploy and Wait for CI](../images/service-settings-source.png)

### Repository

Click the pencil to build another repository instead. The service keeps its Git branch if the
new repository has one by that name, and otherwise takes that repository's default branch.
**Disconnect** leaves the service with no source after your next deploy. See
[Deploy from GitHub](../deploy/github.md).

### Branch

Starts as the repository's default Git branch. Each environment has its own, so production can
follow `main` while staging follows `develop`. See
[Choose the Git branch](../deploy/github.md#choose-the-git-branch).

### Root directory

The repository root (`/`) until you click **Root directory** and enter a folder, like
`/apps/web`. Set it to deploy one app from a monorepo: the build sees nothing outside that
folder. See [Deploy a monorepo](../deploy/github.md#deploy-a-monorepo).

### Auto-deploy

On by default, though pushes deploy only once the Ployz GitHub App is on the repository. Turn it
off to deploy only when you click **Deploy**. **Takes effect at once**, and Discard doesn't undo it. See
[Deploy on push](../deploy/github.md#deploy-on-push).

### Wait for CI

Off by default. Turn it on so a failing check stops a commit from deploying; if no checks run
for a commit, it waits until your next push. **Takes effect at once.** See
[Wait for CI](../deploy/github.md#wait-for-ci).

### Watch paths

Empty by default, so any push deploys. Add a pattern like `apps/web/**` to deploy only when a
push changes those files; patterns start at the repository root, whatever the root directory.
**Takes effect at once.** See
[Deploy only when certain files change](../deploy/github.md#deploy-only-when-certain-files-change).

### Container image

Click the pencil to run another image or tag. **Deploy** may keep the image a service already runs
while its tag is unchanged, so give each release a new tag, or a new digest for a private image. See
[Ship a new version of your image](../deploy/docker-image.md#ship-a-new-version-of-your-image).

### Registry credentials

Needed only for a private image: click **Add credentials** and fill in what your registry asks
for. Your browser seals them for the image's registry, so Ployz Cloud can't read them. Adding or
disconnecting credentials waits for your next deploy, but a new secret for credentials you
already have **takes effect at once**, and Discard can't bring the old one back. See
[Use a private image](../deploy/docker-image.md#use-a-private-image).

### Add a source

An **Empty service** has nothing to run, and deploying it fails until you choose **GitHub
repository**, **Container image** or **Another service's image** here. See
[Add a service](services.md#add-a-service).

**Another service's image** runs what a GitHub service here builds, so one build serves both.
See [Build once for several services](../builds/overview.md#build-once-for-several-services).
From the CLI, `ployz set worker.imageFrom=web`. It takes an empty service: switch a service with
a source of its own from the source's **⋯** menu.

### Switch between an image and a repository

Open the source's **⋯** menu and choose **Switch to container image** or **Switch to github
repository**. The new source replaces the current one, with no need to disconnect it first.

A service that switches to a repository builds from the repository root. A service that
switches to an image loses its root directory and build settings, so they are back at their
defaults if it later builds a repository again. Like every change, the switch waits for your
next deploy, and Discard undoes it.

From the CLI, `ployz set web.repository=acme/web` switches an image service to a repository, and
`ployz set web.image=nginx:1.27` switches a repository service to an image. A service has one
source at a time, so one `set` takes `image` or `repository`, not both.

Each setting belongs to one kind of source. An image service refuses the repository settings:
`branch`, `rootDir`, the build settings and the deploy-on-push settings. A repository service
refuses the registry credential. Ployz checks every setting you set against the source the
whole edit leaves, so the order of its settings never matters. To use repository settings on an
image service, switch to a repository in the same `set` or before it:

```sh
ployz set web.branch=dev web.repository=acme/web            # works on an image service
ployz set web.image=nginx:1.27 web.buildMethod=dockerfile   # refused: an image is not built
ployz set web.image=nginx:1.27 web.repository=acme/web      # refused: one source at a time
```

One edit changes each setting at most once, so an edit that sets and unsets `web.image` is refused.

The source never blocks an unset. A setting the service's source does not have is already
at its default, so unsetting it changes nothing. A repository service still refuses an unset
`branch`, because it always builds a branch: set another one instead. An empty service takes
the build settings, because it builds the code you upload.

## Networking

![Settings → Networking: a generated domain that uses PORT, Custom domain, and the Private address](../images/service-settings-networking.png)

### Public domains

A service you add in the dashboard has none until you click **Generate domain**, which gives it
a free https address like `web.acme-x7q2.ployz.app`. Leave **Port** blank to send traffic to
`PORT`, `8080` unless you set it, or enter the port your app listens on. See
[Generate a domain](domains.md#generate-a-domain).

### Custom domain

Adds a domain you own, like `app.example.com`, next to the generated one, and a service can have
as many as you need. It needs a DNS record at your DNS provider. See
[Add a custom domain](domains.md#add-a-custom-domain).

### Private address

Other services reach this one at `NAME.internal`, or just `NAME`, on any port. The name starts as
the service's name and stays when you rename the service. Type a new one here and press Enter, and
update services that typed the old name in the same deploy. See
[Change a service's private name](private-networking.md#change-a-services-private-name).

## Scale

![Settings → Scale: Replicas with a region and a count on each row, and Resource limits](../images/service-settings-scale.png)

### Replicas

1 by default, up to 50. Ployz gives each server one replica before any server gets a second. A
service with a volume runs one replica unless the volume allows shared writes, and the row
then says **Limited to 1**. Preview environments run one of each service. See
[Run more replicas](scaling.md#run-more-replicas).

With [regions](regions.md), **Replicas** is a row for each region: a region and how many replicas
run in it. **Add region** adds a row, and **×** takes one out. See
[Run a service in more than one region](regions.md#run-a-service-in-more-than-one-region).

### CPU limit

Empty by default, which means no limit. Set it in vCPUs, up to 64, to keep a busy service from
slowing the others on its server. Ployz doesn't check that a server has room for it, so leave
headroom. Changes and `ployz diff` show it in vCPUs, such as `0.5 vCPUs → 2 vCPUs`. See
[Scaling and multiple servers](scaling.md#run-more-replicas).

### Memory limit

Empty by default, which means no limit. Set it in GB, from 0.01 (10 MB, since Docker refuses
less than 6 MiB) up to 1024. From the CLI you can also give
a unit: `ployz set web.memLimit=512MiB` or `ployz set web.memLimit=1GiB` (MB, GB, TB, MiB, GiB
and TiB). A plain number is always GB, so `1073741824` is refused rather than read as bytes;
write `1GiB`. Changes and `ployz diff` show it in the unit it was likely given, such as
`192 MiB`. A replica that goes over it is
killed, and its [Restart policy](#restart-policy) decides whether it comes back. See
[Scaling and multiple servers](scaling.md#run-more-replicas).

### Changing a limit

A deploy that only changes the CPU limit, or only raises the Memory limit, applies it to each
running replica in place, with no restart. A replica replaces instead when the deploy lowers the
Memory limit or sets its first one, clears a limit, or changes anything else. Every replica that
needs the new limit replaces when the deploy also adds or replaces replicas of the service, or
when any server running one of those replicas runs an older Ployz. If a server fails to apply the new
limit, the deploy fails there and the replica keeps running with its old limit; deploying again
retries.

## Build

Only services built from a GitHub repository have this section.

![Settings → Build: Build method, Build command and Preferred Builder](../images/service-settings-build.png)

### Build method

**Railpack** by default, even when the repository has a Dockerfile. Choose
**Dockerfile** when you already have one that works, or your app needs more than Railpack can
work out. See [Railpack and Dockerfiles](../builds/railpack-and-dockerfiles.md).

### Build command

Shown with **Railpack**. Empty by default, so Railpack works out the build step; click **Build
command** and enter one, like `pnpm run build`, when it picks the wrong one. See
[Change the build and start commands](../builds/railpack-and-dockerfiles.md#change-the-build-and-start-commands).

### Dockerfile path

Shown with **Dockerfile**. Empty means `Dockerfile` in the [root directory](#root-directory). The
field suggests paths from the top of the repository, so with a root directory set, shorten them to
start from it. See
[Build with a Dockerfile](../builds/railpack-and-dockerfiles.md#build-with-a-dockerfile).

### Preferred Builder

**Auto** by default, which follows the build order under **Servers → Builds**. Pick **GitHub
Actions** to keep a busy service's builds off your servers (its repository needs the Ployz build
workflow, and GitHub receives the service's variables), or one of your servers to keep its
builds on a server whose build cache is warm. The service tries that builder first. **Takes effect at
once**, from the next build. See
[Prefer a builder for one service](../builds/where-builds-run.md#prefer-a-builder-for-one-service).

## Deploy

![Settings → Deploy: Start command, Pre-deploy command, Healthcheck and Restart policy](../images/service-settings-deploy.png)

### Start command

Empty by default, so the service runs what the image or the build sets. Set one, like
`npm run worker`, to run something else from the same code. On a Railpack build it runs in a
shell, so `$PORT` and `&&` work. On an image or a Dockerfile build it goes to the image's
`ENTRYPOINT` as its arguments, so an image like `postgres` still runs its own setup first. Pick
**Replace entrypoint** in the menu before the command to run it instead. See
[Override the start command](../deploy/docker-image.md#override-the-start-command).

```sh
ployz set db.startCommand='postgres -c shared_buffers=256MB'
ployz set worker.replaceEntrypoint=true
```

### Pre-deploy command

Off until you click **Pre-deploy command**. Use it for migrations, like `npm run migrate`: if it
fails or runs past its [timeout](#pre-deploy-timeout), the deploy fails and the old version keeps
running, but Ployz doesn't undo what it changed. Turn it off and the next deploy removes the service's old pre-deploy
containers once they have finished, so `ployz ps` stops listing them. See
[Deploy without downtime](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy).

It runs in a shell (`sh -c`), so `$VARS`, `&&` and pipes work. On an image with no shell, pick
**Direct** in the menu before the command. In the CLI or a spec, a list runs directly:

```sh
ployz set api.preDeployCommand='["snuba", "bootstrap", "--force"]'
```

### Pre-deploy timeout

Seconds the pre-deploy command may run before the deploy fails. 300 by default, from 1 to 3600.
Raise it for a first migration of a large app.

```sh
ployz set api.preDeployTimeout=1800
```

### Healthcheck

A new replica must pass it before it takes traffic. Off by default, so an old replica stops about a
second after the new one starts, ready or not. A new replica that has already stopped when the
deploy finishes fails the deploy. One that crashes later doesn't, and `ployz status` names it. Off
also ignores a `HEALTHCHECK` in the image.

- **HTTP path.** Enter a path like `/up`. It passes when that path answers with a 2xx status on
  the port your domains send traffic to; a redirect fails it. With no domain, or domains on
  different ports, it checks `PORT`. Set **Port** to check another one, like an admin port.
- **Command.** Enter a command like `pg_isready -h 127.0.0.1`. It runs in a shell inside the
  container and passes when it exits 0. Pick **Direct** in the menu before it for an image with
  no shell; a list, like `["/bin/grpc_health_probe", "-addr=:9000"]`, does the same in the CLI.
  The databases Ployz creates come with one.

In the CLI, `ployz set web.healthcheck=/up` sets a path. A command, or a timeout, takes an object:

```sh
ployz set web --patch '{"healthcheck":{"command":"pg_isready -h 127.0.0.1","timeoutSeconds":60}}'
ployz set web --patch '{"healthcheck":{"path":"/up","timeoutSeconds":60}}'
ployz set web --patch '{"healthcheck":{"path":"/health","port":9000}}'
```

Services whose variables reference this one wait until it passes. Click **×** to turn it off. See
[Deploy without downtime](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy).

### Healthcheck timeout

Shown once a healthcheck is on. 300 seconds by default, up to 3600 for an app whose first boot is
slow, like GitLab. A replica that
doesn't pass in time is stopped, and the old version keeps serving. See
[My new version never becomes healthy](../troubleshooting/deployments.md#my-new-version-never-becomes-healthy).

A replica that passed keeps getting traffic if its check fails later, and its service card shows
an amber **⚠**. See
[My running service fails its healthcheck](../troubleshooting/deployments.md#my-running-service-fails-its-healthcheck).

### Restart policy

**Unless stopped** by default, which brings a stopped replica back unless you stopped it. Choose
**On failure** to restart only after an error, so a task that finishes stays stopped, or **Never**
to leave it down. **Always** restarts it whenever it stops. A replica you or Ployz stopped stays
stopped under any policy, even when Docker or the server restarts, until Ployz starts it. See
[My service shows Crashed or Stopped](../troubleshooting/deployments.md#my-service-shows-crashed-or-stopped).

### Max retries

Shown with **On failure**. 10 by default, from 0 to 100; after that many restarts, the replica
stays stopped.

### Update order

How a deploy replaces this service's replicas. **Automatic** by default: **Stop first** for a
service with a volume, **Start first** for the rest. Choose **Start first** for no downtime,
**Stop first** when two copies must never run at once, or **Rolling** to replace one server at a
time, so a failure leaves the later servers on the old version. A service with a volume takes
**Start first** only when the volume allows shared writes. See
[Choose how a deploy replaces replicas](../deploy/zero-downtime.md#choose-how-a-deploy-replaces-replicas).

### Stop signal

**Auto** by default: SIGTERM when a start command replaces the image's entrypoint, otherwise the
image's own, such as SIGQUIT for
`php:fpm`. Pick SIGTERM for a queue worker like Laravel Horizon, so it finishes its job and exits.

```sh
ployz set worker.stopSignal=SIGTERM
```

### Stop grace period

Seconds a replica gets to stop before it's killed. 30 by default, from 1 to 600. Raise it for
workers with long jobs.

```sh
ployz set worker.stopGracePeriod=120
```

Both apply from the next deploy. Replicas started before these settings existed keep the image's
signal and 10 seconds until a deploy replaces them for another reason, or you change either one
from its default.

### Start after

Services in this environment this one waits for before it starts, by their private name. A deploy
starts it once they have started, and passed their healthcheck if they have one. Use it when a
service needs another that its variables don't reference, like a worker that needs the queue.
None by default; services a variable references are waited for already. Deploying only this
service doesn't wait for a repository service the deploy leaves out.

```sh
ployz set worker.after=queue
```

A service can't wait for itself, or for a service that waits for it.

### Snapshot before start

Services in this environment whose volumes a deploy snapshots before this service's first new
replica, or its pre-deploy command, starts. Name the database an app migrates, so a bad
migration can be undone from the snapshot. None by default.

```sh
ployz set api.snapshotBeforeStart=db
```

Each snapshot is named after the deployment and the service that asked for it, and the volume's
server keeps the last 10. If one can't be taken, the deployment warns and goes on. See
[Snapshots](volumes.md#snapshots).

## Storage

Shown for a database without a volume. **No volume** warns that data is lost on redeploy.
Manage mounts from the [config](configs.md) or [volume](volumes.md) panel.

## Danger

### Delete service

The service keeps running until your next deploy, and discarding the change brings it back. A
service marked **New** was never saved, so there's nothing to discard: **Delete service** asks
first, then deletes it and its unsaved settings at once. A
database's service takes its volume and data with it, unless another service mounts the volume,
and the deploy asks you to confirm. See
[Confirm a deploy that deletes data](../deploy/deployments.md#confirm-a-deploy-that-deletes-data).
