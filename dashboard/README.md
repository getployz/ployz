# Ployz Dashboard

Ployz Cloud: web UI, backend, and durable workflows. It authors each Deploy
Intent and drives Clusters through Machine RPC; it is not runtime authority.
The deployment engine and SDK live in [core/](../core/README.md).

## Develop

Run commands from `dashboard/`. Install Node and pnpm versions from `package.json`,
plus Rust (rustup) for the locally linked SDK (see [core](../core/README.md)).

```sh
pnpm install --frozen-lockfile
cp .env.example .env
docker compose up -d
# db:migrate opens the Config Store through the worker build, so build it first (and after worker code changes):
pnpm sdk && pnpm exec vite build --config vite.worker.config.ts
pnpm db:migrate
pnpm dev
# In a second terminal:
PORT=3001 INNGEST_DEV=1 pnpm start:worker
```

Configure `.env` before running migrations or starting the app. `pnpm dev` builds
the SDK and starts the app through Portless. `pnpm pr:check` runs CI's checks, for reproducing a CI failure locally.

Compose uses the stable project name `ployz-cloud` so moving the checkout keeps
the same database volume. If an existing local stack uses another project name,
retain it with `docker compose -p <existing-name>`.

## Environment

Web and worker read the same variables and exit with a `ConfigError` naming
what is missing or invalid.

| Variable | Required | Notes |
| --- | --- | --- |
| `DATABASE_URL` | yes | Postgres URL |
| `APP_URL` | yes | public URL of web |
| `BETTER_AUTH_SECRET` | yes | auth session secret |
| `APP_ENCRYPTION_SECRET` | yes | 32+ characters; encrypts stored credentials, keep it stable |
| `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET` | yes | GitHub OAuth App (sign-in); with `GITHUB_MINTER_URL`, the ID must be an OAuth App's (`Ov23…` or 20 hex digits), never the GitHub App's |
| `GITHUB_APP_ID`, `GITHUB_APP_SLUG`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_WEBHOOK_SECRET` | yes | GitHub App (repository access) |
| `GITHUB_APP_PRIVATE_KEY`, `GITHUB_APP_CLIENT_SECRET` | unless `GITHUB_MINTER_URL` | the App's key and client secret, held in Cloud; refused alongside `GITHUB_MINTER_URL` |
| `GITHUB_MINTER_URL`, `GITHUB_MINTER_ACCESS_KEY_ID`, `GITHUB_MINTER_SECRET_ACCESS_KEY` | no | all or none; the minter's Lambda Function URL and the IAM key that signs for it. Set, Cloud asks the minter (`minter/`) for every token and Actions call instead of holding the App's key |
| `INNGEST_EVENT_KEY`, `INNGEST_SIGNING_KEY` | yes | shared with the Inngest server |
| `PLOYZ_HOSTED_DNS_URL` | yes | Hosted DNS, which grants Cluster Domains: `https://dns.ployz.app/` for Ployz-hosted and Self-hosted Cloud; tests and local dev use a closed port |
| `INNGEST_BASE_URL`, `INNGEST_CONNECT_GATEWAY_URL` | no | Inngest API and Connect gateway; unset, they point at Inngest Cloud, so local and self-hosted setups set both |
| `BETTER_AUTH_TRUSTED_ORIGINS`, `PORT` | no | `PORT` defaults to 3000 |
| `POLAR_ACCESS_TOKEN`, `POLAR_WEBHOOK_SECRET`, `POLAR_PRODUCT_ID`, `POLAR_SERVER` | no | all or none; none disables billing and every Organization is unlimited |
| `UPTIME_ENABLED` | no | `true` on the dashboard when an uptime checker (`uptime/`) runs; unset hides uptime |
| `AUTOMATIC_UPGRADE_RELEASE_AGE_HOURS` | no | how old a release must be before automatic upgrades take it; defaults to `72`, `0` takes it as soon as it's out. Manual upgrades never wait |
| `ANALYTICS_ENABLED` | no | `true` on a Self-hosted Cloud to issue analytics salts and read pageviews; Ployz-hosted Cloud is always on |
| `OBSERVE_CLICKHOUSE_URL` | no | ClickHouse HTTP address web analytics read requests from; unset, the Analytics page is off. Self-host: `http://clickhouse:8123` with the observe profile |
| `CLICKHOUSE_USER`, `CLICKHOUSE_PASSWORD` | no | Credentials for it; the user defaults to `default` |
| `POSTHOG_KEY`, `POSTHOG_HOST` | no | product analytics, Ployz-hosted only; no key disables it. `POSTHOG_HOST` defaults to PostHog US Cloud; `pnpm posthog:backfill` sends existing users and Organizations once |

