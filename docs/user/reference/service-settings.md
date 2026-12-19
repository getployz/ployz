---
title: Service settings
description: "Every field in a service's Settings: what it does and its default."
---

Open a service on the canvas, then click **Settings**. Your changes are staged until you
[deploy](../deploy/deployments.md), except the few that **take effect at once**. Each field
shows its path for `ployz set`, such as `web.replicas` for a service named `web`. Setting
names match whatever their case.

`ployz explain web.replicas` describes one setting with an example, and
`ployz explain replicas` describes it for any service. `ployz get web` lists a service's
settings with their values and defaults: text prints in quotes, `-` means unset, a named
unset value prints like `No limit (default)`, a setting with no default says `(no default)`,
and an invisible character prints as its code, like `\u{202e}`. `ployz get` with no service
prints only the settings you changed and says how many it left out; `--all` prints those too.

When other changes are already staged, `ployz set` says how many, and `--json` has the count
in `others_staged`. `ployz diff` shows what you staged, and `ployz discard` undoes it.

## Source

![Settings → Source for a repository: Repository, Branch, Root directory, Auto-deploy and Wait for CI](../images/service-settings-source.png)

### Container image

The container image each replica runs.

`web.image` · unset by default · image services only. [More](../deploy/docker-image.md#ship-a-new-version-of-your-image)

### Image from

The Service whose image it runs, by name. That Service builds from a repository, once for both.

`web.imageFrom` · unset by default · services that run another's image. [More](../builds/overview.md#build-once-for-several-services)

### Registry credentials

The username and secret a private image is pulled with. A new secret replaces the stored one at once; turning credentials on or off is staged, and unset keeps the stored secret for {"secret": true} to turn back on. Reads show {"secret": true}, and sending that back keeps it.

`web.registryCredential` · unset by default · image services only · **takes effect at once**. [More](../deploy/docker-image.md#use-a-private-image)

### Template

The Service Template it was created from, and its version. It changes nothing that runs. Unset forgets it.

`web.template` · unset by default · **takes effect at once**. [More](../cli/templates.md)

### Update

Image digest or commit the next Deploy runs.

`web.update` · default **None** · repository and image services. [More](../deploy/docker-image.md#ship-a-new-version-of-your-image)

### Repository

The GitHub repository the Service builds, as owner/name. Ployz checks the Organization can read it; a change keeps the branch if the new repository has it, else uses its default branch.

`web.repository` · unset by default · repository services only. [More](../deploy/github.md)

### Branch

The branch the Service builds, at first the repository's default. Ployz checks it exists.

`web.branch` · unset by default · repository services only. [More](../deploy/github.md#choose-the-git-branch)

### Root directory

The repository directory the build starts in. Unset means the repository root.

`web.rootDir` · default **/** · repository services only. [More](../deploy/github.md#deploy-a-monorepo)

### Auto-deploy

Deploy on each push to its branch through the GitHub App, or each new image of its tag. Takes effect at once.

`web.autoDeploy` · default `true` · repository and image services · **takes effect at once**. [More](../deploy/github.md#deploy-on-push)

### Wait for CI

Hold an auto-deploy until every GitHub check suite of the commit passes. Takes effect at once.

`web.waitForCi` · default `false` · repository services only · **takes effect at once**. [More](../deploy/github.md#wait-for-ci)

### Watch paths

Gitignore-style patterns of repository paths a push must change to auto-deploy; the last matching pattern wins and ! excludes. Patterns start at the repository root, whatever the root directory. Empty means any change. Takes effect at once.

`web.watchPaths` · default none · repository services only · **takes effect at once**. [More](../deploy/github.md#deploy-only-when-certain-files-change)


## Networking

![Settings → Networking: a generated domain, Custom domain, and the Private address](../images/service-settings-networking.png)

### Private address

The name other Services in the Environment reach it at, as NAME.internal. Renaming the Service keeps it. Unset returns it to the Service's name.

`web.privateDns` · default `web`. [More](../services/private-networking.md#change-a-services-private-name)


## Scale

![Settings → Scale: Replicas with a region and a count on each row, and Resource limits](../images/service-settings-scale.png)

### CPU limit

Most vCPUs each replica may use. It reserves nothing, so leave the Server room. Unset means no limit.

`web.cpuLimit` · default **No limit** · up to 64. [More](../services/scaling.md#run-more-replicas)

### Memory limit

Most memory each replica may use. A number is GB; a string takes a unit. Unset means no limit.

`web.memLimit` · default **No limit** · 0.01 to 1024. [More](../services/scaling.md#run-more-replicas)

### Placement

Servers new replicas fill first or skip. Never holds one back.

`web.placement` · unset by default. [More](../services/scaling.md#steer-where-replicas-go)

### Replicas

How many copies run: a number, counts by region like {"fsn":2}, or rows.

`web.replicas` · default `1` · 1 to 50. [More](../services/scaling.md#run-more-replicas)


## Build

![Settings → Build: Build method, Build command and Preferred Builder](../images/service-settings-build.png)

### Build method

How the image is built: Railpack detects it, or a Dockerfile.

`web.buildMethod` · default `railpack` · one of `dockerfile`, `railpack` · built services only. [More](../builds/railpack-and-dockerfiles.md)

### Dockerfile path

The Dockerfile to build, relative to the root directory. Unset means Dockerfile.

`web.dockerfilePath` · default **Dockerfile** · built services only. [More](../builds/railpack-and-dockerfiles.md#build-with-a-dockerfile)

### Build command

Overrides Railpack's build command. Unset keeps detection; Dockerfiles ignore it.

`web.buildCommand` · unset by default · built services only. [More](../builds/railpack-and-dockerfiles.md#change-the-build-and-start-commands)

### Preferred Builder

Who builds this Service first: "github" for GitHub Actions, or a Server's Machine ID; then the Organization's Build Order, without it. Unset follows the Build Order. Applies to the next build.

`web.preferredBuilder` · default **Auto** · repository services only · **takes effect at once**. [More](../builds/where-builds-run.md#prefer-a-builder-for-one-service)


## Deploy

![Settings → Deploy: Start command, Pre-deploy command, Healthcheck and Restart policy](../images/service-settings-deploy.png)

### Start after

Services, by private address, that start healthy before this one. Services its variables reference are waited for already. Deploying only this Service doesn't wait for a repository Service the Deploy leaves out. A Service can't wait for itself, or for one that waits for it.

`web.after` · default **None**. [More](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy)

### Healthcheck

A check a new replica must pass before it takes traffic: an HTTP path on its port (default: the domains' port, else PORT) or a command, and how many seconds it may take (default 300, up to 3600). Text sets the path. Unset turns it off, along with the image's own check.

`web.healthcheck` · unset by default. [More](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy)

### Max retries

How often an on-failure restart policy restarts a replica before it stays stopped.

`web.maxRetries` · default `10` · 0 to 100. [More](../troubleshooting/deployments.md#my-service-shows-crashed-or-stopped)

### Pre-deploy command

Runs once in a new replica before a Deploy starts the Service. A string runs in /bin/sh, an array without a shell. Turn it off and the next Deploy removes the old pre-deploy containers.

`web.preDeployCommand` · unset by default. [More](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy)

### Pre-deploy timeout

Seconds the pre-deploy command may run before the Deploy fails. Raise it for a slow first migration.

`web.preDeployTimeout` · default `300` · 1 to 3600. [More](../deploy/zero-downtime.md#keep-your-app-serving-through-a-deploy)

### Replace entrypoint

Run the start command in place of the ENTRYPOINT.

`web.replaceEntrypoint` · unset by default. [More](../deploy/docker-image.md#override-the-start-command)

### Restart policy

When a stopped replica restarts: unless-stopped, unless you stopped it; on-failure, only after an error, so a finished task stays stopped; always, whenever it stops; no, never. A replica you or Ployz stopped stays stopped under any policy, even when its Server restarts.

`web.restartPolicy` · default `unless-stopped` · one of `always`, `no`, `on-failure`, `unless-stopped`. [More](../troubleshooting/deployments.md#my-service-shows-crashed-or-stopped)

### Snapshot before start

Services whose Volumes a Deploy snapshots before this one's new replicas start.

`web.snapshotBeforeStart` · default **None**. [More](../services/volumes.md#snapshots)

### Start command

Arguments to the image's ENTRYPOINT, or its replacement with replaceEntrypoint.

`web.startCommand` · unset by default. [More](../deploy/docker-image.md#override-the-start-command)

### Stop grace period

Seconds a replica gets to stop before it's killed. Raise it for workers with long jobs.

`web.stopGracePeriod` · default `30` · 1 to 600. [More](../services/services.md#restart-stop-or-open-a-shell)

### Stop signal

Auto: SIGTERM when a start command runs in place of the image's, else the image's. Choose SIGTERM for a queue worker that finishes its job on it. Any case, with or without SIG.

`web.stopSignal` · default **Auto** · one of `SIGTERM`, `SIGINT`, `SIGQUIT`, `SIGHUP`, `SIGUSR1`, `SIGUSR2`, `SIGWINCH`. [More](../services/services.md#restart-stop-or-open-a-shell)

### Update order

How a Deploy replaces replicas; rolling stops one Server's at a time. Unset is stop-first with a Volume, start-first without.

`web.updateOrder` · default **Automatic** · one of `start-first`, `stop-first`, `rolling`. [More](../deploy/zero-downtime.md#choose-how-a-deploy-replaces-replicas)
