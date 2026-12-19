---
title: Application templates
description: Install multi-service application and database templates from the dashboard.
---

<!-- TODO(PR-19): reconcile with the natively rebuilt Templates screen; the CLI's template commands are refused on main. -->

Ployz installs application and database templates from the online template catalog at
[getployz/templates](https://github.com/getployz/templates). A new template shows up once it's
published. A template that needs a feature your version of Ployz doesn't have is left out of the
list until you update.

## Install a template

1. On your project's canvas, open **Create** and choose **Database** or **Template**.
2. Pick one, such as PostgreSQL or n8n. Some come in variants, such as n8n alone or in queue
   mode with workers: pick one under **Customize**, and fill in any inputs it asks for.
3. Click **Deploy**.

Installing a template stages its services, volumes, configs and generated public domains in one
step. Nothing runs until you deploy.

The passwords and [keypairs](../services/variables.md#generate-a-keypair) a template generates
are made and sealed in your browser, so Ployz Cloud never sees them. A template can put rules on
an input, such as a minimum length or an email address: a value that breaks one is refused before
anything is staged, with the rule it broke and never the value.

A template's service can build from a GitHub repository instead of pulling an image. Installing
it needs that repository [connected](../deploy/github.md) or public.

## Umami's first sign-in

Umami starts with one account, `admin` with password `umami`. Sign in and change the password in
Settings right away.
