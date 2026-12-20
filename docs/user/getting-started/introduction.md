---
title: Introduction
description: What Ployz gives you, who it's for, what you need, what it costs and what you own.
---

Ployz gives you a platform like Railway or Heroku, with deploys, environments, databases and
https addresses, on Linux servers you own. Think of your servers as your own
small cloud: you tell Ployz what to run from the dashboard, and your servers run it.

```mermaid
flowchart LR
  you(["You"]) --> dashboard["Dashboard at ployz.dev"]
  dashboard -- deploys --> s1 & s2
  subgraph servers["Your servers"]
    s1["Server 1<br>web, worker"] <--> s2["Server 2<br>web, postgres"]
  end
  visitors(["Your visitors"]) -- https --> s1 & s2
```

## What you get

Ployz runs Docker images: one your CI builds, or off-the-shelf software. Templates add Nginx,
Redis, or Postgres with Adminer, in one step. Every server serves https itself, so there's no load
balancer to rent, and a service can run as several replicas across your servers. Each deploy is
signed: the dashboard's with your passkey, `ployz deploy`'s with your computer's device key, and a
push deploy under the rule you signed for it. Your servers check that signature before they run
anything.

Building straight from a GitHub repository, and deploying on every push, aren't in this release.
See [How builds work](../builds/overview.md).

## Who it's for

You have an app and want a platform's deploys, environments and dashboard, without paying a
platform for the servers. Or you already run a server by hand and miss having a platform.

You can invite your team to an organization as owners, admins or members. A volume lives on one
server; back it up to your own S3 bucket. If a server goes down, what ran only there stops until
it's back. Read the [Production checklist](../production-checklist.md) before you move real
users.

## What you need

- **A Linux server you can run commands on as root.** Any provider, a VM or bare metal, amd64
  or arm64. Ubuntu LTS, Debian 12–13 or Amazon Linux 2023 is best: there, your volumes get size
  limits. Other Linux distributions with systemd work without them. Ployz installs Docker if the server doesn't have it. See
  [Add a server](../servers/add-a-server.md).
- **A GitHub account.** You sign in with GitHub. An agent can start before you have one, in a sandbox you keep by signing in within a day. See
  [Try Ployz without an account](../account/try-without-an-account.md).

## What it costs

Ployz is free on your own servers, with as many servers, projects and custom domains as you
like. Your hosting provider bills you for the servers. See
[Organizations and billing](../account/organizations.md).

## What you own

Your apps and their data live on your servers. Deploys go through ployz.dev, but your apps keep
running if it's down or goes away. Their generated `ployz.app` addresses, and custom domains
that CNAME to them, rely on Ployz's DNS; custom domains with
[A records](../services/domains.md#point-dns-at-your-servers) pointing at your servers don't.

Ployz is Apache-2.0, and you can [run the dashboard yourself](../self-hosting.md). The code is at
[github.com/getployz/ployz](https://github.com/getployz/ployz).

**Next:** [deploy your first app](quick-start.md).
