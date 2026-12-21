---
title: Databases
description: Run Postgres, MySQL, MongoDB or Redis next to your app, connect to it, and back it up.
---

Ployz adds Postgres, MySQL, MariaDB, MongoDB, Redis or Valkey to your environment from a
[template](../cli/templates.md), with a volume for its data. After that, it's an ordinary service you can change like any other.

> [!WARNING]
> A database lives on one server, and moving it to another isn't available in this release. Keep
> [backups](#back-up-a-database).

## Add a database

1. On your environment's canvas, click **Add from template**.
2. Pick a database.
3. Under **Keep its data on**, pick the server that holds its data.
4. Click **Stage and make its volume**, and approve with your passkey.

| Template | Service | Image | Port | Volume |
| --- | --- | --- | --- | --- |
| Postgres and Adminer | `postgres`, user `app`, database `app` | `postgres:17-alpine` | 5432 | 10 GB |
| MySQL | `mysql`, user `app`, database `app` | `mysql:9` | 3306 | 10 GB |
| MariaDB | `mariadb`, user `app`, database `app` | `mariadb:11` | 3306 | 10 GB |
| MongoDB | `mongodb`, user `mongo` | `mongo:8` | 27017 | 10 GB |
| Redis, Valkey | `redis` or `valkey`, saving every write to disk | `redis:8-alpine`, `valkey/valkey:9-alpine` | 6379 | 5 GB |

Passwords are generated and [sealed](variables.md#seal-a-secret) where you install, so Ployz Cloud
never sees them: `POSTGRES_PASSWORD`, `MYSQL_PASSWORD` and `MYSQL_ROOT_PASSWORD` (`MARIADB_` for
MariaDB), and `MONGO_INITDB_ROOT_PASSWORD`. **Adminer** is a web page to browse Postgres: give it a
[domain](domains.md) to open it. Redis and Valkey have no password, so keep them
[private](private-networking.md).

## Connect your app

Your app reaches the database at its [private address](private-networking.md), like
`postgres.internal`, so the connection stays on your servers' private network.

1. Read the password from a terminal: `ployz exec postgres -- printenv POSTGRES_PASSWORD`. For
   the others, print `MYSQL_PASSWORD`, `MARIADB_PASSWORD` or `MONGO_INITDB_ROOT_PASSWORD` from
   `mysql`, `mariadb` or `mongodb`.
2. In your app's **Variables**, add `DATABASE_URL` as a secret, like
   `postgres://app:PASSWORD@postgres.internal:5432/app`,
   `mysql://app:PASSWORD@mysql.internal:3306/app`,
   `mysql://app:PASSWORD@mariadb.internal:3306/app` or
   `mongodb://mongo:PASSWORD@mongodb.internal:27017`. A MongoDB URL that names a database, like
   `/app`, needs `?authSource=admin`.
3. Deploy.

## Connect from your laptop

Databases have no public address. To reach one from your computer, forward a port to it. This
is CLI-only for now ([install the CLI](../cli/overview.md) first):

```sh
# Forward 127.0.0.1:5432 to the database, until you press Ctrl-C
ployz service port-forward postgres 5432:5432

# In another terminal: read the password, then connect
ployz exec postgres -- printenv POSTGRES_PASSWORD
psql -h 127.0.0.1 -U app app
```

If 5432 is taken on your laptop, pick another local port, like `15432:5432`.

## Back up a database

[Back up its volume](backups.md) to your own S3 bucket for a copy off your servers. A backup holds
the files as they were, so the database may recover on first start, as after a power cut.

For a dump you can load anywhere, dump each database on a schedule from a computer you trust or a
CI job, and store the dumps away from your servers. A dump kept on the same server is lost with
it. Keep `-T`: it sends the dump to the file unchanged.

```sh
# Postgres
ployz exec -T postgres -- pg_dump -U app --format=custom app > postgres.dump

# MySQL
ployz exec -T mysql -- sh -c 'mysqldump --no-tablespaces -uapp -p"$MYSQL_PASSWORD" app' > mysql.sql

# MariaDB
ployz exec -T mariadb -- sh -c 'mariadb-dump -uapp -p"$MARIADB_PASSWORD" app' > mariadb.sql

# MongoDB
ployz exec -T mongodb -- sh -c 'mongodump -u mongo -p "$MONGO_INITDB_ROOT_PASSWORD" --archive' > mongo.archive

# Redis
ployz exec -T redis -- redis-cli --rdb - > redis.rdb
```

Restore a Postgres dump the same way, and try it before you need it:

```sh
ployz exec -T postgres -- pg_restore -U app --clean --if-exists -d app < postgres.dump
```

## Use a managed database instead

To keep your database at a provider such as Amazon RDS, Neon or PlanetScale, skip the template.
Add the provider's connection URL to your app as a secret variable named `DATABASE_URL`, then
deploy. If the provider only accepts known IP addresses, allow your servers' public IPs.

## Good to know

- **The password is set once.** A database reads its password only when it first sets up its
  volume. If you change the variable later, change it in the database too, or your app can't
  connect.
- **Redis can lose its last second of writes** if it crashes.
- **Deleting a database's service keeps its volume and data.**

Next: [run staging beside production](../environments/environments.md).
