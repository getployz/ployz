---
title: ployz github
description: "Connect GitHub so Services can build your repositories"
---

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

Print the link that connects a GitHub account to this Organization, and wait until it is connected. With --json, or for a coding agent, prints the link at once unless --wait is given. Reading a public repository needs no connection; adding a Service from one does.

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
| `--branch <branch>` | List this branch's newest commits. |

See [deploy/github.md](../../deploy/github.md).

## ployz github rule

See and turn off deploy on push

```sh
ployz github rule [OPTIONS] [COMMAND]
```

```text
Anyone who can push to a branch that deploys on push can change what runs.
```

## ployz github rule end

Turn off deploy on push for a branch, signed with this computer's Device key. It stops for every Service the branch deploys in the Environment. They keep running.

```sh
ployz github rule end [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |
| `--branch <BRANCH>` | The branch to turn off, as main or acme/web:main [default: the only one that is on]. |

```text
Examples:
  ployz github rule end
  ployz github rule end --branch acme/web:main
```

## ployz github rule ls

List each branch that deploys an Environment's Services on push, as the Servers hold it, and each one turned off. A branch is off once every Server it deploys on said so.

```sh
ployz github rule ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--project <project>` | Project [default: the only Project that runs or is staged]. Reads `PLOYZ_PROJECT`. |
| `--env <env>` | Environment [default: production, else the Project's only one]. Reads `PLOYZ_ENV`. |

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
| `--match <GLOB>` | Only paths matching this glob, like \*\*/Dockerfile or apps/\*/package.json. |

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
