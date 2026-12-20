---
title: Deploy a Docker image
description: Run any public image from Docker Hub, GitHub Container Registry or another registry.
---

Run a prebuilt image when your CI already builds one, or to run off-the-shelf software. Ployz
pulls the image onto your servers and runs it, with nothing to build.

## Add a service from an image

Before you deploy, find the port the image listens on, like 80 for nginx. Ployz sends traffic
to the port in the service's `PORT` variable, `8080` unless you set it, so give it the image's
port: on the domain, as its **Container port**, or as a `PORT` [variable](../services/variables.md).
See [Domains](../services/domains.md).

1. On the environment's canvas, click **Add service**.
2. Enter a **Name** and the **Image**, such as `nginx:1.29-alpine`, and click **Stage service**.
3. If it should be public, open the service and add a [domain](../services/domains.md).
4. Click **Deploy** in the bottom bar.

From the CLI, `ployz service add web --image nginx:1.29-alpine` stages the same.

Write the image the way `docker pull` takes it. Without a tag, Ployz uses `latest`.

| Registry | Example |
| --- | --- |
| Docker Hub | `nginx:1.27`, `acme/web:1.4.0` |
| GitHub Container Registry | `ghcr.io/acme/web:1.4.0` |
| Any other registry | `quay.io/acme/web:1.4.0`, `registry.gitlab.com/acme/web:1.4.0` |
| A pinned digest | `ghcr.io/acme/web@sha256:…` |

Your servers run each image by digest. For a tag on a public registry, such as `nginx:1.27`, a
deploy asks the registry for the tag's digest and pins it, and the review shows it.

**Mixed servers.** If your servers mix x86 and ARM, the image needs both a `linux/amd64` and a
`linux/arm64` variant.

## Change the image or its tag

1. Open the service and change its **Image**.
2. Deploy the change.

## Ship a new version of your image

Each deploy pins every tag on a public registry, such as `latest`, to the digest the tag points to
when the deploy starts. Every server runs that one image, even if you push a new one under the same
tag while it deploys. Pushing a new image deploys nothing until you deploy again:

- **Deploy**, in the dashboard or with `ployz deploy`, asks the registry again and runs the image
  the tag points to now. `ployz deploy` does this even with nothing staged.
- **Rolling back** runs the digest that version ran, and never asks the registry again. See
  [History and rollback](history-and-rollback.md).
- If the registry doesn't answer, a tag the service already runs keeps its image, with a warning
  that it wasn't checked. A new tag it can't pin fails the deploy, and nothing changes.

To keep a record of each release, give it its own tag, like `1.5.0` or the Git commit, and change
the service's **Image** to it. Following a tag on its own, deploying each new image pushed under
it, isn't available in this release.

## Tags on your servers

Only you write a tag like `nginx:1.27` on a server, from the CLI connected to that server itself:
over SSH, on the server, or as an approved device. A deploy from Ployz Cloud, or one that reaches
a server through another, pulls the image on that server by digest and runs it without writing
the tag. A tag on a server names only what you put there.

On a server other than the one you connect to, a deploy pulls a tag from its registry, even when
another server already holds the image.

## Use a private image

Images that need registry credentials to pull aren't available in this release: there's no way
yet to give your servers a registry login. Push the image to a public registry, or keep secrets
out of it and make the repository public.

## Override the start command

A service runs the image's own command. To run something else, such as a worker from the same
image, open the service, enter its **Command** with one argument per line, like `npm`, `run` and
`worker`, then deploy the change.

The command goes to the image's `ENTRYPOINT` as its arguments, replacing only its `CMD`, so an
image like `postgres` still runs its own setup first. It runs without a shell, so variables like
`$PORT` stay as written. To use variables or chain commands, run a shell yourself, like `sh`,
`-c` and `npm run migrate && exec npm start`. Clear the command to go back to the image's own.

From the CLI, `ployz set web.command='npm run worker'` sets it, and
`ployz set web.entrypoint=…` replaces the image's `ENTRYPOINT` too.

Next: [give your app its variables](../services/variables.md).
