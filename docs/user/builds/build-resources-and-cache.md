---
title: Build resources and cache
description: How much memory a build can use, and how to free the disk space its cache takes.
---

A server keeps a cache of the builds it ran, in Docker. Builds from GitHub aren't in this release
(see [How builds work](overview.md)), so a server's cache holds only builds from an earlier
release.

## Memory a build can use

A build can use up to three quarters of its server's memory, such as 6 GB of 8 GB. One that needs
more fails and says it ran out of memory. If the whole server runs out, Linux stops the build
before your services. To pick another limit, set it in bytes in `~/.ployz/build.yaml`, in the
home of the user Ployz runs as. The next build uses it:

```yaml
memory_bytes: 4294967296
```

The limit is per build, so builds running at once on one server can use more together. If a build
runs out, run fewer parallel jobs in it, such as `cargo build --jobs 2`, raise the limit, or use
a bigger server.

## Free up disk space

The build cache makes builds faster. To free its space and start from an empty cache, run this
on the server as root when it isn't building:

```sh
ployz server build-cache-clear
```

It keeps your images and everything else in Docker.

Ployz names its build containers `buildx_buildkit_ployz-…` and `ployz-…-railpack`, `-prepare` or
`-assemble`. Ployz counts a container with one of those names as its own only when its image is
exactly the one Ployz uses under that name, listed below, and it has the environment variable
`PLOYZ_BUILD_OWNER` exactly once, set to the ID of the server user Ployz runs as. Ployz sets
that variable on every build container it creates. Ployz never builds in or removes any other
container with one of those names. The cache clear names such a container so you can remove or
rename it. A Build that would need the name moves to another build slot, except when Ployz kept
that slot's worker running after an earlier Build. Then the Build stops, with an error naming
the container.

Ployz acts on a build container by its Docker ID, read when it checked the container is its own,
never by its name. If another container takes the name meanwhile, Ployz leaves it alone. A
worker that Ployz kept running after a Build is the exact container that Build ran on.

Ployz versions before `PLOYZ_BUILD_OWNER` didn't set it. Ployz counts a container that has no
`PLOYZ_BUILD_OWNER` at all as its own when one of these is true:

- It's named `buildx_buildkit_ployz-…`, its image is exactly `moby/buildkit:v0.26.2` or
  `moby/buildkit:v0.26.2@sha256:de10faf919fc71ba4eb1dd7bd6449566d012b0c9436b1c61bfee21d621b009aa`,
  and it has the environment variable `BUILDKIT_SETUP_CGROUPV2_ROOT`, which Docker Buildx sets
  on the builders it starts.
- It's named `ployz-…-railpack` and its image is exactly
  `ghcr.io/railwayapp/railpack-frontend@sha256:db24dc37640b6887c3d455b40876ea30f75182964479670cba6e4cde7ffef103`.
- It's named `ployz-…-prepare` and its image is exactly
  `buildpack-deps:trixie-curl@sha256:3dd78c060b4d7c97b426d0160f7d8876c84fbf2fc36e651e9c75620ac9a7da24`.
- It's named `ployz-…-assemble` and its image is exactly
  `regclient/regctl@sha256:5fe7c6a6206e1d9d71af719674c9db03e74a4ae221a32089b691f5b55533d6ea`.

Those are also the images Ployz runs today under each name, the worker from the
`@sha256:` reference.

When Ployz starts on the server, it always visits build slot 0, plus the slots it finds in two
places: the slot records it keeps on disk, and the workers Docker lists that count as Ployz's. It
removes the workers that count as Ployz's in each slot it visits. If a slot's record shows a Build
was interrupted, Ployz also removes that slot's helpers that count as Ployz's, then or when a
later Build takes the slot. Any later Build that uses a helper's name also removes a helper that
counts as Ployz's under that name before it creates its own. Otherwise a helper in a slot Ployz
has no record of stays until you remove it.

Ployz reports itself started before this cleanup finishes, since stopping a worker can take up
to 20 seconds. A build that arrives meanwhile shows as queued, then starts once the cleanup
ends. A slot the cleanup couldn't clean stays out of use until a later build cleans it. A build
that finds a slot being cleaned up also shows as queued, then starts once that slot is free.

Ployz can't tell such a container from one you made the same way, so don't run those images
under those names yourself.

Ployz cleans up old images it built after each deploy, cancelled ones included, and every hour.
For each service it keeps the three newest images no container uses, and anything newer than a
week. When less than a fifth of the Docker disk is free, or a build is about to free cache with
less free than builds keep, it keeps only the newest. A deleted service's images go once they've
gone unused for a week. Every hour it cleans up the same way, per repository, the images it pulled
for [Docker image services](../deploy/docker-image.md) and the copies a drain moved between
servers. Ployz never removes an image a container uses, an image only you pulled, or one an
older version of Ployz pulled. Remove those with `docker image prune` when you need
the space.
