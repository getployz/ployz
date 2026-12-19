---
title: Deploy your changes
description: Stage changes, review and deploy them, save or discard them, approve what your servers run, and confirm a deploy that deletes data.
---

Nothing you change in the dashboard reaches your servers until you deploy it. Your edits pile up
as staged changes, like a draft, and **Deploy** makes your servers match. Each deploy becomes a
deployment you can [follow](follow-a-deployment.md).

## Stage changes

Settings save as you change them, and config files when you click **Save**. Your services keep
running as they were. A staged field turns pink until you deploy it (hover it to see what's
running now), and the bottom bar counts your changes, like **3 changes**.

![The bottom bar with changes to deploy](../images/bottom-bar-changes.png)

Deleting a service, volume, variable or domain is staged too. The settings marked **takes effect
at once** in [Service settings](../reference/service-settings.md), such as **Auto-deploy** and
**Watch paths**, skip the draft, and discarding doesn't undo them.

## Deploy your changes

1. In the bottom bar, click **Details** to review each change. Add a **Message (optional)** if
   you like.
2. Click **Deploy changes**. **Deploy** in the bottom bar, or ⇧+Enter, deploys without opening
   Details.
3. If your servers need a signature, approve with your passkey. One prompt covers every service.

![Details: a message box, each staged change, and Discard all, Save only and Deploy changes](../images/review-changes.png)

When your changes hold something risky, such as losing data, removing a service, opening up
access, changing a sealed variable, your automatic deploy rule or a picked commit, **Deploy** in
the bar first grows to list just those lines, with **Confirm** and **Cancel**. **Deploy changes**
in Details is the approval itself. The bar then shows the deploy, like `Deploying web · 1 of 2`,
then **Live**. If it's refused, your changes stay staged and the message says why.

