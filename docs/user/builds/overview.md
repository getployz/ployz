---
title: How builds work
description: Why builds from GitHub aren't in this release, and how to ship your code meanwhile.
---

Ployz builds a GitHub repository only under a deploy rule your passkey signs, and nothing in this
release signs one yet.

Builds on GitHub Actions will run on the runner your repository variable `PLOYZ_RUNNER` names, or
GitHub's own. The runner sees the service's build variables, so use one you trust.

Until then, build your image in your own CI or on your computer, push it to a registry, and run it
as a [Docker image](../deploy/docker-image.md) service. Each deploy runs the image your tag points
to then.
