---
title: ployz github
description: "Connect GitHub so Services can build your repositories"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz github

Connect GitHub so Services can build your repositories

```sh
ployz github [OPTIONS] [COMMAND]
```

## ployz github cat

Print one file of a repository

```sh
ployz github cat [OPTIONS] <repository> <path>
```

| Argument | What it does |
| --- | --- |
| `<repository>` | OWNER/REPO. |
| `<path>` | The file, like Dockerfile or web/package.json. |
| `--ref <ref>` | Branch, tag or commit; the default branch if omitted. |

See [deploy/github.md](../../deploy/github.md).

## ployz github connect

Print the link that connects a GitHub account to this Organization, and wait until it is connected. With --json, or for a coding agent, prints the link at once unless --wait is given. Public repositories need no connection.

```sh
ployz github connect [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--wait` | Wait for the connection, also with --json. |

## ployz github disconnect

Disconnect a GitHub account from this Organization; uninstall the App on GitHub

```sh
ployz github disconnect [OPTIONS] <account>
```

| Argument | What it does |
| --- | --- |
| `<account>` | GitHub login, from ployz github ls. |

See [deploy/github.md](../../deploy/github.md).

## ployz github ls

List this Organization's GitHub accounts and repositories, one repository's branches, or a branch's commits

```sh
ployz github ls [OPTIONS] [repository]
```

| Argument | What it does |
| --- | --- |
| `<repository>` | OWNER/REPO: list its branches. |
| `--branch <branch>` | List this branch's newest commits, to deploy one with ployz deploy SERVICE --at SHA. |

See [deploy/github.md](../../deploy/github.md).

## ployz github rule

Deploy every push of a branch on servers that enforce device approval

```sh
ployz github rule [OPTIONS] [COMMAND]
```

```text
A deploy that builds from GitHub approves it. Revoke it with ployz github rule end.
```

## ployz github rule end

Sign the last generation of an automatic deploy rule with this device's key: a branch's, or an image repository's. Your servers refuse every build and deploy under the rule from then on.

```sh
ployz github rule end [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |
| `--branch <BRANCH>` | The branch whose pushes stop deploying, when several have a rule, as main or acme/web:main. |
| `--image <REPOSITORY>` | The image repository whose pushed images stop deploying, as ghcr.io/acme/web. |

See [deploy/github.md](../../deploy/github.md).

## ployz github rule ls

List each automatic deploy rule: the branch or image repository it deploys from, its services, and whether it is on, waits for your next deploy after a service it covers changed, or revoked.

```sh
ployz github rule ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: the Project's Default Environment]. Reads `PLOYZ_ENV`. |

See [deploy/github.md](../../deploy/github.md).

## ployz github tree

List a repository's files

```sh
ployz github tree [OPTIONS] <repository> [path]
```

| Argument | What it does |
| --- | --- |
| `<repository>` | OWNER/REPO. |
| `<path>` | Only files under this directory. |
| `--ref <ref>` | Branch, tag or commit; the default branch if omitted. |
| `--match <GLOB>` | Only paths matching this glob, like **/Dockerfile or apps/*/package.json. |

See [deploy/github.md](../../deploy/github.md).

## ployz github workflow

Print the ployz-build.yml a repository needs for GitHub to build it

```sh
ployz github workflow [OPTIONS] <repository>
```

| Argument | What it does |
| --- | --- |
| `<repository>` | OWNER/REPO. |

```text
Examples:
  ployz github workflow acme/web
  ployz github workflow acme/web > .github/workflows/ployz-build.yml
```

See [builds/where-builds-run.md](../../builds/where-builds-run.md).
