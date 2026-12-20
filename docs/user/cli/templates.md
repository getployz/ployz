---
title: Application templates
description: Add Nginx, Redis, or Postgres with Adminer to an environment from a template.
---

A template stages one or more ready-made services in one step. Ployz has three:

| Template | What it stages |
| --- | --- |
| **Nginx** | An `nginx` web server. |
| **Redis** | A `redis` service with a 5 GB volume for its data. |
| **Postgres and Adminer** | A `postgres` database with a generated password and a 10 GB volume, and `adminer`, a web page to browse it. |

## Add a template

1. On the environment's canvas, click **Add from template** and pick a **Template**.
2. For a template with a volume, pick the server under **Keep its data on**. Its data stays on
   that server.
3. Click **Stage**. For a template with a volume, click **Stage and make its volume** and approve
   with your passkey.

A template without a volume is staged like any change: click **Deploy** in the bottom bar. A
template with a volume deploys its services straight away, since the volume's first copy has to
start on the server you picked.

Passwords are made and sealed in this browser to your servers' key, so Ployz Cloud never sees
them. A template refuses a volume another server already holds data for, so it never starts a second
copy.

Next: [run your own image](../deploy/docker-image.md).