For 15 minutes after you use your passkey, that browser doesn't ask again; see
[This browser](../account/security.md#this-browser). A deploy that changes only replica
counts or CPU and memory limits needs no prompt, since your servers already have a signature
for that version. When the deploy also changes what your
[automatic deploy rule](github.md#approve-a-rule-for-deploys-on-push) approves, the same prompt
signs the rule.

Before it asks, Deploy stops and deploys nothing when:

- a service pulls a private tag: `web pulls a private tag. Write its image by digest (image@sha256:…).`
- a server runs an older Ployz: `Upgrade web-1 first. Its ployz can't check your passkey.`
- Ployz Cloud can't reach your servers: `Couldn't reach your servers. Try again.`, or
  `Couldn't reach web-1. Try again.`
- your servers don't trust your passkey: `Your servers don't trust your passkey yet.` **Open
  Security** shows how to [approve it](../account/security.md#passkeys-and-devices). Until then,
  [deploy from an approved device](#deploy-from-an-approved-device).
- someone changed the environment after you looked:
  `Your changes moved since you looked. Check them, then deploy again.`

### What a deploy ships

A deploy covers the whole environment, not only what you changed. Every GitHub service moves to
the newest commit on its Git branch, and if you've added or lost a server, replicas spread over
the servers you have now. Everything else keeps running as it is.

The dashboard's **Deploy** needs a staged change. To ship the same settings again, click
**Redeploy** on the newest deployment; see
[History and rollback](history-and-rollback.md#redeploy-or-cancel-a-deployment). To move GitHub
services to their branch's newest commit with nothing staged, run `ployz deploy`.

A secret that is **Not set** doesn't stop a deploy: the deploy leaves it out, with any variable
that references it, and warns. So does a
[reference](../services/variables.md#reference-another-services-variable) to a service or
variable that isn't there. The deployment's page names each one.

## When a deploy removes services

A deploy of the whole environment removes every service running there that the environment
doesn't hold: the ones you removed, and any other, such as one another tool started. Their
volumes and data stay. The deploy names each one, like `db: removed 1/1 (not in this
environment)`, and where destructive actions ask first, the review lists it, like **Removes
service extra2**.

To keep those other services, choose **Deploy, keep other services** in the bottom bar's **⋮**
menu, or run `ployz deploy --no-prune`. It still removes the services you removed.

- **Some servers don't answer.** The deploy still deploys but removes nothing else, and says
  `Prune skipped: not every Server answered`. A service you removed is still removed from the
  servers that answered; the next full deploy removes its replica on a server that was down, which
  may serve again until then.
- **A CI key can't remove services.** Its deploy is refused with
  `You can't destroy anything here, and this deploy removes extra2, running in this environment but not part of it. Deploy with --no-prune to keep them.`
  It's refused the same way when any server can't be checked. Its redeploy of a deploy that removed services is refused too, and names who can run it.
- **Deploying only some services never removes another.** `ployz deploy web` also ships the
  services `web` references, with their saved changes. After you remove `big`, `ployz deploy big`
  fails with `Service big is staged for removal; a full Deploy removes it`.

## Save without deploying

**Save only**, in Details, in the bottom bar's **⋮** menu or on **Deploy** while you hold Alt,
saves your changes and message as a version without deploying them. Your next deploy takes them
along, including one a push to GitHub starts. Changes you only staged stay behind. The CLI calls
this `ployz deploy --skip-deploy`.

When part of your latest saved version hasn't reached your servers, the bar shows **Save #4 not
deployed** with **Deploy**, or **Save #4 · its deploy ran nothing**, for example when its deploy
was refused.

## Discard changes

To drop one change, open its **⋮** in Details and choose **Discard**. **Discard all** in Details,
or **Discard all changes** in the bottom bar's **⋮** menu, returns everything to your latest
saved version, including a staged rollback. A discarded deletion comes back. A service or volume
you never deployed is deleted, after Ployz asks. A new service's image or repository can't be
discarded alone: discard the service.

In the CLI, `ployz discard` with no path drops every staged change in the environment, including
ones someone else or an agent staged, and lists each. It goes back to what is deployed, saved changes included, and names the command that brings
each back; `--target review` matches **Discard all**. Pass a path, like
`ployz discard web.env.KEY`, to drop one change.

## Confirm a deploy that deletes data

When a deploy would delete a volume's data, like a deleted volume or database, a removed mirror or
an old copy a move replaces, **Deletes data** lists what goes. When it makes a mirror the primary
because the primary's server isn't answering, it reads **Data loss**: writes after the mirror's
last refresh are lost. Type your `project/environment`, like `my-app/production`, and click
**Deploy**. If you didn't mean it, cancel, then discard the change.

**Save only** asks the same way, under **Next deploy deletes data**. Your yes is saved with the
change, so the next deploy deletes that data without asking, including one a Git push starts.
`ployz deploy web` with a deleted volume staged asks too, and keeps the data until your next full
deploy.

Ployz asks again if what it would delete changed since you said yes. A Git push can't ask, so it
keeps the data, and your next deploy asks. If Ployz can't check a server for that data, the
deploy is refused, deletes nothing and names the server; try again once it answers.

## Deploy from an approved device

The dashboard can't sign with a device key. On an
[approved device](../servers/devices-and-keys.md#what-needs-an-approved-device), `ployz deploy`
prints what changes for each service and asks before it signs with your device key. Your servers
run a service that opens a sealed value, mounts a volume, pulls its image with a login or reaches
its server only from a version an approved device, your passkey or an
[automatic deploy rule](github.md#approve-a-rule-for-deploys-on-push) signed.

```text
! web     acme.com  Ployz login  on → off
! web     Variables  sealed ~SENTRY_DSN  ~LOG_LEVEL
  web     Image  nginx:1.27-alpine → nginx:1.29-alpine  65645c7
Add --show-signed to see every detail and the exact text your key signs.
Deploy web to shop-production? [y/N]
```

Lines marked `!` can lose data or open up access, and come first. Variables show by name, never
their value. The question names the environment the signature is for: if it names another one,
answer no. When a service would mount data other than what you last approved, or existing data
for the first time, it prints that mount and asks `Use the data marked above?` first.

- **Images run by digest.** `ployz deploy` reads a public tag's digest and signs it, so a tag
  pushed again runs only after you deploy again. A private tag needs its digest written:
  `ployz set 'web.image=ghcr.io/acme/web@sha256:…'`. For servers that mix x86 and ARM, use the
  multi-arch index digest.
- **No terminal.** A script on your device adds `--yes`, which signs everything the deploy ships,
  as Ployz Cloud planned it, without anyone reading it. Without `--yes` it signs nothing and exits
  4; see [Wait for a person's yes](../cli/overview.md#wait-for-a-persons-yes).
- **No device key.** `ployz deploy` prints a link where you approve with your passkey; see
  [Deploy without a key](../cli/overview.md#deploy-without-a-key).

Ployz Cloud refuses a deploy nothing signed before it queues, like
`Nothing signed what web would run now, so no server would start it. Nothing was deployed.`

## Deploy from CI with a key

A CI key ships a new image, variables and start command of a version a person approved. Make it
on your approved device with `ployz key add --ci --env production`; see
[Add a CI or agent key](../servers/devices-and-keys.md#add-a-ci-or-agent-key). Store the
`PLOYZ_KEY=...` it prints once as a CI secret. The key also signs in to Ployz Cloud, so CI needs
nothing else:

```yaml
# GitHub Actions
- run: ployz deploy web --image web=ghcr.io/acme/web:${{ github.sha }} --var web.APP_VERSION=${{ github.sha }}
  env:
    PLOYZ_KEY: ${{ secrets.PLOYZ_KEY }}
```

Each deploy starts from the last version a person approved and changes only what `--image`,
`--var` and `--start-command` name. So:

- A service that runs a tag needs `--image` in every deploy.
- Name every variable and start command the key changed since a person last approved, as a job
  that runs the same command does. Leaving one out stops the deploy.
- Any other staged change, in any service, volume or config, stops the deploy before it signs.
  Deploy it from a device, or discard it with the command the error names, which drops it for
  everyone.
- A service built from source, or never deployed by a person, has no version to start from.
  Switch it to an image, then deploy it once on a device.

What the flags name is saved to the service's settings once the deploy is sent, even if it's then
refused, and your next deploy ships it.

## After a server upgrade, deploy each unsigned service once

Servers upgraded from 0.3, or from 0.4.0-beta.2 or earlier, keep running what they ran, but the
next deploy of each service needs a signature, even one that only scales it down. Upgrade every
server first, then `ployz` on your devices. Deploy each environment once, with **Deploy** or
`ployz deploy`. That deploy restarts every service once, including ones with a volume.

A volume made before 0.4 also needs one deploy over SSH from an approved device:

- For one server, run `ployz deploy --connect ssh://root@<server>` and answer `y` to
  `Use the data marked above?`. For several, deploy with a [context](../cli/overview.md) that
  lists every server's connection: one `--connect` reaches only that host.
- The deploy records where the volume's data began only when every server answers and the
  containers using it run on one server. Until then the volume works but can't move.

## Good to know

- **Removing a device.** Versions only that device signed stop counting: a stopped container
  won't start again from the dashboard, and CI deploys built on them stop, until a person deploys
  again.
- **Sealed values show by name.** An approval never shows a sealed value, so Ployz Cloud could
  replace one before a deploy you approve.
- **Your signature doesn't cover how many replicas run.** Replica counts and CPU and memory
  limits can change without a new signature, and so can placement, unless the service mounts a
  volume or reaches its server. That can stop or slow a service, but can't reach more of your data.

Next: [follow a deployment](follow-a-deployment.md).
