---
title: Deploy a Docker image
description: Run any image from Docker Hub, GitHub Container Registry or another registry, public or private.
---

Run a prebuilt image when your CI already builds one, or to run off-the-shelf software. Ployz
pulls the image onto your servers and runs it, with nothing to build.

## Add a service from an image

Before you deploy, find the port the image listens on, like 80 for nginx. Ployz sends traffic
to the port in the service's `PORT` variable, `8080` unless you set it, so give it the image's
port: on the domain, or as a `PORT` [variable](../services/variables.md). If you miss it and the
image declares the ports it listens on, the deploy warns and names them. See [Domains](../services/domains.md).

1. Open your project and click **Create**, then **Docker image**.
2. Enter the image, such as `nginx:1.27`, and click **Continue**. For a private image, add its
   [credentials](#use-a-private-image) next.
3. If it should be public, open the service's **Settings → Networking**, click
   [**Generate Domain**](../services/domains.md#generate-a-domain), and enter the image's port
   in **Port**.
4. Click **Deploy** in the bottom bar.

![The Docker Image picker with traefik/whoami typed and its Docker Hub link](../images/service-source-image.png)

Write the image the way `docker pull` takes it. Without a tag, Ployz uses `latest`.

| Registry | Example |
| --- | --- |
| Docker Hub | `nginx:1.27`, `acme/web:1.4.0` |
| GitHub Container Registry | `ghcr.io/acme/web:1.4.0` |
| Any other registry | `quay.io/acme/web:1.4.0`, `registry.gitlab.com/acme/web:1.4.0` |
| A pinned digest | `ghcr.io/acme/web@sha256:…` |

Your servers run each image by digest. For a tag on a public registry, such as `nginx:1.27`, a
deploy asks the registry for the tag's digest and pins it. An image the registry won't show
without credentials needs the digest written, such as `ghcr.io/acme/web@sha256:…`.

**Mixed servers.** If your servers mix x86 and ARM, the image needs both a `linux/amd64` and a
`linux/arm64` variant.

## Change the image or its tag

1. Open the service and go to **Settings → Source**.
2. Click the pencil next to **Container image**, enter the new image and click **Continue**.
3. Deploy the change.

## Ship a new version of your image

Each deploy pins every tag on a public registry, such as `latest`, to the digest the tag points to
when the deploy starts. Every server runs that one image, even if you push a new one under the same
tag while it deploys. Pushing a new image deploys nothing until you deploy again, unless the
service [follows its tag](#deploy-each-new-image-of-a-tag):

- **Deploy**, in the dashboard or with `ployz deploy`, asks the registry again and runs the image
  the tag points to now. `ployz deploy` does this even with nothing staged.
- **Rolling back** runs the digest that version ran, and never asks the registry again. See
  [History and rollback](history-and-rollback.md).
- If the registry doesn't answer, a tag the service already runs keeps its image, with a warning
  that it wasn't checked. A new tag it can't pin fails the deploy, and nothing changes.
- A private image needs its digest written, such as `ghcr.io/acme/web@sha256:…`.

To keep a record of each release, give it its own tag, like `1.5.0` or the Git commit, and change
**Container image** to it. For a private image, write the new digest.

### Deploy each new image of a tag

<!-- TODO(PR-19): reconcile the Auto-update toggle and how its rule is signed with the browser-direct dashboard. -->

Turn on **Auto-update** in the service's **Settings → Source** to deploy each new image pushed
under its tag, such as `ghcr.io/acme/web:latest`. Your next deploy's passkey prompt signs an
automatic deploy rule for the image's repository, and the review says
`Auto-deploys every image pushed to ghcr.io/acme/web`: the rule trusts whoever can push to that
repository, under any tag.

From then on, Ployz Cloud checks the tag every 5 minutes and deploys the new image's digest to
the servers that run the service. Each server checks that the digest comes from the rule's
repository before it runs it. A service with no rule never follows its tag on its own.

- **One rule per repository.** An environment keeps one rule for each image repository and each
  Git branch, so images from `ghcr.io/acme/web` and pushes to `main` each deploy under their own.
- **Not every registry.** Images from `localhost`, an IP address or a Ployz host can't follow a
  tag under a rule.

## Tags on your servers

Only you write a tag like `nginx:1.27` on a server, from the CLI connected to that server itself:
over SSH, on the server, or as an approved device. A deploy from Ployz Cloud, or one that reaches
a server through another, pulls the image on that server by digest and runs it without writing
the tag. A tag on a server names only what you put there.

On a server other than the one you connect to, a deploy pulls a tag from its registry, even when
another server already holds the image. A `pull: never` deploy there runs only an image that
server pulled itself since Ployz last started on it.

A Ployz Cloud or CLI older than this release asks a server to store an image under its tag, and
an upgraded server refuses as unsupported. Its deploy onto that server fails when another server
holds the image, naming `ployz.image.pull-from-machine.v1`. Otherwise it deploys without the
warning about ports the image exposes. Upgrade it.

## Use a private image

1. Open the service and go to **Settings → Source**.
2. Under **Registry credentials**, click **Add credentials**.
3. Fill in what the form asks for your registry, and save it.
4. Deploy the change.

| Registry | What to enter |
| --- | --- |
| Docker Hub | Your Docker ID and a personal access token |
| GitHub Container Registry | Your GitHub username and a personal access token with the `read:packages` scope |
| GitLab Container Registry | Your username and a token with the `read_registry` scope |
| Quay.io | A robot username (`namespace+robotname`) and its token |
| Google Artifact Registry | A service account's JSON key |
| AWS ECR Public | A token from `aws ecr-public get-login-password --region us-east-1` |
| Any other registry | A username and a password or token |

<!-- screenshot: the Registry credentials row showing "Docker Hub · docker.io" -->

Your browser seals the credentials for the image's registry before they leave it, so Ployz Cloud
can't read them. Your servers use them only to pull from that registry. The **Registry
credentials** row shows the provider and registry, like **Docker Hub · docker.io**. To replace
them, click the pencil. A new secret takes effect at once, not as a staged change, and Discard
can't bring the old one back. **Disconnect** stops using credentials from your next deploy, and
**Restore** undoes it until then.

If you move the image to another registry, enter its credentials again.

A server refuses to send credentials where they could leak, and the deploy fails at pull:

- Docker on the server reaches the registry without TLS, such as an entry in
  `insecure-registries`.
- The image is on Docker Hub and Docker on the server pulls through a registry mirror.
- The image name spells its registry with a capital letter, like `GHCR.io/acme/web`. Write it in
  lowercase.

An expired token fails the next pull. Use a long-lived token where your registry offers one.
ECR Public tokens are short-lived, so replace the secret before each deploy.

## Override the start command

A service runs the image's own command. To run something else, such as a worker from the same
image:

1. Open the service and go to **Settings → Deploy**.
2. Click **Start command** and enter the command, like `npm run worker`.
3. Deploy the change.

The start command goes to the image's `ENTRYPOINT` as its arguments, replacing only its `CMD`, so
an image like `postgres` still runs its own setup first: `postgres -c shared_buffers=256MB` works
as written. To run something else entirely, click the menu before the command and pick
**Replace entrypoint**. Either way it runs without a shell, so it works on images that have none:

- Quotes group words, and a backslash escapes the next character.
- Variables like `$PORT` stay as written. Ployz doesn't expand them.
- The command ends at the first `;`, `&`, `|`, `<` or `>` outside quotes. In
  `npm run migrate && npm start`, only `npm run migrate` runs.

To use variables or chain commands, replace the entrypoint and run a shell yourself, like
`sh -c 'npm run migrate && exec npm start --port "$PORT"'`. Clear the field to go back to the
image's own command.

Services that set a start command before **Replace entrypoint** existed keep replacing the
entrypoint.

Next: [give your app its variables](../services/variables.md).
