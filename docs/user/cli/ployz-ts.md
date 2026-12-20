---
title: ployz.ts
description: Describe a project's Services in one TypeScript file in your repository, and stage what it changes with ployz plan and ployz apply.
---

`ployz.ts` describes your project in your repository: its Services, their images, start
commands, replicas and variables. `ployz plan` shows what it would change in an Environment, and
`ployz apply` stages those changes, like edits made in the dashboard. Nothing runs until you
deploy.

```ts
import { project, service, env } from "ployz";

const web = service("web", {
  image: "ghcr.io/acme/web:1.5.0",
  start: "node server.js",
  replicas: env.name === "production" ? 3 : 1,
  env: { LOG_LEVEL: "info" },
});

export default project("shop", { services: [web] });
```

## Plan and apply

```sh
ployz plan
ployz apply
ployz deploy
```

`ployz plan` reads the nearest `ployz.ts` from where you are, or the one `--file` names, and
lists each change against what your servers run, with what's already staged on top. `ployz apply`
stages them; [`ployz deploy`](../deploy/deployments.md#deploy-from-the-cli) ships them. Both take
`--env` and `--project`, and `--json` for the rows.

`ployz.ts` can describe more than the CLI applies yet. A plan or apply that meets a repository
build, a domain, a healthcheck, a generated or elsewhere value, a Volume or a Config stops, names
it, and stages nothing.

## What the file owns

The Environment's Services. A Service `ployz.ts` leaves out, an apply stages for removal, except
one that holds a Volume or a sealed variable: the file can't declare those, so it stays, and the
apply names it. Remove it yourself with `ployz service rm`.

A variable you sealed with `ployz set web.env.KEY --secret` stays: `ployz.ts` holds no secrets.

You can still edit anything in the dashboard. The next plan shows that edit as a change, so you
see that the apply would undo it.

## What the file can do

`ployz.ts` runs inside the `ployz` CLI, the same on every computer. It can import `"ployz"` and
other files in your repository, and nothing else. It has no network, clock or random numbers,
and stops after 2 seconds. `env.name` is the Environment being planned.
