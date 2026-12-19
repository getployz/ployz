---
title: Deploy from GitHub
description: Connect a repository, sign a rule that deploys every push, and build on GitHub Actions or your servers.
---

<!-- TODO(PR-19): nothing on main signs an automatic deploy rule yet; the dashboard's deploy does once PR-19 lands. -->

Connect a GitHub repository to a service and Ployz builds and deploys it each time you push to
its Git branch. [How builds work](../builds/overview.md) covers what happens in between.

## Add a service from a repository

1. Go to **Projects**, click **New project** and choose **GitHub repository**. (To add it to a
   project you already have, click **Create** on that project's canvas instead.) The first time,
   click **Connect GitHub**, pick the account or organization, choose the repositories Ployz may
   use, and install the Ployz GitHub App. GitHub sends you back to **Organization → GitHub**, which
   lists the account. It says "Repositories appear in a moment" until Ployz has listed them.
   If the app is already installed on that account, for another Ployz organization, click
   **Use existing** instead.
2. Search for the repository, or paste its URL, and pick it.
3. Before you deploy, set what your app needs to start:
   - To make it public, open **Settings → Networking** and click
     [**Generate Domain**](../services/domains.md#generate-a-domain). Enter its port in **Port**
     if your app doesn't listen on `PORT`.
   - If it needs [variables](../services/variables.md) or a
     [database](../services/databases.md) to start, add them now.
   - For one app of a monorepo, set its [root directory](#deploy-a-monorepo) under **Source**.
4. Click **Deploy** in the bottom bar.

![The GitHub Repository picker before GitHub is connected, with a public repository's URL typed](../images/service-source-github.png)

The service is named after the repository and follows its default Git branch. The GitHub App
reads your code and can't push code. The repository list groups
repositories by GitHub account. To give Ployz more repositories later, choose **Install on another
GitHub account** at the end of the repository list. GitHub opens in a new window, and the new
repositories appear in the list when you come back. If a repository you just granted is missing,
choose **Refresh repositories**.

## Choose the Git branch

1. Open the service and go to **Settings → Source**.
2. Next to **Branch**, click the pencil and pick a Git branch. For a public repository, type its
   name.
3. Deploy the change.

![A service's Source settings: repository, Branch and Root directory](../images/service-settings-source.png)

Each environment has its own settings, so production can follow `main` while staging follows
`develop`. See [Environments](../environments/environments.md).

### Who can merge

Merging into an environment's branch deploys it: Ployz doesn't decide who can merge. Use
[GitHub branch protection](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches)
on the branch to require reviews before a merge.

## Deploy on push

<!-- TODO(PR-19): reconcile how the dashboard shows, signs and revokes a rule with the browser-direct dashboard. -->

Your servers deploy a push only under an automatic deploy rule you sign with your passkey. The
rule names the repository and branch, the servers, and how each service builds and runs, and it
stands for every later push to that branch. Your servers keep it, so pushes keep deploying while
Ployz Cloud is down when GitHub Actions builds them.

When you deploy a service that builds from a branch no rule covers, the review shows the rule, and
the same passkey tap signs it with the deploy. A later deploy that changes what the rule covers,
such as a service's variables or how it builds, signs the rule again.

Each push to the branch then builds that commit and deploys every service the rule covers. Ployz
Cloud can't swap the commit, the image or the settings: each server checks the build against the
rule before it runs it.

### Build on GitHub Actions or on your servers

A push builds in one of two places:

- **On GitHub Actions,** when the branch holds Ployz's rule workflow as
  `.github/workflows/ployz-build.yml`. The run builds the commit, then deploys it to your servers
  directly. Ployz Cloud isn't involved.
- **On one of your servers,** otherwise. Ployz Cloud hears the push and asks a server the rule
  names to fetch the commit from GitHub and build it under the rule.

**Servers → Builds** offers the workflow for each repository a rule builds from: **Add workflow**
shows the file and opens GitHub to commit it. Commit it exactly as Ployz gives it:

```yaml
name: Ployz build
on:
  push:
    branches: ['**']
  workflow_dispatch:
permissions:
  contents: read
  id-token: write
jobs:
  build:
    if: github.event_name != 'push' || vars.PLOYZ_BRANCH == '' || github.ref_name == vars.PLOYZ_BRANCH
    uses: getployz/build/.github/workflows/build.yml@338f9275bb08e04068951e81ee81b2a82c383d5c
    with:
      cluster: ${{ vars.PLOYZ_CLUSTER }}
```

Then set the repository variable `PLOYZ_CLUSTER`, under **Settings → Secrets and variables →
Actions → Variables**, to `<sealing public key>:<server identity>@<ip>` for one of the rule's
servers. The run checks in there and learns where the others are. To skip pushes to other
branches, set the variable `PLOYZ_BRANCH` to the rule's branch, such as `main`. Until a rule for
the repository is on, a run ends without building, with
`No automatic deploy rule on this Cluster builds this repository.`

- **One deploy at a time.** A push waits while another deploy of the environment runs, then
  deploys.
- **A new server waits.** The rule names the servers it was signed for. After you
  [add a server](../servers/add-a-server.md), deploy once to sign the rule again for every server.
- **Someone who can push to the branch can deploy.** Protect the branch with a ruleset that
  requires a review.

## Deploy a monorepo

Add one service per app from the same repository, and give each its own root directory before you
deploy it, such as `/apps/web` and `/apps/worker`. To set it, open **Settings → Source**, click
**Root directory** and enter the folder, starting with `/`. The build sees nothing outside that
folder, and a Dockerfile path is relative to it.

If an app imports code from elsewhere in the repository, like a shared package in a workspace,
leave the root directory at `/`. Set a
[build command](../builds/railpack-and-dockerfiles.md#change-the-build-and-start-commands) and
[**Start command**](../reference/service-settings.md#start-command) for that app instead, such as
`pnpm --filter web build`.

## Who owns the connection

A GitHub installation belongs to the organization it is connected to, not to the person who
installed it. Everyone in the organization can pick its repositories, and it stays connected
when that person leaves. **Organization → GitHub** lists each connected account with its
repositories, who connected it, and when. Only an owner or admin can connect or disconnect one;
members see the list.

One installation can be connected to more than one organization. To connect one you already
installed, click **Use existing** in the repository picker or in **Organization → GitHub** of the
other organization. Ployz connects only GitHub accounts you own: your own user account, or a GitHub
organization where you are an owner. Collaborating on one of its repositories is not enough. When
you own several new ones, Ployz asks which to connect.

To stop an organization from using an account, click **Disconnect** on its row, or run
`ployz github ls` and then `ployz github disconnect <login>`. Pushes to its repositories then stop
building on your servers. Other organizations connected to the same installation keep it, and the
app stays installed on GitHub. To uninstall it, use **Uninstall on GitHub** after you disconnect.

Suspending the app on GitHub hides its repositories from every organization until you unsuspend
it; the connections stay. Uninstalling the app on GitHub removes it from every organization at
once. Builds on GitHub Actions don't go through Ployz Cloud, so they keep deploying.

## Read a repository from the CLI

To see what's in a repository before you deploy it, list its files and read one. Both work on
any repository the Ployz GitHub App can read, and on public repositories.

```sh
# Every file on the default branch
ployz github tree acme/web

# Only files under apps/web, on the dev branch
ployz github tree acme/web apps/web --ref dev

# Only files whose path matches a glob
ployz github tree acme/web --match '**/Dockerfile'

# The text of one file
ployz github cat acme/web apps/web/package.json
```

`--match` matches the whole path from the top of the repository, so `*.toml` finds only files at
the top, and `**/*.toml` finds them in every folder. Quote the glob so your shell doesn't expand
it. A listing stops at 500 files. When it's cut short, name a folder or a narrower `--match` to
see the rest. A folder or file the repository doesn't have fails with `No path` and exit code 1.
`github cat` says `No file` for a missing file, also with exit code 1.

`github cat` prints text files up to 64 KiB. For a larger file or a binary one, it says so
instead of printing it. Pass `--ref` to read a branch, tag or commit other than the default.

## Good to know

- **Your servers build from GitHub only under a rule.** A push to a branch no rule covers
  deploys nothing. See [Deploy on push](#deploy-on-push).
- **Changing a variable rebuilds your app.** See [How builds work](../builds/overview.md#good-to-know).
- **Only the rule's branch deploys.** Pushes to other branches and pull requests deploy nothing.
- **Rolling back.** Your servers keep the last 10 versions of each service; see
  [History and rollback](history-and-rollback.md).

Next: [give your app its variables](../services/variables.md).
