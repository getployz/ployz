---
title: How builds work
description: Why builds from GitHub aren't in this release, and how to ship your code meanwhile.
---

Ployz builds your app from its GitHub repository only under an automatic deploy rule that your
passkey signs. Your servers check every build against that rule, so nobody else can build or run
code on them. A build on GitHub Actions can use any runner: set the repository variable
`PLOYZ_RUNNER` to its label, or leave it unset for GitHub's own. The runner sees the service's
build variables, so use one you trust.

Nothing in this release signs a rule yet, so your servers build nothing.

Until then, build your image where you build today, such as in GitHub Actions or on your
computer, push it to a registry, and run it as a [Docker image](../deploy/docker-image.md)
service. Each deploy runs the image your tag points to then.

Next: [deploy a Docker image](../deploy/docker-image.md).
