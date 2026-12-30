---
title: How builds work
description: Where Ployz builds your code, what it builds with, and what happens when a build fails.
---

A service you [add from GitHub](../deploy/github.md#add-a-service-from-a-repository) is built on
your own servers. When you push, one of them downloads that commit from GitHub, builds it into an
image, and hands it to the servers that run it. You need no registry and no CI. The build can read
the service's variables and secrets.

## What it builds with

With a `Dockerfile` in the service's folder, Ployz builds that. Without one, it works out the
language from your files and builds with Railpack. **Add from GitHub** says which it will be when you
pick the folder.

A `Dockerfile`'s base images come from their registries, and Railpack's from ghcr.io, so the server
that builds needs to [reach them](../servers/add-a-server.md).

## When a build fails

The version before keeps running, and the branch's other services wait too. Click the service on the
canvas: its panel says why. Push a fix, and it builds again.

## Build somewhere else

To build in your own CI, push the image to a registry and run it as a
[Docker image](../deploy/docker-image.md) service.

Next: [how much memory a build can use](build-resources-and-cache.md).
