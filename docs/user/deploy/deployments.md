---
title: Deploy your changes
description: Stage changes, review and deploy them with your passkey, discard them, and deploy from the CLI.
---

Nothing you change reaches your servers until you deploy it. Your edits pile up as staged
changes, like a draft, and **Deploy** makes your servers match. You approve each deploy with your
passkey, and your servers check that signature before they run anything.

## Connect to your servers

The dashboard reads your services straight from your servers. The first time you open an
environment in a visit, it asks you to **Connect to your servers**: approve this browser for 15
minutes with your passkey. It deploys only what you sign. A full page load asks again.

## Stage changes

Every change you make in the dashboard is staged at once, and your services keep running as they
were. A service with a staged change reads **Staged**, a new one **New**, and one you removed
**Removing**. The bottom bar counts them, like **Staged 3 changes**.

The dashboard and the `ployz` CLI share one draft per environment in Ployz Cloud, so a change you
stage with `ployz set` shows in the bottom bar, and anyone in your organization sees the same
draft. **Drafts** in the sidebar lists every environment's staged changes, and the proposals an
agent or a link offers: **Stage** takes one into the draft. An agent never stages on its own.

## Deploy your changes

1. In the bottom bar, click **Deploy**.
2. Read what your passkey signs: each change, every config file in full, and each image by the
   digest Ployz Cloud read from its registry.
3. Approve with your passkey. Each deploy asks once.

Your servers then run it, and it finishes even if you close the tab: Ployz Cloud carries out the
rollout, only with what you signed. A change staged after you opened the review, or that a
server that's down still needs, waits for the next deploy. If something can't deploy, such as an image whose digest Ployz Cloud couldn't read, the
review says so and nothing is signed.

### What a deploy ships

A deploy ships what you staged. A service that runs an image by tag, like `nginx:1.29-alpine`,
runs the image the tag points to now, by its digest. Everything else keeps running as it is. See
[Use a private image](docker-image.md#use-a-private-image) for images that need a login.

## When a deploy removes services

To remove a service, open it and click **Remove web**, then deploy. The review lists it as
removed, with its copies on every server. Its volumes keep their data.

## Discard changes

**Discard changes to web**, in a service's panel, drops that service's staged changes. **Discard**
in the bottom bar drops every staged change in the environment, including ones someone else
staged. A service you never deployed goes with it.

In the CLI, `ployz discard` drops every staged change and `ployz discard web` drops web's.

## Deploy from the CLI

`ployz diff` shows what's staged against what your servers run, and `ployz deploy` signs and ships
it with your approved device's key. `ployz deploy web` ships only web's staged changes. Every
deploy also moves tags to their newest image; `ployz update` does only that, and leaves what's
staged for later.

Before it signs staged changes, `ployz deploy` prints each one and asks:

```text
web (3f9a2c1d7b40) image: nginx:1.27-alpine → nginx:1.29-alpine
web (3f9a2c1d7b40) env.LOG_LEVEL: info → debug
web (3f9a2c1d7b40) env.SENTRY_DSN: (secret)
Sign and deploy these staged changes to shop--production?
```

A sealed value shows as `(secret)`, never its value. One this computer didn't seal shows as
`(secret, not sealed on this computer)`: someone else set it, so check you expected that change.
The question names the environment the signature is for: if it names another one, answer no.

- **Changes staged in Ployz Cloud need a person.** Anyone in your organization may have staged
  them, so a person at a terminal confirms them every time. `--yes` doesn't skip it,
  and a script or agent gets `Changes staged in Ployz Cloud deploy only after a person confirms them at a terminal; nothing was deployed.`
- **Without Ployz Cloud,** the CLI keeps your staged changes in a file on this computer, and only
  this computer deploys them. A script deploys them without asking when there's no terminal.
- **One deploy at a time.** If someone else is deploying the same environment, `ployz deploy` waits
  for them, then deploys.

To try one value without staging it, pass it to the deploy: `ployz deploy --image
web=nginx:1.29-alpine`, `--var web.LOG_LEVEL=debug` or `--start-command 'web=npm start'`.

## Good to know

- **Removing a device.** Versions only that device signed stop counting: a stopped container
  won't start again until a person deploys it again.
- **A review never shows a secret's value.** A replaced one ends in `(secret changed)`, even when
  the same value was sealed again. Set secrets yourself: in a service's **Variables**, or with
  `ployz set --secret`.
- **Your signature doesn't cover how many replicas run.** Replica counts and CPU and memory
  limits can change without a new signature, and so can placement, unless the service mounts a
  volume. That can stop or slow a service, but can't reach more of your data.

Next: [follow a deployment](follow-a-deployment.md).
