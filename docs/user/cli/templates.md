---
title: Application templates
description: Add a database, Grafana, Uptime Kuma or Nginx to an environment from a template.
---

A template stages one or more ready-made services in one step. Passwords are generated and
[sealed](../services/variables.md#seal-a-secret) where you install, so Ployz Cloud never sees them.

| Template | What it stages |
| --- | --- |
| **Nginx** | An `nginx` web server. |
| **Postgres and Adminer** | A `postgres` database and `adminer`, a web page to browse it. |
| **MySQL**, **MariaDB**, **MongoDB** | A database with generated passwords. See [Databases](../services/databases.md). |
| **Redis**, **Valkey** | A key-value store that saves to disk, with no password. |
| **Grafana** | Dashboards with a generated `admin` password. |
| **Uptime Kuma** | Watches your sites and alerts you when one goes down. |

Every template but Nginx keeps its data on a volume.

## Add a template

1. On the environment's canvas, click **Add from template** and pick a **Template**.
2. For a template with a volume, pick the server under **Keep its data on**.
3. Click **Stage**, or **Stage and make its volume** and approve with your passkey.

A template with a volume deploys its services straight away, since the volume's first copy has
to start on the server you picked. Give a web app such as Grafana a [domain](../services/domains.md)
to open it.

From the CLI, `ployz template ls` lists them and `ployz template show mysql` shows what one adds.
`ployz template install mysql` stages it. Then run `ployz volume add mysql-data --server SERVER`,
or `ployz deploy` for a template without a volume.

A template refuses a service name or a volume that's already in the environment.

Next: [run your own image](../deploy/docker-image.md).
