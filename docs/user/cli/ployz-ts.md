---
title: ployz.ts
description: Describe a project's Services in one TypeScript file in your repository, and stage what it changes with ployz plan and ployz apply.
---

`ployz.ts` describes your project's Services in your repository. `ployz plan` shows what it
would change in an Environment, and `ployz apply` stages it. Nothing runs until you deploy.

```ts
import { project, service, env } from "ployz";

const web = service("web", {
  image: "ghcr.io/acme/web:1.5.0",
  start: "node server.js",
  replicas: env.name === "production" ? { fsn: 2, syd: 1 } : 1,
  healthcheck: { path: "/health" },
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

`ployz plan` reads the nearest `ployz.ts` and lists each change against what your servers run,
with what's staged on top. `ployz apply` stages them;
[`ployz deploy`](../deploy/deployments.md#deploy-from-the-cli) ships them.

A plan or apply that meets a repository build, a template, `after`, `replaceEntrypoint`, a
generated or elsewhere value, or a Volume stops, names it, and stages nothing: the CLI doesn't
apply those yet. `domain.generated()` keeps a Service's generated domain; generate it in the
dashboard first.

## What the file owns

The Environment's Services. An apply removes a Service the file leaves out, unless it holds a
Volume or a sealed variable; `ployz service rm` removes that. A variable, limit, pre-deploy
command, restart policy or stop setting the file leaves out goes back to its default, and so
does a health check you set. A sealed variable stays unless the file names it: the file's value
then replaces it and is readable. A domain or config file the file doesn't name stays too: the
apply names it, and `ployz domain rm` or `ployz config rm` removes it. An apply undoes edits
made elsewhere, and the plan shows them.

## What the file can do

`ployz.ts` runs inside the `ployz` CLI. It can import `"ployz"` and
other files in your repository, and nothing else. It has no network, clock or random numbers,
and stops after 2 seconds. `env.name` is the Environment being planned.
