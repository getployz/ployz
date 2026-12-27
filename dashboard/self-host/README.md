# Self-host Ployz Cloud

Ployz Cloud is the dashboard at ployz.dev. This guide runs your own copy with Docker Compose, from
[`compose.yml`](compose.yml) and [`.env.example`](.env.example). Your apps run on your servers
either way: self-hosting moves only the dashboard.

Your servers hold what they run, the versions they ran and your automatic deploy rules. Ployz
Cloud keeps sign-ins, organizations and members, each environment's staged changes, and
connections to GitHub and your servers in Postgres, and, with the `observe` profile, log and
metric history in ClickHouse. Its worker deploys only what a person signed: a deploy handed off
from the dashboard, a push your servers build under a rule, and new images of a tag a rule
follows.

```mermaid
flowchart LR
  people["Browsers, the ployz CLI, GitHub webhooks, your servers"] -- https --> proxy["Your TLS proxy or tunnel"]
  proxy --> web
  subgraph compose["compose.yml"]
    web --> postgres[("Postgres")]
    worker --> postgres
    web --> inngest["Inngest"]
    worker --> inngest
    inngest --> redis[("Redis")]
  end
  compose -- "relay.ployz.dev" --> servers["Your servers"]
```

A self-hosted Cloud still uses Ployz-hosted services, so its host needs outbound https to them:
the relay at `relay.ployz.dev`, which reaches your servers; hosted DNS at `dns.ployz.app`, which
gives each organization its generated domain; and GitHub. Your servers install from `ployz.sh` and
GitHub releases, and send logs and metrics to your Cloud's address.

