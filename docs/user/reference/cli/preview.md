---
title: ployz preview
description: "List, deploy and close pull request previews"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz preview

List, deploy and close pull request previews

```sh
ployz preview [OPTIONS] [COMMAND]
```

## ployz preview close

Take a pull request's preview off its Server and delete its copy and databases. The pull request stays open and can deploy again, with empty databases.

```sh
ployz preview close [OPTIONS] <number>
```

| Argument | What it does |
| --- | --- |
| `<number>` | The pull request's number. |
| `--repo <REPOSITORY>` | The repository, like acme/web [default: the Project's only one]. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `-y, --yes` | Delete the preview's data without asking. |

Needs `changes:deploy`. See [environments/preview-environments.md](../../environments/preview-environments.md).

## ployz preview deploy

Deploy a pull request's latest commit as a preview: a copy of the Environment previews start from, with empty databases, on one of the Servers previews run on. It deploys in every Project that previews the repository. Each later push to a member's pull request redeploys it.

```sh
ployz preview deploy [OPTIONS] <number>
```

| Argument | What it does |
| --- | --- |
| `<number>` | The pull request's number. |
| `--repo <REPOSITORY>` | The repository, like acme/web [default: the Project's only one]. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |

Needs `changes:deploy`. See [environments/preview-environments.md](../../environments/preview-environments.md).

## ployz preview ls

List a repository's pull requests and their previews

```sh
ployz preview ls [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--repo <REPOSITORY>` | The repository, like acme/web [default: the Project's only one]. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |

See [environments/preview-environments.md](../../environments/preview-environments.md).

## ployz preview off

Sign the last generation of the repository's preview rule with this device's key. Your Servers refuse to start a preview under it again, and the pull requests stay open.

```sh
ployz preview off [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--repo <REPOSITORY>` | The repository, like acme/web [default: the Project's only one]. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `-y, --yes` | Turn previews off without asking. |

Needs `project:edit`. See [environments/preview-environments.md](../../environments/preview-environments.md).

## ployz preview on

Sign the repository's preview rule with this device's key. Members' pull requests may then deploy as previews: copies of the start-from Environment, with its secrets, on the Servers you pick. Your Servers check the signature themselves.

```sh
ployz preview on [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--repo <REPOSITORY>` | The repository, like acme/web [default: the Project's only one]. |
| `--project <project>` | Project [default: the only Project]. Reads `PLOYZ_PROJECT`. |
| `--from <ENV>` | The Environment previews copy [default: the one they copy now]. |
| `--servers <SERVER>` | The Servers previews may run on, by name [default: those they run on now, else every Server that can hold one]. |
| `--limit <N>` | How many previews may be live at once, from 2 to 12. |
| `-y, --yes` | Sign without asking. |

Needs `project:edit`. See [environments/preview-environments.md](../../environments/preview-environments.md).
