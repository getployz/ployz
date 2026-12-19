---
title: Services
description: Add a service from a repository, an image or a database, find your way around it, and rename or delete it.
---

A service is one part of your app, like a web server, a worker or a database. Each card on your
environment's canvas is a service, and Ployz runs it as one or more replicas on your servers.

![The canvas with a GitHub service, a Docker image and PostgreSQL with its volume](../images/canvas-with-database.png)

## Add a service

1. Open your environment and click **Create** at the top right of the canvas.
2. Choose what the service runs, then pick the repository, image or database.
3. Click **Deploy** in the bottom bar.

![The Add service menu](../images/add-service-menu.png)

| Choose | For | More |
| --- | --- | --- |
| **GitHub repository** | Your code, which Ployz builds and deploys on each push | [Deploy from GitHub](../deploy/github.md) |
| **Docker image** | An image your CI builds, or off-the-shelf software | [Deploy a Docker image](../deploy/docker-image.md) |
| **Database** | PostgreSQL, MySQL, Redis or MongoDB, with a volume for its data | [Databases](databases.md) |
| **Empty service** | A service you give a source later | [Add a source](#change-a-services-source) |

The new service shows **New** on the canvas until you deploy. It has no public address until you
[generate a domain](domains.md#generate-a-domain).

For shared settings files or startup scripts, [create a config](configs.md) and mount it into
the services that need it.

## Find your way around a service

Click a service on the canvas to open its panel. **Deployments** lists its
[deployments](../deploy/deployments.md), **Variables** holds its [variables](variables.md),
**Logs** shows what it [prints](../observe/logs.md), **Monitoring** shows its
[metrics](../observe/metrics.md), and **Settings** holds the rest, from its
source to its restart policy: [Service settings](../reference/service-settings.md) explains each field.

## Rename a service

1. Click the pencil next to the service's name at the top of its panel.
2. Type the new name and click **Save**.

The rename is staged. Other services keep reaching it at its private name, which stays the same,
and [references](variables.md#reference-another-services-variable) to it keep working. To change
the private name, see [Private address](../reference/service-settings.md#private-address). Once you deploy, deploy
progress, failure output and `ployz ps` show the new name.

If an older environment has a service named `configs`, rename it before editing its settings:

```sh
ployz service rename configs settings-service
```

`configs` is now reserved for shared config paths. Renaming preserves the service’s private name,
data, and references.

## Change a service's source

An **Empty service** has nothing to run, and Ployz won't deploy the environment until you give it
a source under **Settings → Source**. **Disconnect** on a source leaves the service empty the same way.

To change a source, pick **Switch to …** from its **⋯** menu. A service that switches to a
repository builds its default Git branch from the repository root; one that switches to an image
loses its root directory and build settings.

From the CLI, `ployz set web.repository=acme/web` or `ployz set web.image=nginx:1.27` switches
the source; one `set` takes one of them, not both. Each setting is checked against the source the
whole edit leaves, so switch in the same `set` to use the other source's settings. An unset is
never refused, except `branch` on a repository service. An empty service takes the build
settings, and only an empty service takes `imageFrom`.

```sh
ployz set web.branch=dev web.repository=acme/web            # works on an image service
ployz set web.image=nginx:1.27 web.buildMethod=dockerfile   # refused: an image is not built
```

## Delete a service

Right-click the service on the canvas, or open its **Settings**, and click **Delete service**.
Then deploy. Until you do, it keeps running, and discarding the change brings it back. A
service still marked **New** was never saved, so it's deleted at once, after asking.

Variables and config files that reference a deleted service don't stop you. Each shows
**Broken reference** in red, like **redis was removed**, and so do **Details**, `ployz diff` and
`ployz status`. `ployz service rm` prints each one with the command that changes it. Deploys leave
a broken variable out, and any variable that references it, and warn, as for a
[Not set](../deploy/deployments.md) secret.

Deleting a database's service also deletes its volume and data, unless another service mounts
it. The deploy asks you to confirm first: see
[Confirm a deploy that deletes data](../deploy/deployments.md#confirm-a-deploy-that-deletes-data).
Anonymous volumes the service's image created, which no volume in Ployz names, are deleted only
when a new container takes the old one's place on the same server and stays: the server deletes the
old container's anonymous volumes once the new container runs and is routed in its place. That
happens when a deploy replaces a container, when a retried deploy keeps the container its first
attempt made and removes the old one it replaced, and when global catch-up replaces a server's older
copy of a global service. Every other removal leaves them on the server: after the service is
deleted, after you lower its replicas, after a deploy's placement stops allowing that server, after
a drain moves it off that server, after you remove one of its containers, after a failed deploy
removes the container it started, and when a deploy removes an old pre-deploy hook container. The
server keeps them too when the new container has stopped, is stopping, isn't routed or is gone when
the old one is removed, and when the same deploy removes the new container as well. Removing the
server deletes them with it.

### Delete the volumes a server kept

To see them, run `ployz server volumes <server>`. It lists each one with the service it came from,
where that service mounted it, when the server kept it and how much space it takes.
`ployz server show` counts them too.

`ployz server volumes <server> prune` deletes them. It shows which ones go and asks first; `--yes`
skips the ask. Name volumes after `prune` to delete only those, or add `--older-than 30d` to keep
the ones the server kept in the last 30 days. Prune never deletes a volume a container uses, even a
stopped one, a volume a service mounts by name, or one the server didn't keep, like the volume of a
service that still runs. If you delete a kept volume yourself, the server forgets it, and a new volume
made under the same name isn't one it kept.

A server on `ployz` 0.4.0-beta.2 or earlier says it needs an upgrade first. After the upgrade it
lists only the volumes it keeps from then on. To find the older ones, run
`sudo docker volume ls --filter dangling=true` on the server, and delete one with
`sudo docker volume rm` only once you know you don't need its data.

## Restart, stop or open a shell

Open the service and click **⋮** next to its name. A running service offers **Restart** and
**Stop**. A stopped one offers **Start**, and shows a **Start** button in its header too.

- **Restart** goes one container at a time, across every server, so the others keep serving.
  The header counts them, like **Restarting 4/12**. If a container doesn't come back, the restart
  stops there and leaves the rest untouched. The service shows why, like **Container 4 on web-2
  didn't come back**, with **Retry**.
- **Stop** asks first: every server stops sending the service requests, then every container
  stops with the service's [stop signal and grace period](../reference/service-settings.md#stop-signal), until you
  start the service or deploy. `--signal` and `-t` override them for one stop. The containers
  stay on your servers. A stopped service reads **Stopped**, even when your app exits with an
  error code on shutdown, as some wrappers like `npm start` do. A server whose Ployz is stopped can't confirm. Stop waits up to
  five minutes for it, then stops the container anyway, so the service never sits running with
  no requests.
- **Start** starts the same containers again and sends them requests once they're healthy. A
  container a deploy replaced can't come back this way; deploy the service instead.
- Start and restart only send requests to containers a deploy put in service. A container a
  failed deploy left behind runs but gets no requests. The command names it, and exits 3.

The dashboard can't run a command in a service yet. The CLI does all four:

```sh
ployz service restart web          # stop, then start, with the same settings
ployz service stop web             # stays stopped until you start or deploy it
ployz service start web
ployz exec web                     # a shell in one of its containers
ployz exec web npm run migrate     # or one command
```

`ployz exec` exits with the command's exit code, and with 127 when the program isn't in the image.
Docker's error for a command that can't start prints on stderr. With `-T`, so does the command's
own stderr, which keeps both out of piped output.

A restart doesn't pick up staged changes. Deploy for that. Restarting or stopping the same
service from the CLI and from the [Ployz agent](../account/agent-sidebar.md) at once can leave it
either running or stopped.

Restart and start wait for each container's healthcheck to pass, the same way a deploy does,
before they return. A container that fails its healthcheck, or doesn't pass it before its
deadline, is reported, and the command exits 3.
