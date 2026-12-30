---
title: Deploy from GitHub
description: Add a service from a GitHub repository, ship it on every push, and turn that off or on.
---

Add a service from a GitHub repository once, and every push to its Git branch goes live by itself.
Your servers read the code from GitHub and build it. You approve this once, with your passkey.

## Connect GitHub

Open **Organization → GitHub** and connect the GitHub accounts your organization works with.
Only an owner or admin can connect or disconnect one. GitHub asks an owner of the account to install the
Ployz GitHub App, which reads your code and can't push code.

## Add a service from a repository

1. Open your environment and click **Add from GitHub** on the canvas.
2. Pick the **Repository**, **Branch** and **Folder**, and give the service a **Name**. In a monorepo,
   the folder is the app's own, like `/apps/web`.
3. Click **Stage service**, then **Deploy** in the bottom bar.
4. **Staged changes** opens and names the branch and every service it ships. Click **Deploy** and
   approve with your passkey.

<!-- screenshot: the Staged changes panel with its Deploy on push line for acme/web main -->

The first build starts right away, and the service runs once it's done. See
[How builds work](../builds/overview.md).

> [!WARNING]
> Anyone who can push to the branch can change what runs, including code that reads the service's
> variables, secrets and volumes. Protect the branch on GitHub the way you protect production.

## Deploy on push

A push, or a pull request merged into the branch, ships the branch's newest commit to every service
it deploys in that environment, except stopped ones. A push to another branch deploys nothing.

A push changes only the code that runs. Variables, secrets, volumes, domains and a start command you
set stay as you last deployed them, whatever the repository says. To change one, stage it and
**Deploy** as usual. The next push keeps it.

If a build fails, the version before keeps running. After a [rollback](history-and-rollback.md), the
service stays on the version you picked until the next push.

## See or turn off deploy on push

Click a service on the canvas. **Deploy on push** in its panel names the branch and says how the last
push went, with the reason when it failed. The environment's **History** lists every branch that
deploys there.

To stop it, click **Turn off** there and approve with your passkey. This stops every service that
deploys from the same branch, and what runs now keeps running. A server that is off is named, and
stops once it's back. From the CLI, `ployz github rule ls` lists the branches and
`ployz github rule end --branch acme/web:main` turns one off.

To turn it on again, open any of those services and choose **Turn on**: one tap brings back every
service of the branch that still runs and ships the newest commit. Adding another service from the
branch starts only that one.

## Who owns the connection

A GitHub installation belongs to the organization it is connected to, not to the person who
installed it. Everyone in the organization can pick its repositories. **Organization → GitHub** lists
each connected account with its repositories, who connected it, and when.

One installation can be connected to more than one organization. To connect one you already
installed, use the existing installation from **Organization → GitHub** of the other
organization. Ployz connects only GitHub accounts you own: your own user account, or a GitHub
organization where you are an owner. Collaborating on one of its repositories is not enough.

To stop an organization from using an account, click **Disconnect** on its row, or run
`ployz github ls` and then `ployz github disconnect <login>`. Other organizations connected to the
same installation keep it, and the app stays installed on GitHub. To uninstall it, use **Uninstall on GitHub** after you disconnect.

Suspending the app on GitHub hides its repositories from every organization until you unsuspend
it. Uninstalling the app removes it from every organization at once.

## Read a repository from the CLI

To see what's in a repository before you deploy it, list its files and read one. Both work on
any repository the Ployz GitHub App can read, and on public repositories.

```sh
# Every file on the default branch, or only those under apps/web on dev
ployz github tree acme/web
ployz github tree acme/web apps/web --ref dev

# Only files whose whole path matches a glob
ployz github tree acme/web --match '**/Dockerfile'

# The text of one file, up to 64 KiB
ployz github cat acme/web apps/web/package.json
```

A listing stops at 500 files. When it's cut short, name a folder or a narrower `--match` to see the
rest.

## Good to know

- **Auto-merge needs a check of your own.** Never make a check from the Ployz app the only one a
  branch requires before GitHub merges by itself: someone who broke into Ployz Cloud could pass it,
  and the merge would ship.
- **Renaming a repository is fine.** Pushes keep deploying. Moving it to another GitHub owner stops
  them.
- **Losing access stops pushes.** If the person who connected GitHub can't read the
  repository, pushes stop deploying. An owner of the GitHub account can take over with
  **Use existing** in **Organization → GitHub**. The next push ships what was missed.

Next: [give it a domain](../services/domains.md#generate-a-domain).
