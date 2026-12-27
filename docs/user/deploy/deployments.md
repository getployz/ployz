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

1. To see what changes, click **Details** in the bottom bar. Open a service's line for everything
   your passkey signs.
2. Click **Deploy** and approve with your passkey. If something needs a look, such as a conflict or
   a service that will be able to read another's secrets, **Deploy** opens **Details** first.

Your servers then run it, even if you close the tab: Ployz Cloud does only what you signed. A
change leaves the draft once every server that needs it runs it, whoever deployed it. If a deploy is
refused or stops, its changes stay staged and the bottom bar says why.

### What a deploy ships

It ships what you staged and the newest image of each tag. `ployz deploy` also puts
replicas [on a server you added](../services/scaling.md#add-a-server) and
[replaces lost ones](../services/scaling.md#when-a-server-goes-down), running the pre-deploy
command again. Some images [need a login](docker-image.md#use-a-private-image).

## When a deploy removes services

To remove a service, open it and click **Remove web**, then deploy. Its volumes keep
their data.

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

Before signing staged changes, `ployz deploy` prints each and asks:

```text
web (3f9a2c1d7b40) image: nginx:1.27-alpine → nginx:1.29-alpine
web (3f9a2c1d7b40) env.DB_PASSWORD: - → (secret)
web (3f9a2c1d7b40) reads db's secrets: DB_PASSWORD
Sign and deploy these staged changes to shop--production?
```

A sealed value shows as `(secret)`, or `(secret, not sealed on this computer)` when someone else set
it. A line names each service whose secrets a change opens, or says a silent server may
run it. Answer no if you didn't expect a change, or the question names another environment.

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