It has no billing, so no feature waits on a plan. It has no Ployz support access and no uptime
checks: services show no up or down status. Email, the Ployz agent, analytics, and log and metric
history stay off until you turn them on in [step 2](#2-configure).

## Choose where it runs

You need a Linux server with Docker Compose that runs `linux/amd64` images, and a public https
address for the dashboard, like `https://cloud.example.com`, from a proxy or a tunnel.

Your proxy and a Ployz server that takes web traffic both need ports 80 and 443. On one server the
proxy wins: Ployz shows
[**Something else answers on port 80 of …**](../../docs/user/troubleshooting/app-not-reachable.md#something-else-answers-on-port-80)
and that server stops serving your apps' domains.

| Your setup | What to do |
| --- | --- |
| A separate server for Ployz Cloud | Put Caddy or nginx on it, as in [step 3](#3-start-it). |
| One server for everything | Skip the proxy. Publish Ployz Cloud with a [Cloudflare Tunnel](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/) to `http://localhost:3000`, so ports 80 and 443 stay free for your apps. |
| A server where only Ployz Cloud's proxy uses 80 and 443 | On the server's page, turn off **Takes web traffic** under **Web traffic** and click **Stop**. Your apps' domains then need another server. |

## 1. Create the GitHub apps

Ployz Cloud needs an OAuth App for signing in and a GitHub App for reading repositories. In both,
replace `https://cloud.example.com` with your address.

**OAuth App**, under **Settings → Developer settings → OAuth Apps**:

| Field | Value |
| --- | --- |
| Homepage URL | `https://cloud.example.com` |
| Authorization callback URL | `https://cloud.example.com/api/auth/callback/github` |

Keep its **Client ID** and a new client secret for step 2.

**GitHub App**, under **Settings → Developer settings → GitHub Apps**, on your account or your
GitHub organization:

| Field | Value |
| --- | --- |
| Homepage URL | `https://cloud.example.com` |
| Callback URL | `https://cloud.example.com/api/github/callback` |
| Request user authorization (OAuth) during installation | Checked |
| Webhook URL | `https://cloud.example.com/api/github/webhook`, with **Active** checked |
| Webhook secret | The output of `openssl rand -hex 32` |
| Repository permissions | Contents: Read-only. Metadata: Read-only. |
| Organization permissions | Members: Read-only |
| Subscribe to events | Push |

Push is what makes [each push deploy](../../docs/user/deploy/github.md#deploy-on-push). Members lets
Ployz Cloud check that the person connecting a GitHub organization owns it.

> [!WARNING]
> Give the app no permission to write. It must not be able to change code: your Ployz Cloud holds its
> key, and anyone who can push to a branch that deploys on push can read that service's secrets.

Then generate a private key and a client secret on the app's page, and note its **App ID**, its
**Client ID**, and its slug, the name in its URL `github.com/apps/<slug>`.

**One app for both.** You can skip the OAuth App and sign in with the GitHub App: set
`GITHUB_CLIENT_ID` and `GITHUB_CLIENT_SECRET` to the GitHub App's client ID and secret. The GitHub
App then needs the account permission Email addresses: Read-only, and both Callback URLs:
`https://cloud.example.com/api/github/callback` first, since GitHub sends a fresh installation back
to the first, and `https://cloud.example.com/api/auth/callback/github` second. Every sign-in then
hands Ployz Cloud a token that can do what the GitHub App can, in every repository the person
reaches. With a separate OAuth App, a sign-in token only reads the person's profile and email
addresses.

## 2. Configure

1. Download the compose file and the example settings from the latest
   [release](https://github.com/getployz/ployz/releases) into a new directory:

   ```sh
   mkdir ployz-cloud && cd ployz-cloud
   curl -fsSLo compose.yml https://github.com/getployz/ployz/releases/latest/download/ployz-cloud-compose.yml
   curl -fsSLo .env https://github.com/getployz/ployz/releases/latest/download/ployz-cloud.env.example
   ```

   `releases/latest` is the newest stable release. For a beta, replace `latest/download` with
   `download/<tag>`, like `download/v0.5.0-beta.1`.

2. Generate the secrets:

   ```sh
   for name in POSTGRES_PASSWORD BETTER_AUTH_SECRET APP_ENCRYPTION_SECRET INNGEST_EVENT_KEY INNGEST_SIGNING_KEY; do
     echo "$name=$(openssl rand -hex 32)"
   done
   ```

3. Fill in `.env`:

   | Variable | Value |
   | --- | --- |
   | `APP_URL` | Your public address, like `https://cloud.example.com`, with the scheme browsers use: on `https` served over plain http, no one stays signed in. |
   | `POSTGRES_PASSWORD`, `BETTER_AUTH_SECRET`, `APP_ENCRYPTION_SECRET`, `INNGEST_EVENT_KEY`, `INNGEST_SIGNING_KEY` | The generated secrets |
   | `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET` | The OAuth App's client ID and secret |
   | `GITHUB_APP_ID`, `GITHUB_APP_SLUG` | The GitHub App's ID and slug |
   | `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET` | The GitHub App's client ID and secret, not the OAuth App's |
   | `GITHUB_APP_WEBHOOK_SECRET` | The GitHub App's webhook secret |
   | `GITHUB_APP_PRIVATE_KEY` | The whole private key PEM, in quotes |

   Leave every `POLAR_*` and `POSTHOG_*` variable unset: billing and product analytics are for
   ployz.dev only.

4. Turn on what you want. Each is off until you set it:

   | Feature | Set |
   | --- | --- |
   | Email | All four of `POSTSHIBA_API_KEY`, `POSTSHIBA_TEAM_ID`, `POSTSHIBA_CLUSTER_ID` and `MAIL_FROM`, to send through PostShiba. With only some set, Ployz Cloud doesn't start. Each person picks their emails under [Account → Notifications](../../docs/user/account/notifications.md). |
   | The [Ployz agent](../../docs/user/account/agent-sidebar.md) | `ANTHROPIC_API_KEY` |
   | Log and metric history, crash and disk space alerts | `CLICKHOUSE_PASSWORD` and `COMPOSE_PROFILES=observe`, as in [Keep logs and metrics in Cloud](#keep-logs-and-metrics-in-cloud-optional) |
   | [Analytics](../../docs/user/observe/analytics.md) | `ANALYTICS_ENABLED=true`, plus log and metric history |

> [!WARNING]
> Keep `APP_ENCRYPTION_SECRET` the same forever, and back it up with the Postgres volume
> `ployz-cloud-self-host_postgres-data`. It encrypts the credentials Ployz Cloud stores, such as
> how it reaches your servers and your generated domain's token, so a new value makes them
> unreadable.

### More than one install on a host

Compose names the project `ployz-cloud-self-host` in any directory, so a second copy replaces the
first install's containers and reuses its database. Give a second install its own
`COMPOSE_PROJECT_NAME` in its `.env`, such as `COMPOSE_PROJECT_NAME=ployz-staging`, and a different
`WEB_PORT`. Its volumes and network then start with that name instead, such as
`ployz-staging_postgres-data`.

Never change the name of an existing install: it selects a different volume, and the database
looks empty.

## 3. Start it

1. Start everything. The `migrate` service creates or updates the database tables, then `web` and
   `worker` start:

   ```sh
   docker compose up -d
   ```

   If `POSTGRES_PASSWORD`, `INNGEST_EVENT_KEY` or `INNGEST_SIGNING_KEY` is empty, or
   `PLOYZ_CLOUD_VERSION` with a checkout's `compose.yml`, `docker compose up` starts nothing and
   Compose names the variable. If another required variable is missing or malformed, nothing after
   `migrate` starts, and `docker compose logs migrate` names each variable to fix.

2. Point your proxy or tunnel at port 3000, or at `WEB_PORT` if you set it. With Caddy on the same
   server, the whole config is:

   ```
   cloud.example.com {
     reverse_proxy localhost:3000
   }
   ```

   Ployz Cloud listens only on `127.0.0.1`, so other computers can't skip your proxy. If your proxy
   or `cloudflared` runs in a Docker container on this server, attach it to the
   `ployz-cloud-self-host_default` network and point it at `http://web:3000`. If your proxy runs on
   another server, set `WEB_BIND` to a private address of this server that only the proxy reaches.
   Never `0.0.0.0`: ports Docker publishes skip firewalls like UFW, so anyone could reach Ployz
   Cloud over plain http, past your proxy's TLS and rate limits.

3. Run `docker compose ps`. Ployz Cloud is ready when `worker` shows **healthy**.

## 4. Sign in and add a server

1. Open your address and sign in with GitHub.
2. In **Organization → GitHub**, click **Connect GitHub**, then install and authorize the GitHub
   App. See [Who owns the connection](../../docs/user/deploy/github.md#who-owns-the-connection)
   for which accounts you can connect.
3. [Add a server](../../docs/user/servers/add-a-server.md). The server Ployz Cloud runs on isn't one
   until you add it. The command **Add server** gives you already names your address and installs
   the release your Ployz Cloud runs.

The CLI signs in to ployz.dev unless you name yours. Give the address alone: `ployz login` and
`ployz server add` refuse one with a user name, a password, a query or a fragment.

```sh
ployz login --cloud-url https://cloud.example.com
```

Agent apps such as Claude
[connect](../../docs/user/account/connect-an-agent.md) to `https://cloud.example.com/mcp`, the
address in `APP_URL`. On a plain `http://` address, `/mcp` and `/connect` answer `404`, and agents
use [`ployz mcp`](../../docs/user/cli/overview.md#give-the-agent-ployz-tools) instead.

## Keep logs and metrics in Cloud (optional)

Every server connected to your Cloud [sends it](../../docs/user/observe/logs.md#logs-sent-to-ployz-cloud)
its services' logs, CPU, memory, network and disk use, crashes, and, where analytics is on, the
requests to your domains. A server keeps no metrics history, and a service's logs only as long as
its container, so your Cloud keeps the history. Without the `observe` profile it keeps none: a
server that sends gets `503` and keeps what it has, charts say **Metrics aren’t enabled**, and the
Logs page says **Log history isn’t set up** and searches only the lines it loaded.

The profile adds ClickHouse and a Collector, neither published on a port, and keeps 30 days of
history.

1. Add a generated `CLICKHOUSE_PASSWORD` and the profile to `.env`:

   ```sh
   echo "CLICKHOUSE_PASSWORD=$(openssl rand -hex 32)" >> .env
   echo "COMPOSE_PROFILES=observe" >> .env
   ```

   With `COMPOSE_PROFILES` in `.env`, every `docker compose` command in this directory, such as
   `up`, `pull`, `ps` and `logs`, includes the profile's services.

2. Start them. The tables are created on every start:

   ```sh
   docker compose up -d
   ```

Ployz Cloud files each record under the organization that owns the server that sent it, and a
server can't claim another organization's. Cloud answers a server once the Collector has put the
batch on disk in the `observe-collector-queue` volume, so a Collector restart or a ClickHouse outage
loses nothing. The queue holds up to 2 GiB; when it's full, Cloud answers `503` and the server sends
the batch again later. Keep that volume through upgrades, and back up
`ployz-cloud-self-host_clickhouse-data` to keep the history.

Ployz masks the values it sealed before a server sends a line, on a
[best-effort basis](../../docs/user/observe/logs.md#secrets-in-logs). Don't print secrets from your
services.

## Upgrade

Pick the release on the [releases page](https://github.com/getployz/ployz/releases). On a beta,
pick the newest release marked **Pre-release**: `releases/latest` is the newest stable release, so
it would move a beta back. Set `VERSION` to its tag and run the rest. It refuses a tag older than
the one you run:

```sh
VERSION=vX.Y.Z
current=$(docker compose config --images | sed -n 's|^ghcr.io/getployz/ployz-cloud:||p' | head -n 1)
verdict=$(awk -v from="$current" -v to="$VERSION" '
  function key(tag, p, n) {
    if (tag !~ /^v[0-9]+\.[0-9]+\.[0-9]+(-[a-z]+\.[0-9]+)?$/) return ""
    n = split(substr(tag, 2), p, "[.-]")
    return sprintf("%06d.%06d.%06d.%s.%06d", p[1], p[2], p[3], n > 3 ? "a" p[4] : "z", p[5])
  }
  BEGIN {
    if (key(to) == "") print "Set VERSION to a release tag, like v1.2.3 or v1.2.3-beta.4."
    else if (key(from) == "") print "Could not read the current release from compose.yml."
    else if (key(to) < key(from)) print to " is older than " from ". Not downgrading."
  }')
if [ -n "$verdict" ]; then
  echo "$verdict"
else
  curl -fsSLo compose.yml "https://github.com/getployz/ployz/releases/download/$VERSION/ployz-cloud-compose.yml" &&
    docker compose pull &&
    docker compose up -d
fi
```

`docker compose up -d` runs `migrate` first, which applies the release's database changes; if it
fails, `docker compose logs migrate` says why. It can take up to 30 minutes, since `worker` finishes
the deploys it's running before it stops.

To roll back, download the older release's `compose.yml` by hand. An image older than the database
refuses to start and names its version. Set `PLOYZ_ALLOW_OLDER_IMAGE=1` in `.env` to start it
anyway: it starts with a warning, and requests that need the newer tables fail. Remove the setting
once you run a newer image again.

## Good to know

- **Back up one volume.** Everything Ployz Cloud stores, organizations and staged changes
  included, is in `ployz-cloud-self-host_postgres-data`, which needs the same
  `APP_ENCRYPTION_SECRET`. Your services' settings live on your servers, not here.
- **Keep Ployz Cloud upgraded.** When your servers run a newer release than your Ployz Cloud,
  **Add server** refuses. Upgrade Ployz Cloud, or add the server with `ployz server add` from an
  up-to-date CLI.
- **Turn off anything in your proxy that adds scripts to pages.** The dashboard runs only its own, so
  an added one, like Cloudflare Rocket Loader, is blocked or stops the page from loading.
- **Rate-limit requests in your proxy.** Ployz Cloud limits only sign-in and sign-up attempts
  per address, including failed `ployz` sign-ins: 20 a minute and 100 an hour. On a public
  instance, set a per-address limit on `/api/` and `/auth/` in your proxy or tunnel. Leave out `/api/github/webhook`, since GitHub doesn't resend a rejected
  delivery, and leave room for servers that share one address.
- **Pass each client's own address.** Ployz Cloud takes it from `X-Forwarded-For` when your proxy
  reaches it from a private or local address, as in the setups above; Caddy and `cloudflared` add
  that header. Otherwise every client shares the proxy's address, and someone guessing tokens can
  lock every `ployz` user out for up to an hour.
- **Adding a GitHub permission later.** Existing installations keep working without it until their
  owner approves the new permissions on GitHub.
- **No root, no telemetry.** `web` and `worker` run as the unprivileged `node` user and don't
  contact a cloud provider's metadata address at startup. `web` starts OpenTelemetry only when you
  set an `OTEL_*` variable, and `worker` sends each deploy's trace to your own `observe` Collector
  unless you set `OTEL_EXPORTER_OTLP_ENDPOINT`.
- **Restarting Postgres.** While it's down, pages say **This page couldn't load**, and they come
  back by themselves within seconds of Postgres starting.
- **Warnings in the logs.** `web` and `worker` print deploy warnings as one JSON line each, with
  values shown as `[redacted]`. `PLOYZ_SDK_LOG` replaces the default filter,
  `ployz=warn,ployz_core=warn,ployz_sdk=warn`, in `tracing` syntax.
