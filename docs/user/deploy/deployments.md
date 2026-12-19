---
title: Deploy your changes
description: Stage changes, review and deploy them with your passkey, discard them, and deploy from the CLI.
---

Nothing you change reaches your servers until you deploy it. Your edits pile up as staged
changes, like a draft, and **Deploy** makes your servers match. You approve each deploy with your
passkey, and your servers check that signature before they run anything.

<!-- TODO(PR-19): reconcile every label, prompt and screenshot on this page with the browser-direct dashboard. -->

## Stage changes

Every change you make in the dashboard is staged at once. Your services keep running as they
were. A staged field turns pink until you deploy it (hover it to see what's running now), and the
bottom bar counts your changes, like **3 changes**.

![The bottom bar with changes to deploy](../images/bottom-bar-changes.png)

Deleting a service is staged too. The dashboard and the `ployz` CLI share one draft per
environment in Ployz Cloud, so a change you stage with `ployz set` shows in the bottom bar, and
anyone in your organization sees the same draft. An agent never stages: it proposes changes, and
you take them into the draft.

## Deploy your changes

1. In the bottom bar, click **Details** to review each change.
2. Click **Deploy**.
3. Approve with your passkey. Each deploy asks once, for every service it changes.

![Details: each staged change, with Discard all and Deploy](../images/review-changes.png)

Your browser deploys straight to your servers, and the bar shows its progress, then **Live**.
Closing the tab doesn't stop a deploy you approved: Ployz Cloud finishes it, and only with what
you signed. If a server refuses, your changes stay staged and the message says why.

### What a deploy ships

A deploy ships what you staged. A service that runs an image by tag, like `nginx:1.29-alpine`,
also moves to the image the tag points to now, and your servers run it by that digest. Everything
else keeps running as it is.

## When a deploy removes services

A service you deleted is removed when you deploy, and the review lists it, like
`web (3f9a2c1d7b40): removed`. Its volumes keep their data.

## Discard changes

To drop one service's changes, open its **⋮** in Details and choose **Discard**. **Discard all**
drops every staged change in the environment, including ones someone else staged. A
service you never deployed goes with it.

In the CLI, `ployz discard` drops every staged change and `ployz discard web` drops web's.

## Deploy from the CLI

`ployz diff` shows what's staged against what your servers run, and `ployz deploy` signs and ships
it with your approved device's key. With nothing staged, `ployz deploy` still moves tags to their
newest image. `ployz deploy web` ships only web's staged changes.

Before it signs staged changes, `ployz deploy` prints each one and asks:

```text
web (3f9a2c1d7b40) image: nginx:1.27-alpine → nginx:1.29-alpine
web (3f9a2c1d7b40) env.LOG_LEVEL: info → debug
web (3f9a2c1d7b40) env.SENTRY_DSN: - → (secret)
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
- **Sealed values show by name.** A review never shows a sealed value, so whoever staged a change
  could swap one before you approve it. Stage secrets yourself with `ployz set --secret`.
- **Your signature doesn't cover how many replicas run.** Replica counts and CPU and memory
  limits can change without a new signature, and so can placement, unless the service mounts a
  volume. That can stop or slow a service, but can't reach more of your data.

Next: [follow a deployment](follow-a-deployment.md).
