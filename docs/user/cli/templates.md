---
title: Application templates
description: Browse and install multi-service application and database templates from the CLI.
---

Ployz installs application and database templates from the online template catalog at
[getployz/templates](https://github.com/getployz/templates). The CLI, MCP tools and the dashboard all
read the same catalog, so a new template shows up everywhere once it's published. A template that
needs a feature your version of Ployz doesn't have is left out of the list until you update. You can also install
your own local `TemplateSpec` JSON file.

## List and inspect templates

```sh
ployz template ls
ployz template ls --kind database
ployz template show n8n
```

The catalog has two kinds: databases, such as PostgreSQL, MySQL, Redis and MongoDB, that your
other services connect to, and templates for everything else, such as n8n or Baserow. The
dashboard's **Create** menu lists them under **Database** and **Template**, and `--kind` lists one
of them. Both commands support `--json`. They need the catalog: when it can't be reached, they fail with
`Can't reach the template catalog at <URL>.`

To read a mirror, set `PLOYZ_TEMPLATES_URL` to its `index.json`:

```sh
PLOYZ_TEMPLATES_URL=https://templates.example.com/index.json ployz template ls
```

## Install a template

```sh
ployz template install n8n
```

Some templates come in variants, such as n8n alone or in queue mode with workers. `ployz template ls`
lists each template's variants, the default first. Without `--variant` you get the default; pick
another with `ployz template install n8n --variant queue`, and see what it stages with
`ployz template show n8n --variant queue`. In the dashboard, pick it under **Customize**.

Installing a template stages its Services, Volumes, Configs, and generated public domains in one
atomic batch. Nothing runs until you run `ployz deploy`.

The passwords and [keypairs](../services/variables.md#generate-a-keypair) a template generates
are made and sealed on your computer, so Ployz Cloud never sees them.

You can install a template before you have a server. Its generated passwords and keypairs wait
until your first deploy, which makes and seals them once a server has joined. A secret input it
asks for, such as an admin password, waits too: `ployz template install` skips its prompt and shows
`set at deploy`, and `ployz deploy` asks for it with echo off, then seals it. Without a terminal,
set it first with `ployz set SERVICE.env.KEY --secret`. Until it has a value, every deploy of the
environment is refused.

### Options

- `--name PREFIX`: prefix staged Service, Volume, and Config names (for example `--name analytics`).
- `--set KEY=VALUE`: pass a non-secret template input (repeatable). Secret inputs are refused on
  the command line so they never enter shell history.
- `--secret-file KEY=PATH`: read a secret input locally from `PATH` (or `-` for stdin). Secrets are
  sealed on your computer before anything is sent to Ployz Cloud. Missing required secrets prompt
  interactively with echo off when attached to a terminal.
- `--domain MEMBER=generated|HOST|none`: override a public member's domain. Custom hostnames are
  attached right after the batch commits. A member whose template asks for a
  [Ployz login](../services/domains.md#require-a-ployz-login) (`public.login`) keeps it on
  either domain.
- `--variant VARIANT`: install that variant instead of the default.
- `--file PATH`: install a local `TemplateSpec` JSON file instead of a catalog ID.
  Pass `--file -` to read JSON from stdin. A field this version of Ployz doesn't read is refused,
  so a misspelled field never installs silently.

A template can put rules on a text or secret input: a minimum or maximum length, a pattern the
whole value must match, or an email address. `ployz template show` lists them beside each input.
A value that breaks one is refused before anything is staged, by the CLI, the dashboard's form and
MCP alike, with the rule it broke and never the value. A secret that waits for your first deploy
keeps its rules, and `ployz deploy` and the dashboard's Deploy check them when they ask for it.

Each Service a template installs records the template's ID and version, and the variant when the
template has variants.

A template's service can build from a GitHub repository instead of pulling an image. Installing
it needs that repository [connected](../deploy/github.md) or public. A template can also set CPU
and memory limits and name custom domains, which are attached once the batch commits. A custom
domain gets its service's `public.login` unless it sets its own `login`: `true`, its options, or
`false` for a public one.

## Umami's first sign-in

Umami starts with one account, `admin` with password `umami`. Sign in and change the password in
Settings right away.

## Single-service database shorthand

`ployz service add db --template postgres` installs a single-Service template from the catalog, such
as `postgres`, `redis`, `mongodb` or `mysql`, as the Service `db`.
