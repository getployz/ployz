---
title: Where builds run
description: Build on your own servers or on GitHub Actions.
---

Ployz builds your app on one of your own servers, or on GitHub Actions in your app's repository.
Out of the box, builds run on your servers. Add Ployz's workflow file to a repository and its
builds move to GitHub Actions, which takes the load off your servers.

<!-- TODO(PR-19): nothing on main signs a rule yet; the dashboard's deploy does once PR-19 lands. -->

Either way, a push builds only under an
[automatic deploy rule](../deploy/github.md#deploy-on-push) you signed, and each server checks
the build against that rule before it runs it.

## Build on your servers

When a push reaches a branch a rule covers and the branch has no Ployz workflow, Ployz Cloud asks
one of the servers the rule names to build it. That server fetches the commit from GitHub, builds
it, and the other servers pull the image from it. Your code and sealed values never leave your
servers.

Ployz Cloud hears about the push through the Ployz GitHub App, so these builds need the app
installed on the repository and Ployz Cloud running.

If your servers mix x86 and ARM, see
[When your servers mix x86 and ARM](railpack-and-dockerfiles.md#when-your-servers-mix-x86-and-arm).

## Build on GitHub Actions

<!-- TODO(PR-19): confirm Servers → Builds offers Add workflow and shows the PLOYZ_CLUSTER value. -->

Builds run on GitHub's runners, in the service's repository, and count towards that
repository's Actions minutes. The run deploys straight to your servers, so it keeps working while
Ployz Cloud is down.

1. Go to **Servers → Builds**.
2. Next to the repository, click **Add workflow**. GitHub opens the file, already filled in.
3. Commit it as `.github/workflows/ployz-build.yml`.
4. In the repository's **Settings → Secrets and variables → Actions → Variables**, set
   `PLOYZ_CLUSTER` to the value **Builds** shows.

[Deploy on push](../deploy/github.md#build-on-github-actions-or-on-your-servers) shows the file
and the variables it reads.

> [!NOTE]
> A GitHub build receives the build secrets the rule names, so it can build your app the way your
> servers would. Your servers open them only for that run, and the build log hides them. To keep
> your secrets off GitHub, leave the workflow out and build on your servers.

Until a rule for the repository is on, a run ends without building and says
`No automatic deploy rule on this Cluster builds this repository.` A run a server refuses, such as
one for a rule that changed or ended since, fails and says why.

## When a build fails

If a build step fails, on GitHub or on your servers, the build fails and nothing changes. Fix the
code and push again. See [Troubleshooting builds](../troubleshooting/builds.md) for failed build
steps.
