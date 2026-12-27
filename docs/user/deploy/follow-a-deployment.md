---
title: Follow a deployment
description: See how a deploy went on each server, and clean up old replicas it left running.
---

Once you approve a deploy, your servers carry it out, and it finishes even if you close the tab.
To start one, see [Deploy your changes](deployments.md).

## When another deployment is running

An environment runs one deploy at a time on each server. A deploy that reaches a server another
deploy holds waits for it, then goes on. Two dashboard deploys that change the same service run in
the order you started them, so your last change is the one that stays.

## See how a deploy went

On the canvas, each service shows what runs now: **Running**, **Not running**, or **Not deployed**
for a new one. The environment's **History** lists, for each service, what each server started or
refused, newest first, with the version it ran. See
[History and rollback](history-and-rollback.md).

From the CLI, `ployz deploy` prints each step as it finishes, then what it deployed. See
[Follow a deploy](../cli/overview.md#follow-a-deploy).

## What each status means

A deploy leaves a service as it was when the service can't start yet: when its
[volume has no writer](../services/move-copy-or-restore-a-volume.md#when-a-volume-has-no-writer),
when its servers [don't run services](../services/scaling.md#give-servers-different-jobs) or are
[down](../services/scaling.md#when-a-server-goes-down), or when a service it depends on waits.
`ployz deploy` names what each waits on, and deploys the rest.

If a deploy fails, see
[My deploy failed partway](../troubleshooting/deployments.md#my-deploy-failed-partway).

## When old replicas are left running

A deploy stops the replicas it replaces. When it can't stop one, for example because its server
was cut off, it leaves it running and names it, the server and why:

```text
web copy 3f9c1e2a7b04 left running on web-2 (web-2 did not answer). The next full deploy cleans it up
```

A service that failed to deploy keeps its old replica too, since it may be the one serving.
`ployz deploy` also says whether each one still gets requests: one **no longer serving** gets none,
and one that **may still get requests** answers alongside the new version. To remove it, wait until
the server shows online on the **Servers** page, then run `ployz deploy`. A deploy of only some
services leaves it running.

Next: [deploy without downtime](zero-downtime.md).
