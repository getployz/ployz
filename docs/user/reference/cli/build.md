---
title: ployz build
description: "Build one Git Service and push it to a Server that granted the build"
---

## ployz build

Build one Git Service and push it to the Server whose Build Grant allows it.

Checks out --commit and refuses to build unless the build inputs match --fingerprint. When the GitHub Actions cache runtime (ACTIONS_RUNTIME_TOKEN and its cache URLs) is in the environment, Buildx uses the GitHub Actions cache.

```sh
ployz build [OPTIONS] --commit <commit>
```

| Argument | What it does |
| --- | --- |
| `--grant <grant>` | Build Grant naming the receiving Server; prefer the environment variable. Reads `PLOYZ_BUILD_GRANT`. |
| `--deployment <deployment>` | Frozen deployment JSON holding exactly one Git-sourced Service. |
| `--commit <commit>` | Commit to build. |
| `--fingerprint <fingerprint>` | Expected build-input fingerprint; the build is refused on mismatch. |
| `--source <source>` | Repository working tree of the Service. Default `.`. |
| `--cluster <cluster>` | On a GitHub Actions run, build under the Cluster's automatic deploy rules and roll out to their Servers: &lt;Sealing public key>:&lt;Server identity>@&lt;ip>[,&lt;ip>...]. Reads `PLOYZ_CLUSTER`. |
| `--events <events>` | Also write build progress to this file, one JSON line per event. |
