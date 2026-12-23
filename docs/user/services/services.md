---
title: Services
description: Add a service from an image or a template, find your way around it, delete it, and restart or stop it.
---

A service is one part of your app, like a web server, a worker or a database. Each card on your
environment's canvas is a service, and Ployz runs it as one or more replicas on your servers.

## Add a service

1. Open your environment and click **Add service** on the canvas.
2. Enter a **Name** and the **Image** it runs, and click **Stage service**.
3. Click **Deploy** in the bottom bar.

To add ready-made software, like a database, click **Add from template** instead: see
[Templates](../cli/templates.md). From the CLI, `ployz service add web --image nginx:1.29-alpine`
stages a service.

The new service shows **New** on the canvas until you deploy. It has no public address until you
[generate a domain](domains.md#generate-a-domain). Running a service built from a GitHub
repository isn't available in this release; see [How builds work](../builds/overview.md).

## Find your way around a service

Click a service on the canvas to open its panel: its [settings](../reference/service-settings.md),
[**Variables**](variables.md), [domains](domains.md), [**Config files**](configs.md), **Copies**
on your servers and **Versions**. **Logs** in the sidebar shows what it [prints](../observe/logs.md).

Renaming a service isn't available in this release.

## Delete a service

Open the service and click **Remove web**, or run `ployz service rm web`, then deploy. Until you do, it keeps running, and
discarding the change brings it back. A service still marked **New** was never deployed, so
discarding it drops it.

Deleting a service keeps its volumes and their data.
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

`ployz server volumes <server> prune` deletes them for good. It asks first; `--yes` skips the ask.
Run it from an [approved device](../servers/devices-and-keys.md#what-needs-an-approved-device), or
over SSH. Name volumes after `prune` to delete only those, or add `--older-than 30d` to keep the
ones the server kept in the last 30 days. Prune never deletes a volume a container uses, even a
stopped one, a volume a service mounts by name, or one the server didn't keep, like the volume of a
service that still runs. A new volume made under a deleted one's name isn't one it kept.

A server on `ployz` 0.4.0-beta.2 or earlier says it needs an upgrade first. After the upgrade it
lists only the volumes it keeps from then on. To find the older ones, run
`sudo docker volume ls --filter dangling=true` on the server, and delete one with
`sudo docker volume rm` only once you know you don't need its data.

## Restart, stop or open a shell

Restart, stop and start a service from its environment's page, from the CLI, or by asking a
[connected agent](../account/connect-an-agent.md#what-it-can-do). None of them needs your passkey:

- **Restart** goes one container at a time, across every server, so the others keep serving.
  If a container doesn't come back, the restart stops there and leaves the rest untouched, and
  says why.
- **Stop** asks first: every server stops sending the service requests, then every container
  stops with the service's [stop signal and grace period](../reference/service-settings.md#stop-signal), until you
  start the service or deploy. `--signal` and `-t` override them for one stop. The containers
  stay on your servers. A server whose Ployz is stopped can't confirm. Stop waits up to
  five minutes for it, then stops the container anyway, so the service never sits running with
  no requests.
- **Start** starts the same containers again and sends them requests once they're healthy. A
  container a deploy replaced can't come back this way; deploy the service instead.
- Start and restart only send requests to containers a deploy put in service. A container a
  failed deploy left behind runs but gets no requests. The command names it, and exits 3.

From the CLI:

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

A restart doesn't pick up staged changes. Deploy for that. Restarting and stopping the same
service at once can leave it either running or stopped.

Restart and start wait for each container's healthcheck to pass, the same way a deploy does,
before they return. A container that fails its healthcheck, or doesn't pass it before its
deadline, is reported, and the command exits 3.
