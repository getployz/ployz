---
title: ployz analytics
description: "Commands: show, on, goal"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz analytics

Commands: show, on, goal

```sh
ployz analytics [OPTIONS] [COMMAND]
```

## ployz analytics show

Read or change an Environment's web analytics, by mode. Reads: web shows visitors, pageviews and the top pages and referrers; api the busiest routes with requests, error rate and p50/p95/p99 latency, and the slowest requests; errors the 4xx and 5xx counts, failures by route and status, and the newest failing requests; goals each goal's visitors, views and conversion rate. Rates are percentages. Changes: on turns analytics on (owner or admin); goal_add adds a goal counting visitors who reach path, where * matches any run of characters; goal_rm deletes a goal by its name or path

```sh
ployz analytics show [OPTIONS] [MODE]
```

| Argument | What it does |
| --- | --- |
| `<MODE>` | web, api, errors or goals to read (default web); on, goal_add or goal_rm to change. One of `web`, `api`, `errors`, `goals`, `on`, `goal_add`, `goal_rm`. |
| `--env <ENVIRONMENT>` | The Environment, by name, e.g. production. Defaults to the Project's Default Environment. |
| `--goal <GOAL>` | For goal_rm: the goal's name, e.g. Signed up, or the path it counts, e.g. /signup/done. |
| `--name <NAME>` | What the goal is called, e.g. Signed up. |
| `--path <PATH>` | The path it counts, e.g. /signup/done or /docs/*. |
| `--project <PROJECT>` | The Project, by name, e.g. shop. Leave it out when the Organization has only one Project. |
| `--range <RANGE>` | For web and goals: today, 7d, 30d, or days in the site's time zone as YYYY-MM-DD..YYYY-MM-DD, both included (default 30d). |
| `--service <SERVICE>` | For api and errors: only this Service's requests, by name, e.g. web. |
| `--timezone <TIMEZONE>` | For on: the time zone its days are counted in, e.g. Europe/Berlin (default UTC). Ignored once analytics has been on. |
| `--window <WINDOW>` | For api and errors: how far back to read, 1h, 6h, 24h, 7d or 30d (default 24h). One of `1h`, `6h`, `24h`, `7d`, `30d`. |

```text
Examples:
  ployz analytics show
  ployz analytics show api --window 1h --service web
  ployz analytics show errors --project shop --env production
  ployz analytics show goals --range 7d
```

Needs `metrics:read`.

## ployz analytics on

Turn on web analytics for an Environment. Ployz counts visits to its domains, without cookies, starting within five minutes. Its days follow the time zone set the first time, which never changes after

```sh
ployz analytics on [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--env <ENVIRONMENT>` | The Environment, by name, e.g. production. Defaults to the Project's Default Environment. |
| `--project <PROJECT>` | The Project, by name, e.g. shop. Leave it out when the Organization has only one Project. |
| `--timezone <TIMEZONE>` | The time zone its days are counted in, e.g. Europe/Berlin (default UTC). Ignored once analytics has been on. |

```text
Examples:
  ployz analytics on
  ployz analytics on --project shop --env production --timezone Europe/Berlin
```

Needs `org:settings`.

## ployz analytics goal

Commands: add, rm

```sh
ployz analytics goal [OPTIONS] [COMMAND]
```

## ployz analytics goal add

Add a goal that counts the visitors who reach a path. In the path, * matches any run of characters. Fails if a goal already counts that path

```sh
ployz analytics goal add [OPTIONS] <NAME> <PATH>
```

| Argument | What it does |
| --- | --- |
| `<NAME>` | What the goal is called, e.g. Signed up. |
| `<PATH>` | The path it counts, e.g. /signup/done or /docs/*. |
| `--env <ENVIRONMENT>` | The Environment, by name, e.g. production. Defaults to the Project's Default Environment. |
| `--project <PROJECT>` | The Project, by name, e.g. shop. Leave it out when the Organization has only one Project. |

```text
Examples:
  ployz analytics goal add Signed-up /signup/done
  ployz analytics goal add Docs '/docs/*' --project shop --env production
```

Needs `metrics:read`.

## ployz analytics goal rm

Delete a goal, by its name or its path. Its counts go with it

```sh
ployz analytics goal rm [OPTIONS] <GOAL>
```

| Argument | What it does |
| --- | --- |
| `<GOAL>` | The goal's name, e.g. Signed up, or the path it counts, e.g. /signup/done. |
| `--env <ENVIRONMENT>` | The Environment, by name, e.g. production. Defaults to the Project's Default Environment. |
| `--project <PROJECT>` | The Project, by name, e.g. shop. Leave it out when the Organization has only one Project. |

```text
Examples:
  ployz analytics goal rm Signed-up
  ployz analytics goal rm /signup/done --project shop --env production
```

Needs `metrics:read`.
