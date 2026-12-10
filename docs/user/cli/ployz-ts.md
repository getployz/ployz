---
title: ployz.ts
description: Describe a project's Services in one TypeScript file in your repository, and stage what it changes with ployz plan and ployz apply.
---

`ployz.ts` describes your project in your repository: its Services, Volumes, Configs, domains
and variables. `ployz plan` shows what it would change in an Environment, and `ployz apply`
stages those changes, like edits made in the dashboard. Nothing runs until you deploy.

```ts
import { project, service, domain, secret, ref, env, use } from "ployz";

const db = use("postgres@2");

const web = service("web", {
  repo: "acme/shop",
  branch: "main",
  root: "apps/web",
  build: { command: "pnpm build" },
  start: "pnpm start",
  replicas: env.name === "production" ? 3 : 1,
  domains: [domain.generated(), domain("shop.acme.com", { only: "production" })],
  env: {
    AUTH_SECRET: secret.generate(32),
    STRIPE_KEY: secret.elsewhere(),
    DATABASE_URL: ref("postgres", "DATABASE_URL"),
  },
});

export default project("shop", { services: [web, ...db.services], volumes: db.volumes });
```

## Start from what you have

```sh
ployz init
```

`ployz init` writes `ployz.ts` from the Environment as it stands: its Services, their settings
and variables, and every Volume and Config with its files and mounts. Its first plan changes
nothing. Secrets come out as `secret.elsewhere()`. If the Environment holds something `ployz.ts`
can't describe yet, such as a Service with no image or repository, init writes nothing and names
it. It also writes the types your editor reads to `.ployz/`, and a `tsconfig.json` if you don't
have one. `ployz init --types` refreshes the types after you update `ployz`.

## Plan and apply

```sh
ployz plan
ployz apply
ployz deploy
```

`ployz plan` reads the nearest `ployz.ts` from where you are, or the one `--file` names, and
lists each change:

```text
ployz.ts → shop / staging
  + worker       New Service
  ~ web          replicas 1 → 2
  ! web.memory   changed in the dashboard since 3f2a91c (2); applying sets 1
  - cron         Not in ployz.ts
  · STRIPE_KEY   not set: ployz set web.env.STRIPE_KEY --secret
4 changes.
```

`ployz apply` stages them. It asks before removing anything. In a script, pass
`--yes --confirm-destructive`; `--yes` alone doesn't remove. Both take `--env` and `--project`,
and `--json` for the rows.

`ployz plan --detailed-exit-code` exits 6 when there are changes and 0 when there are none, so a
script can tell whether the Environment matches the file.

To review a plan and apply exactly that plan later, save it:

```sh
ployz plan --out plan.json
ployz apply --plan plan.json
```

If `ployz.ts`, a file it imports, or the Environment changed since the plan was saved, the
apply stages nothing and asks you to plan again.

## Plan on pull requests, apply on merge

The `getployz/ployz/actions/apply` GitHub Action comments the plan on each pull request that
changes `ployz.ts`, and applies that same plan to staging when it merges. Make a
[CI key](overview.md#deploy-from-ci) for staging and store it as the secret `PLOYZ_KEY`:

```yaml
name: ployz.ts
on:
  pull_request:
    paths: [ployz.ts, "infra/**"]
  push:
    branches: [main]
    paths: [ployz.ts, "infra/**"]
permissions:
  contents: read
  actions: read
  pull-requests: write
jobs:
  ployz:
    runs-on: ubuntu-latest
    env:
      PLOYZ_KEY: ${{ secrets.PLOYZ_KEY }}
    steps:
      - uses: actions/checkout@v4
      - uses: getployz/ployz/actions/apply@main
        with:
          project: shop
          env: staging
```

List every file `ployz.ts` imports under `paths`. The merge applies the plan the pull request's
last commit showed, removals included. If `ployz.ts` or staging changed since, the job fails and
stages nothing: re-run the pull request's check, then the job. A push that didn't come from a
pull request stages nothing either; run `ployz apply` for it. Pull requests from forks get no
plan, because GitHub doesn't give them your `PLOYZ_KEY`. Previews don't read `ployz.ts`; they
copy staging as they always do.

## What the file owns

The whole Environment. What `ployz.ts` leaves out, an apply removes:

- A Service, Volume or Config that isn't in the file, even one made in the dashboard.
- A variable on one of its Services that the file doesn't name. Use `secret.elsewhere()` for one
  you set by hand.
- A setting the file doesn't set goes back to its default. The image or repository, its registry
  login, the private address and automatic deploys stay as they are.

You can still edit anything in the dashboard. The next plan names that edit with `!`, so you
see that the apply would undo it. `ployz init` writes the Environment as it is now, so a file you
start from plans no changes. The Environment's settings in the dashboard show the commit last
applied, who applied it and when.

## Secrets

`secret.generate(32)` makes a random value on your computer at the first apply and seals it.
It's kept after that, never made again. `secret.elsewhere()` names a variable whose value you
set yourself with `ployz set web.env.KEY --secret` or in the dashboard; an apply never touches
it. A value that looks like an API key or a private key is refused, so it never sits in git.

## What the file can do

`ployz.ts` runs inside the `ployz` CLI, the same on every computer. It can import `"ployz"` and
other files in your repository, and nothing else. It has no network, clock or random numbers,
and stops after 2 seconds. `env.name` is the Environment being planned. `use("postgres@2")`
takes a [template](templates.md) from the catalog at that version.
