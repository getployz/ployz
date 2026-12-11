---
title: Notifications
description: Track operational alerts in the top-bar Inbox, choose separate In-app and Email preferences per type, and turn off emails from the email itself.
---

Ployz Cloud alerts you when something needs attention — in the top-bar **Inbox** and by email. Click the bell icon (**Inbox**) in the top bar to view active and recently resolved notifications, or click your avatar at the bottom of the sidebar and choose **Account** to manage your preferences under **Notifications**. Your choices are yours alone, and they apply in every organization you belong to.

## Inbox

The top-bar **Inbox** holds two tabs:

- **Needs you**: pending agent approvals and servers waiting to join that you can approve.
- **Notifications**: operational alerts for your organizations, split into **Active** and **Resolved**.

Use the **Organization / All** toggle at the top of the **Notifications** tab to switch between the organization you are viewing and every organization you belong to. Click a notification to mark it read and jump straight to the affected service, deployment, or server. Click **Mark all read** to clear unread dots for the current scope.

The bell badge shows the combined count of items waiting on you and unread active notifications. It turns red when an unread outage or failure is active, and amber for warnings or approvals.

### Automatic and manual resolution

Active notifications resolve automatically once the underlying issue clears:

- **Uptime incidents**: resolve when the check recovers (or the service or domain is removed).
- **Failed GitHub deploys**: resolve on the next clean deploy covering that service or environment.
- **Failed upgrades**: one per server, replaced by each newer attempt; resolve on the next succeeded upgrade of that server (or when the server is removed or forgotten).
- **Crashed services**: collapse repeated crashes into one row with an updated count, and resolve after a one-hour quiet window with no new crashes or on the next clean deploy of that service.
- **Offline servers**: resolve when the server reconnects or sends a fresh heartbeat, or when the server is removed or forgotten. A server whose storage stopped answering resolves once it answers again.
- **Domains needing attention**: resolve when the domain becomes ready, or when the domain, service, or environment is removed.
- **Volume space**: open when disk usage reaches 90% and resolve once usage drops below 80%, or when the volume is removed.
- **Server disk space**: open when a server's disk reaches 90% and resolve once usage drops below 80%, or when the server is removed or forgotten.

Any organization member can also click **Resolve** on an active notification to move it to **Resolved** manually.

## Notification types and preferences

Each notification type has an **In-app** toggle, and every type but **Domains needing attention** also has a separate **Email** toggle. You can change them in **Account → Notifications** or from the preferences button inside the **Inbox** sheet:

- **Uptime incidents**: when a check goes down, and when it recovers. On hosted Cloud, an organization sends these once it has [Production](organizations.md#billing). Without it, Ployz still records the incident without alerting.
- **Failed GitHub deploys**: when a deploy from a push or pull request fails, or Cloud loses track of it partway. The alert names the service that failed and links to the logs. A deploy that leaves services [waiting](../deploy/deployments.md#follow-a-deployment) alerts too, naming each service and what it waits on. A deploy you start yourself doesn't alert.
- **Failed upgrades**: when a server upgrade, automatic or yours, fails, rolls back, stops reporting for 20 minutes, or can't start because the server was busy, offline or unreachable. A server that couldn't start is **In-app** only; the rest also email.
- **Crashed services**: when a service's replica exits with an error or runs out of memory. The alert names the service and the server, counts repeated crashes, and gives the last exit code. A service that keeps crashing sends at most one email an hour while updating its Inbox row in place. A stop, a restart, or a deploy you asked for doesn't alert. A [self-hosted](#on-a-self-hosted-ployz-cloud) Cloud emits these only with log shipping on.
- **Offline servers**: when a server goes offline in cluster gossip, stops answering Ployz Cloud, or misses observe heartbeats for more than five minutes, and when its storage stops answering.
- **Domains needing attention**: when a deployed domain fails DNS or TLS checks, or no Server takes its traffic. Staged domains never alert. **In-app** only (no **Email** toggle).
- **Volume space**: when a managed volume crosses 90% disk usage (escalating at 95%). To avoid alert flap, it stays active until usage drops below 80%.
- **Server disk space**: when a server's disk crosses 90% usage (escalating at 95%), checked every five minutes from the disk readings the server sends. It stays active until usage drops below 80%. A [self-hosted](#on-a-self-hosted-ployz-cloud) Cloud checks this only with the `observe` profile on.

**Offline servers**, **Volume space** and **Server disk space** email when an alert opens, not when it updates or resolves. A server or volume that keeps going down and coming back sends at most one email of a kind per clock hour, and its Inbox row still updates each time. An alert that resolves before its email goes out sends none.

Both **In-app** and **Email** start enabled where supported. Changes save immediately. Turning **In-app** off hides that type from your Inbox and excludes it from your badge count without affecting other members or your email setting.

From the CLI, `ployz account notifications` shows your email choices, and a flag per kind changes one:

```sh
ployz account notifications --crashes none
ployz account notifications --uptime email --deploys email --upgrades none
ployz account notifications --offline email --volumes email --disks none
```

An uptime email that couldn't go out within an hour of the check going down or recovering is skipped, not sent late.

## Turn an email off from the email

Every one of these emails ends with a **Turn off** link for its kind, such as **Turn off uptime emails**. Click it and email for that type is turned off with no sign-in. Your mail app's own Unsubscribe button does the same. Turning off email leaves **In-app** notifications enabled. To get the emails again, turn **Email** back on in **Account → Notifications** or the Inbox preferences view.

An invitation to an organization is sent once and has no **Turn off** link.

## On a self-hosted Ployz Cloud

In-app notifications in the **Inbox** work on a [self-hosted Ployz Cloud](../self-hosting.md#2-configure) even without email configured. Email toggles stay disabled until its operator sets up email, and the page says **Email isn't set up on this Cloud**. `ployz account notifications` refuses a change with the same words.

Crash and server disk space alerts also need the `observe` profile, which makes Cloud keep logs and metrics. Without it the **Crashed services** and **Server disk space** rows stay and say they need Cloud log shipping. Turn the profile on as [Keep logs and metrics in Cloud](../self-hosting.md#keep-logs-and-metrics-in-cloud-optional) describes, and a server's crashes alert you from then on.
