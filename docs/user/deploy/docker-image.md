---
title: Deploy a Docker image
description: Run any public or private image from Docker Hub, GitHub Container Registry or another registry.
---

Run a prebuilt image when your CI already builds one, or to run off-the-shelf software. Ployz
pulls the image onto your servers and runs it, with nothing to build.

## Add a service from an image

Before you deploy, find the port the image listens on, like 80 for nginx. A domain sends traffic
to its **Container port**, `80` unless you enter another. See [Domains](../services/domains.md).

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

Your servers run each image by digest. For a tag, such as `nginx:1.27`, a deploy asks the registry
for its digest and pins it, and the review shows it.

**Mixed servers.** If your servers mix x86 and ARM, the image needs both a `linux/amd64` and a
`linux/arm64` variant.

## Change the image or its tag

1. Open the service and change its **Image**.
2. Deploy the change.

## Ship a new version of your image

Every server runs the image the tag pointed to when the deploy started. Pushing a new image
deploys nothing until you deploy again:

- **Deploy**, in the dashboard or with `ployz deploy`, asks the registry again and runs the image
  the tag points to now. `ployz deploy` does this even with nothing staged.
- **Rolling back** runs the digest that version ran, and never asks the registry again. See
  [History and rollback](history-and-rollback.md).
- If the registry doesn't answer, a tag the service already runs keeps its image, with a warning
  that it wasn't checked. A new tag it can't pin fails the deploy, and nothing changes.

To keep a record of each release, give it its own tag, like `1.5.0` or the Git commit, and change
the service's **Image** to it. Deploying each new image pushed under a tag isn't available yet.

## Tags on your servers

Only the CLI connected to a server itself writes a tag like `nginx:1.27` there. Any other deploy
pulls by digest and leaves your tags alone.

## Use a private image

Save a login for the registry once, with a read-only token. Every server pulls with it, including
servers you add later:

```sh
# CLI-only for now
ployz registry login ghcr.io --username octo
```

Then name the image by its tag, like `ghcr.io/acme/web:1.4`. `ployz deploy` and `ployz update` look
the tag up with that login. The dashboard can't yet, so there name the image by digest, like
`ghcr.io/acme/web@sha256:…`.

The token is sealed on your computer, so Ployz Cloud can't read it. Run the command again to
replace it. `ployz registry logout ghcr.io` stops using it; running services stay up. Servers keep
old logins, sealed, so revoke the token too, also after removing a server you don't trust.

- **A registry that runs on Ployz** can't have a login. Ployz asks where an unknown one runs;
  scripts pass `--not-on-ployz`.
- **Amazon ECR** isn't supported.

## Override the start command

A service runs the image's own command. To run something else, such as a worker from the same
image, open the service, enter its **Start command** with one argument per line, like `npm`, `run` and
`worker`, then deploy the change.

The command goes to the image's `ENTRYPOINT` as its arguments, replacing only its `CMD`, so an
image like `postgres` still runs its own setup first. It runs without a shell, so variables like
`$PORT` stay as written. To use variables or chain commands, run a shell yourself, like `sh`,
`-c` and `npm run migrate && exec npm start`. Clear the command to go back to the image's own.

From the CLI, `ployz set web.command='npm run worker'` sets it, and
`ployz set web.entrypoint=…` replaces the image's `ENTRYPOINT` too.

Next: [give your app its variables](../services/variables.md).
