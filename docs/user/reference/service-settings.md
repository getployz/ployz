---
title: Service settings
description: "Every field in a service's Settings: what it does and its default."
---

Every setting a service's signed version holds, with its default. In this release, the
dashboard sets a service's **Image**, **Start command**, **Replicas**, **Variables**,
domains and config files, and `ployz set` takes `image`, `command`, `entrypoint`,
`replicas` and `env.KEY`, such as `web.replicas` for a service named `web`. The settings
marked **not settable in this release** keep their default, or the value an earlier
release set. Your changes are staged until you [deploy](../deploy/deployments.md).

`ployz get web` lists a service's settings as your servers run them, with staged changes on
top. `ployz diff` shows what you staged, and `ployz discard` undoes it.

## Source

### Container image

The container image each replica runs.

`web.image` · unset by default · image services only. [More](../deploy/docker-image.md#ship-a-new-version-of-your-image)

### Image from

The Service whose image it runs, by name. That Service builds from a repository, once for both.

`web.imageFrom` · unset by default · services that run another's image · **not settable in this release**. [More](../builds/overview.md)

### Registry credentials

The username and secret a private image is pulled with. A new secret replaces the stored one at once; turning credentials on or off is staged, and unset keeps the stored secret for {"secret": true} to turn back on. Reads show {"secret": true}, and sending that back keeps it.

`web.registryCredential` · unset by default · image services only · **takes effect at once** · **not settable in this release**. [More](../deploy/docker-image.md#use-a-private-image)

### Template

The Service Template it was created from, and its version. It changes nothing that runs. Unset forgets it.

`web.template` · unset by default · **takes effect at once** · **not settable in this release**. [More](../cli/templates.md)

### Update

Image digest or commit the next Deploy runs.

`web.update` · default **None** · repository and image services · **not settable in this release**. [More](../deploy/docker-image.md#ship-a-new-version-of-your-image)

### Repository

The GitHub repository the Service builds, as owner/name. Ployz checks the Organization can read it; a change keeps the branch if the new repository has it, else uses its default branch.

`web.repository` · unset by default · repository services only · **not settable in this release**. [More](../builds/overview.md)

### Branch

The branch the Service builds, at first the repository's default. Ployz checks it exists.

`web.branch` · unset by default · repository services only · **not settable in this release**. [More](../builds/overview.md)

### Root directory

The repository directory the build starts in. Unset means the repository root.

`web.rootDir` · default **/** · repository services only · **not settable in this release**. [More](../builds/overview.md)


## Networking

### Private address

The name other Services in the Environment reach it at, as NAME.internal. Renaming the Service keeps it. Unset returns it to the Service's name.

`web.privateDns` · default `web` · **not settable in this release**. [More](../services/private-networking.md#connect-to-another-service)


## Scale

### CPU limit

Most vCPUs each replica may use. It reserves nothing, so leave the Server room. Unset means no limit.

`web.cpuLimit` · default **No limit** · up to 64 · **not settable in this release**. [More](../services/scaling.md#run-more-replicas)

### Memory limit

Most memory each replica may use. A number is GB; a string takes a unit. Unset means no limit.

`web.memLimit` · default **No limit** · 0.01 to 1024 · **not settable in this release**. [More](../services/scaling.md#run-more-replicas)

### Placement

Servers new replicas fill first or skip. Never holds one back.

`web.placement` · unset by default · **not settable in this release**. [More](../services/scaling.md#run-more-replicas)

### Replicas

How many copies run: a number, counts by region like {"fsn":2}, or rows.

`web.replicas` · default `1` · 1 to 50. [More](../services/scaling.md#run-more-replicas)


## Build

### Build method

How the image is built: Railpack detects it, or a Dockerfile.

`web.buildMethod` · default `railpack` · one of `dockerfile`, `railpack` · built services only · **not settable in this release**. [More](../builds/overview.md)

### Dockerfile path

The Dockerfile to build, relative to the root directory. Unset means Dockerfile.

`web.dockerfilePath` · default **Dockerfile** · built services only · **not settable in this release**. [More](../builds/overview.md)

### Build command

Overrides Railpack's build command. Unset keeps detection; Dockerfiles ignore it.

`web.buildCommand` · unset by default · built services only · **not settable in this release**. [More](../builds/overview.md)


## Deploy

### Start after

Services, by private address, that start healthy before this one. Services its variables reference are waited for already. Deploying only this Service doesn't wait for a repository Service the Deploy leaves out. A Service can't wait for itself, or for one that waits for it.

`web.after` · default **None** · **not settable in this release**. [More](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy)

### Healthcheck

A check a new replica must pass before it takes traffic: an HTTP path on its port (default: the domains' port, else PORT) or a command, and how many seconds it may take (default 300, up to 3600). Text sets the path. Unset turns it off, along with the image's own check.

`web.healthcheck` · unset by default · **not settable in this release**. [More](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy)

### Max retries

How often an on-failure restart policy restarts a replica before it stays stopped.

`web.maxRetries` · default `10` · 0 to 100 · **not settable in this release**. [More](../troubleshooting/deployments.md#my-service-shows-not-running)

### Pre-deploy command

Runs once in a new replica before a Deploy starts the Service. A string runs in /bin/sh, an array without a shell. Turn it off and the next Deploy removes the old pre-deploy containers.

`web.preDeployCommand` · unset by default · **not settable in this release**. [More](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy)

### Pre-deploy timeout

Seconds the pre-deploy command may run before the Deploy fails. Raise it for a slow first migration.

`web.preDeployTimeout` · default `300` · 1 to 3600 · **not settable in this release**. [More](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy)

### Replace entrypoint

Run the start command in place of the ENTRYPOINT.

`web.replaceEntrypoint` · unset by default. [More](../deploy/docker-image.md#override-the-start-command)

### Restart policy

When a stopped replica restarts: unless-stopped, unless you stopped it; on-failure, only after an error, so a finished task stays stopped; always, whenever it stops; no, never. A replica you or Ployz stopped stays stopped under any policy, even when its Server restarts.

`web.restartPolicy` · default `unless-stopped` · one of `always`, `no`, `on-failure`, `unless-stopped` · **not settable in this release**. [More](../troubleshooting/deployments.md#my-service-shows-not-running)

### Snapshot before start

Services whose Volumes a Deploy snapshots before this one's new replicas start.

`web.snapshotBeforeStart` · default **None** · **not settable in this release**. [More](../services/volumes.md#snapshots)

### Start command

Arguments to the image's ENTRYPOINT, or its replacement with replaceEntrypoint.

`web.startCommand` · unset by default. [More](../deploy/docker-image.md#override-the-start-command)

### Stop grace period

Seconds a replica gets to stop before it's killed. Raise it for workers with long jobs.

`web.stopGracePeriod` · default `30` · 1 to 600 · **not settable in this release**. [More](../services/services.md#restart-stop-or-open-a-shell)

### Stop signal

Auto: SIGTERM when a start command runs in place of the image's, else the image's. Choose SIGTERM for a queue worker that finishes its job on it. Any case, with or without SIG.

`web.stopSignal` · default **Auto** · one of `SIGTERM`, `SIGINT`, `SIGQUIT`, `SIGHUP`, `SIGUSR1`, `SIGUSR2`, `SIGWINCH` · **not settable in this release**. [More](../services/services.md#restart-stop-or-open-a-shell)

### Update order

How a Deploy replaces replicas; rolling stops one Server's at a time. Unset is stop-first with a Volume, start-first without.

`web.updateOrder` · default **Automatic** · one of `start-first`, `stop-first`, `rolling` · **not settable in this release**. [More](../deploy/zero-downtime.md#choose-how-a-deploy-replaces-replicas)