## Build and deploy

`pnpm build` compiles the native SDK and config WASM, then builds the web and
Connect worker into `.output/`. `Dockerfile.cloud` packages both in one image;
the root `Dockerfile` builds the same image from source, so Railway can deploy
any branch without CI:

| Process | Start command | Healthcheck |
| --- | --- | --- |
| Web | `npm start` | `/api/health` |
| Worker | `npm run start:worker` | `/ready` |

Run one worker alongside the web service. Both use the same application variables
and database; only web needs public ingress. The worker uses `INNGEST_BASE_URL`
for the Inngest API and, for a self-hosted gateway, set
`INNGEST_CONNECT_GATEWAY_URL=ws://inngest.railway.internal:8289/v0/connect`.
The equivalent local dev defaults are ports 8288 and 8289. Use different `PORT`
values when running both processes directly on the same host.

Connect registers the `ployz-cloud` functions automatically; web exposes no
`/api/inngest` route. Both processes run the same image.

On SIGTERM/SIGINT, Connect stops accepting new steps and finishes active steps
before the worker disposes database and SDK resources. Set Railway worker
`RAILWAY_DEPLOYMENT_DRAINING_SECONDS=1800` (or a longer operational allowance);
on Docker use the corresponding `stop_grace_period`. This is a shutdown grace
period, not a deployment execution timeout. A crash or forced kill can still
leave remote effects unknown; interrupted deployment steps are not blindly retried.

Run migrations once before a rollout, not independently on each process.

See [DESIGN.md](DESIGN.md) for product design.

### Cloud image deployment

The existing Cloud workflow reuses the matching SDK artifact (and the shared
kache/R2 compiler cache on misses), builds both entrypoints, and packages
`Dockerfile.cloud`. The final image smoke test loads the native SDK inside the
runtime container. CI uses Ubuntu 24.04; the runtime uses Node 24 on Debian Trixie
so its glibc supports that native artifact.

Railway builds web and worker from this repository's root `Dockerfile` on every
push to main, so both run the same commit within a build of each other. Web runs
migrations before it deploys; worker overrides the start command
(`node .output/worker/index.mjs`) and keeps its `/ready` healthcheck and
30-minute drain.

Each release tag also publishes `ghcr.io/getployz/ployz-cloud:<tag>` from the
same build, and attaches `ployz-cloud-compose.yml` (pinned to that tag) and
`ployz-cloud.env.example` to the GitHub release.

## Self-host

[`self-host/README.md`](self-host/README.md) is the operator guide: the GitHub apps, `.env`,
starting, upgrading and the `observe` profile, for [`self-host/compose.yml`](self-host/compose.yml).

The one-shot `migrate` service runs `db:migrate` on every `docker compose up`, before web and
worker start: Cloud's migrations, then it opens the Config Store once so the Store's own migrations
run too. A failure in either exits non-zero, and web and worker don't start. An image older than
the database refuses `db:migrate`, web and worker (`scripts/check-schema.ts`), naming its version;
`PLOYZ_ALLOW_OLDER_IMAGE=1` starts it anyway, with a warning. Hosted web runs the same check, so a
Railway rollback past a migration needs that variable on web.
