---
title: Follow a deployment
description: Watch a deployment run, read its page and status, and clean up old replicas it left running.
---

Each deploy becomes a deployment with its own page: which services it shipped, how far each got on
each server, and their logs. To start one, see [Deploy your changes](deployments.md).

## When another deployment is running

An environment runs one deployment at a time. While one runs, **Deploy** reads **Deploy next**
and yours waits as **Queued**. If you deploy again while one is waiting, the newest takes its
place, and the one it replaced reads **Superseded**. On the canvas, **Deploying** shows only on
the services the running deployment restarts.

A deploy started outside that queue can still reach a service after a newer deploy did. It fails
for that service and leaves the newer version serving; see
[A newer deploy is already serving](../troubleshooting/deployments.md#a-newer-deploy-is-already-serving).

## Watch a deployment

1. Watch the bottom bar while the deployment runs. When it ends, the bar shows **Live** for a few
   seconds, or **Failed** until you dismiss it, even after a reload.
2. Click **Logs** in the bar, or open **Deployments → Runs** in the sidebar. **Runs** lists every
   deployment, newest first. **All services** narrows it to one service.
3. On the deployment's page, click a card to see each server's progress and its
   [logs](../observe/logs.md).

![A failed deployment: its cards, with the failed service's servers and logs](../images/deployment-run.png)

The page shows the deployment's status, who started it and, if it failed, the reason under the
header. Below are cards for each build, service, volume and config it touched, left to right in
the order they deploy. A build's card shows the build output, and a service's card what its new
containers printed. A failed deployment opens on the card that failed.

To cancel a running deployment, or ship one again, see
[Redeploy or cancel a deployment](history-and-rollback.md#redeploy-or-cancel-a-deployment). To
follow deployments from the CLI, see
[Follow and inspect deployments](../cli/overview.md#follow-and-inspect-deployments).

## What each status means

| Status | What it means |
| --- | --- |
| **Waiting for CI** | Held until the push's checks pass. See [Wait for CI](github.md#wait-for-ci). |
| **CI failed** | A check failed, so the commit doesn't deploy. |
| **Queued** | Waiting for another deployment, or for GitHub Actions to build it. |
| **Preparing** | Started: Ployz builds and plans it. |
| **Deploying** | Rolling out. |
| **Deployed** | Every change it could make applied. |
| **Deployed, 2 waiting** | Two services have something that can't start yet, and were left as they were. Deploy again once the cause is fixed. |
| **Nothing deployed, 2 waiting** | The only services with changes waited, so nothing changed on your servers. |
| **Failed** | Something stopped it. A service that already switched to its new replicas reads **Deployed**. |
| **Cancelling** | A cancel is on its way. |
| **Cancelled** | Someone cancelled it. |
| **Superseded** | A newer deployment took its place while it was queued. |
| **Unknown** | Ployz can't tell what applied. Redeploy it. |

The deployment says what each waiting service waits on. A whole service waits when it mounts a
[volume with no writer](../services/volumes.md#when-a-volume-has-no-writer), when its servers
[don't run services](../services/scaling.md#give-servers-different-jobs) or are
[down](../services/scaling.md#when-a-server-goes-down), when its [region](../services/regions.md)
has no server or doesn't hold its volume, or when a service it depends on waits. A service with
counts in several regions can deploy in some while
[another region's replicas wait](../services/regions.md#when-no-server-is-in-the-region).

Each card also has a status:

- **Not attempted**: the service never started, because it waited or a service it depends on
  failed.
- **Removed**: a service you removed. When a server that may run it was down, the deployment
  names that server, and your next full deploy removes the replica there.
- **Cancelled**: your cancel stopped its work. Work that failed on its own still reads **Failed**,
  even in a cancelled deployment.
- **Interrupted**: the deployment lost its runner, because another deployment took the environment
  over or the runner stopped reporting. The deployment then reads **Unknown**. A build that reads
  **Interrupted** may not have failed: deploy again to build it.

If a deployment fails, see
[My deploy failed partway](../troubleshooting/deployments.md#my-deploy-failed-partway).

## When old replicas are left running

A deployment stops the replicas it replaces. When it can't stop one, for example because its
server was cut off, it leaves it running and names it, the server and why:

```text
web copy 3f9c1e2a7b04 left running on web-2 (web-2 did not answer). The next full deploy cleans it up
```

A service that failed to deploy keeps its old replica too, since it may be the one serving.
`ployz deploy` also says whether each one still gets requests: one **no longer serving** gets none,
and one that **may still get requests** answers alongside the new version. To remove it, wait until
the server shows online on the **Servers** page, then deploy the whole environment: click
**Redeploy** on the newest deployment. A deploy of only some services, including a Git push that
doesn't ship that service, leaves it running.

Next: [deploy without downtime](zero-downtime.md).
