---
title: Deploy from GitHub
description: Connect GitHub, read your repositories, and ship the image your CI builds.
---

Building and deploying straight from a GitHub repository isn't available in this release. Your
servers build a repository only under an automatic deploy rule that your passkey signs, and
nothing in this release signs one yet. Until then, build your image in your own CI, push it to a
registry, and run it as a [Docker image](docker-image.md) service: each deploy runs the image
your tag points to then.

You can still connect GitHub to your organization and read your repositories from the CLI.

## Connect GitHub

Open **Organization → GitHub** and connect the GitHub accounts your organization works with.
Only an owner or admin can connect one. GitHub asks an owner of the account to install the
Ployz GitHub App, which reads your code and can't push code.

## Who owns the connection

A GitHub installation belongs to the organization it is connected to, not to the person who
installed it. Everyone in the organization can pick its repositories, and it stays connected
when that person leaves. **Organization → GitHub** lists each connected account with its
repositories, who connected it, and when. Only an owner or admin can connect or disconnect one;
members see the list.

One installation can be connected to more than one organization. To connect one you already
installed, use the existing installation from **Organization → GitHub** of the other
organization. Ployz connects only GitHub accounts you own: your own user account, or a GitHub
organization where you are an owner. Collaborating on one of its repositories is not enough. When
you own several new ones, Ployz asks which to connect.

To stop an organization from using an account, click **Disconnect** on its row, or run
`ployz github ls` and then `ployz github disconnect <login>`. Other organizations connected to the same installation keep it, and the
app stays installed on GitHub. To uninstall it, use **Uninstall on GitHub** after you disconnect.

Suspending the app on GitHub hides its repositories from every organization until you unsuspend
it; the connections stay. Uninstalling the app on GitHub removes it from every organization at
once.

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

Next: [deploy a Docker image](docker-image.md).
