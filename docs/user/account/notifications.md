---
title: Notifications
description: Choose which emails Ployz Cloud sends you, and turn one off from the email itself.
---

Ployz Cloud can email you when something needs you. Click your avatar at the bottom of the
sidebar and choose **Account**, then pick under **Notifications** which emails you get. Your choices are yours alone, and they apply in
every organization you belong to.

Each kind of email has a row, set to **Email** or **None**:

- **Uptime incidents**: when a check goes down, and when it recovers. An Organization sends these
  once it has [Production](organizations.md#billing). Without it, Ployz still records the
  incident and sends no email.
- **Failed GitHub deploys**: when a deploy from a push or pull request fails, or Cloud loses
  track of it partway. The email names the service that failed and the commit GitHub deployed
  when it can tell, and links to the logs. A deploy that leaves services
  [waiting](../deploy/deployments.md#follow-a-deployment) sends one too, naming each service and what
  it waits on. A deploy you start yourself doesn't send one.
- **Failed automatic upgrades**: when an automatic server upgrade fails.
- **Crashed services**: when a service's replica exits with an error or runs out of memory. The
  email names the service and the Server, says how many times it crashed, and gives the last
  exit code. A service that keeps crashing sends at most one email an hour, with the crashes since
  the last one counted in. A stop, a restart or a Deploy you asked for doesn't send one. A
  [self-hosted](#on-a-self-hosted-ployz-cloud) Cloud sends these only with log shipping on.

Everything starts at **Email**. A change saves as you pick it.

From the CLI, `ployz account notifications` shows your choices, and a flag per kind changes one:

```sh
ployz account notifications --crashes none
ployz account notifications --uptime email --deploys email --upgrades none
```

Ployz Cloud sends all four kinds. An uptime email that couldn't go out within an hour of the
check going down or recovering is skipped, not sent late.

## Turn an email off from the email

Every one of these emails ends with a **Turn off** link for its kind, such as **Turn off uptime emails**.
Click it and that row is set to **None**, with no sign-in. Your mail app's own Unsubscribe button does the same. To get the
emails again, set the row back to **Email** on the Account page.

An invitation to an organization is sent once and has no **Turn off** link.

## On a self-hosted Ployz Cloud

A [self-hosted Ployz Cloud](../self-hosting.md#2-configure) sends email only once its operator
sets it up. Until then the rows show your choices but can't be changed, and the page says
**Email isn't set up on this Cloud**. `ployz account notifications` refuses a change with the same words.

Crash emails also need the `observe` profile, which makes Cloud keep logs. Without it the
**Crashed services** row stays and says **Crash emails need Cloud log shipping**. Turn the
profile on as [Keep logs and metrics in Cloud](../self-hosting.md#keep-logs-and-metrics-in-cloud-optional)
describes, and a server's crashes email you from then on.
