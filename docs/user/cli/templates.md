---
title: Application templates
description: Browse and install multi-service application and database templates from the CLI.
---

Ployz includes an embedded catalog of application and database templates (`postgres`, `redis`,
`mongodb`, `mysql`, `n8n`, `umami`, `ghost`, `grafana`). You can also install your own local
`TemplateSpec` JSON file.

## List and inspect templates

```sh
ployz template ls
ployz template show n8n
```

Both commands work offline and support `--json`.

## Install a template

```sh
ployz template install n8n
```

Installing a template stages its Services, Volumes, Configs, and generated public domains in one
atomic batch. Nothing runs until you run `ployz deploy`.

### Options

- `--name PREFIX`: prefix staged Service, Volume, and Config names (for example `--name analytics`).
- `--set KEY=VALUE`: pass a non-secret template input (repeatable). Secret inputs are refused on
  the command line so they never enter shell history.
- `--secret-file KEY=PATH`: read a secret input locally from `PATH` (or `-` for stdin). Secrets are
  sealed on your computer before anything is sent to Ployz Cloud. Missing required secrets prompt
  interactively with echo off when attached to a terminal.
- `--domain MEMBER=generated|HOST|none`: override a public member's domain. Custom hostnames are
  attached right after the batch commits.
- `--file PATH`: install a local `TemplateSpec` (`schema: 1`) JSON file instead of an embedded
  catalog ID. Pass `--file -` to read JSON from stdin.

## Umami's first sign-in

Umami starts with one account, `admin` with password `umami`. Sign in and change the password in
Settings right away.

## Single-service database shorthand

`ployz service add db --template postgres` remains available as shorthand for single-service
databases (`postgres`, `redis`, `mongodb`, `mysql`).
