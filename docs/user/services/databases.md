---
title: Databases
description: Run PostgreSQL, MySQL, Redis or MongoDB next to your app, connect to it, and back it up.
---

Ployz adds PostgreSQL, MySQL, Redis or MongoDB to your environment in one step, with a volume
for its data, a generated password and the variables your app needs to connect. After that,
it's an ordinary service you can change like any other.

> [!WARNING]
> A database lives on one server. Add a [mirror](mirror-a-volume.md) of its volume
> to keep a backup on another of your servers, which you can [restore](restore-a-volume.md) or
> move the database to. A mirror isn't an offsite backup: see [Back up a database](#back-up-a-database).

## Add a database

1. On your project's canvas, click **Create**.
2. Choose **Database**, then **PostgreSQL**, **MySQL**, **Redis**, **MongoDB** or another database.
3. Its data goes on a 5 GB [volume](volumes.md). For more room, click the volume, open its
   **Settings**, type a new **Storage limit** and press Enter. After you deploy it, grow it on
   Ployz Cloud from the volume's panel, or change it with `ployz volume set NAME --size N`.
4. Click **Deploy**.

![Create → Database: PostgreSQL, Redis, MongoDB and MySQL](../images/database-preset-menu.png)

From the CLI, add the same database with `--template`:

```bash
ployz service add postgres --template postgres
```

It takes `postgres`, `mysql`, `redis` or `mongodb`, and an agent's `service_add` takes the same
`template`. From the CLI, `ployz` generates the password on your computer and seals it to your
pinned server key before submitting the batch, so Ployz Cloud never sees it. An agent's `service_add`
has Ployz Cloud generate and seal it to your servers straight away. Both wait for a server.

You get a service named after the database. Its connection variables are exported for your
other services to reference. They use Railway's names, like `PGHOST` and `PGPASSWORD`, so an
app moving from Railway can keep reading them.

The password is 32 random letters, made in your browser and
[sealed](variables.md#seal-a-secret) there, so Ployz Cloud never sees it. Only your servers
can open it, so **Database** waits for a server: until one is added, the menu says
**You need a server to deploy a template** with an **Add server** button, and after a lost key
it says **Run ployz recover on a server first**.

Each environment gets its own password. A [copy](../environments/environments.md) or a
[pull request's preview](../environments/preview-environments.md) starts with the password
**Not set**. Its first **Deploy** from the dashboard makes a new one in your browser, seals it
and deploys, all in the same click, so its new, empty volume sets up with
a password of its own. A `ployz deploy` of that copy before then is refused with
`postgres.POSTGRES_PASSWORD has no value yet. Deploy from the dashboard to make it.`, and so is a preview's
automatic deploy.

| | Version | Service | URL variable | Port | User |
| --- | --- | --- | --- | --- | --- |
| PostgreSQL | 18 | `postgres` | `DATABASE_URL` | 5432 | `postgres` |
| MySQL | 9.4 | `mysql` | `MYSQL_URL` | 3306 | `root` |
| Redis | 8.2 | `redis` | `REDIS_URL` | 6379 | `default` |
| MongoDB | 8.0 | `mongodb` | `MONGO_URL` | 27017 | `mongo` |

PostgreSQL and MySQL start with a database named `ployz`.

## Connect your app

1. Open your app's service, go to **Variables** and click **New Variable**.
2. Enter `DATABASE_URL` as the **Key**, and leave **Sealed** unticked: a sealed value can't
   hold a reference.
3. Enter `${{ postgres.DATABASE_URL }}` as the **Value** and click **Add**.
4. Click **Deploy**.

![The New Variable dialog suggesting postgres.DATABASE_URL as you type a reference](../images/variable-reference.png)

The URL points at the database's [private address](private-networking.md), like
`postgres.internal`, so the connection stays on your servers' private network. Ployz starts
the database before your app on every deploy. See [Variables](variables.md) for more on
references.

## Connect from your laptop

Databases have no public address. To reach one from your computer, forward a port to it. This
is CLI-only for now ([install the CLI](../cli/overview.md) first):

```sh
# Forward 127.0.0.1:5432 to the database, until you press Ctrl-C
ployz service port-forward postgres 5432:5432

# In another terminal: read the password, then connect
ployz exec postgres -- printenv POSTGRES_PASSWORD
psql -h 127.0.0.1 -U postgres ployz
```

If 5432 is taken on your laptop, pick another local port, like `15432:5432`.

## Back up a database

[Back up its volume](backups.md) to your own S3 bucket for a copy off your servers. A backup holds
the files as they were, so the database may recover on first start, as after a power cut.

For a dump you can load anywhere, dump each database on a schedule from a computer you trust or a
CI job, and store the dumps away from your servers. A dump kept on the same server is lost with
it. Dumps are CLI-only for now. Keep `-T`: it sends the dump to the file unchanged.

```sh
# PostgreSQL
ployz exec -T postgres -- pg_dump --format=custom > postgres.dump

# MySQL
ployz exec -T mysql -- sh -c 'mysqldump -u root -p"$MYSQL_ROOT_PASSWORD" --single-transaction "$MYSQL_DATABASE"' > mysql.sql

# Redis
ployz exec -T redis -- sh -c 'redis-cli -a "$REDIS_PASSWORD" --no-auth-warning --rdb -' > redis.rdb

# MongoDB
ployz exec -T mongodb -- sh -c 'mongodump --archive -u "$MONGO_INITDB_ROOT_USERNAME" -p "$MONGO_INITDB_ROOT_PASSWORD" --authenticationDatabase admin' > mongo.archive
```

Restore a PostgreSQL dump the same way, and try it before you need it:

```sh
ployz exec -T postgres -- pg_restore --clean --if-exists -d ployz < postgres.dump
```

## Use a managed database instead

To keep your database at a provider such as Amazon RDS, Neon or PlanetScale, skip the preset.
Add the provider's connection URL to your app as a sealed variable named `DATABASE_URL`, then
click **Deploy**. If the provider only accepts known IP addresses, allow your servers' public
IPs.

## Good to know

- **The password is set once.** PostgreSQL, MySQL and MongoDB read their password only when
  they first set up their volume. If you change the password variable later, change it in the
  database too, or your app can't connect. Redis reads `REDIS_PASSWORD` each time it starts.
- **A database added before Ployz 0.3.6 keeps its password as it is.** Its copies and previews
  get the same plain password rather than making a new one. To give each copy its own, set the
  password to `${{ secret(32, "a-zA-Z") }}` in the copy before it first deploys.
- **A database added before sealed passwords keeps its password as it is.** A plain generated
  password stays plain, and each copy makes its own plain one. A password you sealed by hand
  starts **Not set** in each copy until you set it in the copy's **Variables**.
- **Redis can lose its last minute of writes** if it crashes.
- **Deleting a database deletes its data.** Deleting its service in the dashboard also deletes
  its volume, unless another service mounts it. The deploy asks you to confirm first. A database
  without a volume shows **No volume** in its **Settings**: its data is lost on redeploy.

Next: [test changes in a preview environment](../environments/preview-environments.md).
