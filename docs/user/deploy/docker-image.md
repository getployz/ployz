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

For a service that [reaches your data](deployments.md#deploy-from-an-approved-device), your
servers run only an image pinned by digest, deployed with `ployz deploy` from an
[approved device](../servers/manage-servers.md#what-needs-an-approved-device). For a tag on a public
registry, such as `nginx:1.27`, `ployz deploy` asks the registry for the
tag's digest and pins it for you. An image the registry won't show without credentials needs
the digest written, such as `ghcr.io/acme/web@sha256:…`. See
[Deploy from an approved device](deployments.md#deploy-from-an-approved-device).

**Mixed servers.** If your servers mix x86 and ARM, the image needs both a `linux/amd64` and a
`linux/arm64` variant.

## Change the image or its tag

1. Open the service and go to **Settings → Source**.
2. Click the pencil next to **Container image**, enter the new image and click **Continue**.
3. Deploy the change.

## Ship a new version of your image

Each deploy pins every tag on a public registry, such as `latest`, to the digest the tag points to
when the deploy starts. Every server runs that one image, even if you push a new one under the same
tag while it deploys. Saved settings keep the tag. Unless the service
[follows its tag](#deploy-each-new-image-of-a-tag), pushing a new image deploys nothing until you
deploy again:

- **Deploy**, in the dashboard or with `ployz deploy`, asks the registry again and runs the image the
  tag points to now, unless you staged an update: then it runs the digest you picked. When a service can reuse a signed version, a dashboard deploy keeps that
  version's image.
- **Redeploy**, **Roll back**, a retry, a drain and a move run the digest that deployment pinned. They
  never ask the registry again. See [History and rollback](history-and-rollback.md).
- If the registry doesn't answer when a deploy pins a tag, the deploy fails and nothing changes.
- A private image runs as written. Write it by digest to pin it.

When a tag points to a newer image than the one running and **Auto-update** is off, the service's
card says **Update available**, its panel shows **Update available** with the running and newest
digests, and `ployz status` lists it:

```text
$ ployz status
...
web = Update available: 1a2b3c4 → 9f8e7d6
next: ployz update web
```

An update is only information until you take it. **Update** in the panel, or `ployz update web`,
stages the newest digest as a change, like any other setting: **Details** shows it as
`Image 1a2b3c4 → 9f8e7d6`, and **Discard** drops it. Your next **Deploy** runs that digest and
signs it as the version, while the service's image stays the tag. Changing the image drops a
staged update, and so does a newer image running by then.

`ployz deploy web --latest` still deploys the last saved settings with the image the tag points to
now, and leaves changes you staged staged.

To run an older image of the same repository, deploy the service at its digest. It ships the last
saved settings too, and its settings keep the tag, so the next deploy runs the tag's latest image
again:

```sh
ployz deploy web --at sha256:…
```

Both run only services that a registry rule covers. For any other, change **Container image** and
deploy it as usual, so you approve the image.

To keep a record of each release, give it its own tag, like `1.5.0` or the Git commit, and change
**Container image** to it. For a private image, write the new digest. Doing that from your CI after it pushes the image is CLI-only:

```sh
# In CI, with a CI key in PLOYZ_KEY
ployz deploy web --image web=ghcr.io/acme/web:1.5.0
```

With more than one project, or to deploy to an environment other than the default, add
`--project` and `--env` to both commands. See
[Deploy from CI](../cli/overview.md#deploy-from-ci) to make the key.

### Deploy each new image of a tag

Turn on **Auto-update** in the service's **Settings → Source** to deploy each new image pushed
under its tag, such as `ghcr.io/acme/web:latest`, on a public registry. Within about five minutes
of a push, Ployz deploys the environment's saved state with that service pinned to the new
image's digest. Turning Auto-update on deploys nothing by itself, and Auto-update ignores an update
you staged.

A service with no volume and no secrets follows its tag right away. When your servers need an
[approved device](../servers/manage-servers.md#what-needs-an-approved-device), a service that
reaches a volume or a secret follows its tag only under a rule for its repository. Until it has
one, Auto-update says **Starts with your next deploy.** and the bottom bar offers **Deploy** even
with nothing to save. That deploy's passkey prompt signs the rule, and the sheet says
`Auto-deploys every image pushed to ghcr.io/acme/web`: the rule trusts whoever can push to that
repository, under any tag.

### Deploy every image pushed to a repository

When your servers need an approved device, a deploy whose service reaches a volume or a secret asks
for your passkey each time. A rule for an image's repository covers every image pushed to it. Your
passkey signs that repository and the service's settings with your next deploy after you turn on
**Auto-update**. `ployz deploy` never signs it.

After that, a deploy that names a new digest from that repository runs with no prompt, CI included:

```sh
ployz set 'web.image=ghcr.io/acme/web@sha256:…'
ployz deploy web
```

Each server pulls that digest from the registry itself, with the service's
[saved login](#use-a-private-image), and runs only what it pulled. A copy already on the server
never stands in. A server refuses an image from another repository, one named by tag, and one the
registry serves different content for. A tag still asks for your passkey.

A service's pre-deploy command runs once for each image under one rule. If a deploy fails after
that command ran, deploying the same image again is refused: push a new image, or deploy it from an
approved device.

A server needs to reach the registry whenever it creates a container under the rule, including when
it takes over containers from a server that left. After a change to a setting the rule covers,
new images wait for your next deploy, which signs the rule again. The newest image shows on the
canvas as an update, and Auto-update says **New images wait for your next deploy.**

An environment keeps one rule for each repository and branch, so images from `ghcr.io/acme/web`
and pushes to `main` can each deploy under their own rule. A service stands under one rule at a
time: signing it under another rule takes it off the first, and the sheet says so. In
**Settings**, click the environment: **Automatic deploys** lists each rule, with **Revoke** for each, and
`ployz github rule ls` lists them from a terminal. `ployz github rule end --image ghcr.io/acme/web`
revokes one with this device's key. Revoking one leaves the others deploying. Images from `localhost`, an IP address or a Ployz host can't
auto-deploy under a rule. Servers older than this release refuse a deploy under the rule and
say to upgrade them.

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
**Restore** undoes it until then. From the CLI,
`ployz set web.registryCredential --secret --username octo` seals a token and its username the
same way. At a terminal the CLI shows the registry Ployz Cloud names for the
service and asks you to confirm it. A script names it with `--registry ghcr.io`. If the
same command sets the image, the token is sealed for that image's registry.

If you move the image to another registry, enter its credentials again.

> [!IMPORTANT]
> Credentials saved before this release are deleted when Ployz Cloud upgrades, since Cloud could
> read them. Revoke every older token at your registry. Update `ployz` before you enter a new
> token from the CLI, since an older CLI sends it unsealed. Then enter a new one. A Deployment made
> before the upgrade has no credentials to redeploy with, so deploy again instead.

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
**Replace entrypoint**. In the CLI, set `replaceEntrypoint`:

```sh
ployz set worker.replaceEntrypoint=true
```

Either way it runs without a shell, so it works on images that have none:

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
