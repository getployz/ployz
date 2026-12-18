<p align="center">
  <img src="dashboard/public/assets/logo-mark.svg" width="56" height="56" alt="Ployz">
</p>

<h1 align="center">Ployz</h1>

<p align="center">
  <strong>The agent-first platform for servers you rent.</strong>
  <br>
  A Rust orchestrator over WireGuard built to scale across providers. Not a Docker Compose or Swarm wrapper.
</p>

<p align="center">
  <sub>Apache-2.0 · Free on unlimited servers · 0 MB panel on your VPS · Leave anytime</sub>
</p>

<p align="center">
  <a href="https://ployz.dev">Website</a> · <a href="#run-it-with-your-coding-agent">Agents</a> · <a href="#how-ployz-compares">Compare</a> · <a href="#feature-catalog">Features</a> · <a href="#declare-your-stack-in-ployzts">ployz.ts</a> · <a href="#quick-start">Quick start</a> · <a href="docs/user/README.md">Docs</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/ployz-dashboard-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/readme/ployz-dashboard-light.png">
    <img alt="Ployz dashboard showing App and 25-service Sentry groups on a multi-provider canvas, a staged ClickHouse move from hetzner-fsn1 to digitalocean-fra1, and the built-in Ployz agent sidebar." src="docs/readme/ployz-dashboard-light.png" width="890">
  </picture>
</p>

Ployz turns any Linux servers you rent (Hetzner, OVHcloud, Netcup, DigitalOcean, bare metal, or a machine under your desk behind NAT) into one encrypted WireGuard mesh your coding agent can run. Hand deploys, databases, live volume resizes, and cross-server moves to your agent behind passkey guardrails, push from GitHub with Railpack or a Dockerfile, and launch multi-service stacks like 25-service Sentry or 12-service Supabase from built-in templates.

## Run it with your coding agent

Paste this into your coding agent.

```text
Set me up for Ployz: https://ployz.dev/agents.md
```

It installs the CLI, signs you in, and registers `ployz mcp`. Every CLI command prints structured `--json`, so your agent runs the same operations you do: deploys, databases, logs, metrics, live volume resizes, server joins, and rollbacks. By default, agent deploys and destructive actions wait on the canvas for your passkey.

No terminal? Add `https://ployz.dev/mcp` as a remote MCP server (`dev.ployz/ployz` in the [MCP Registry](https://registry.modelcontextprotocol.io/v0/servers?search=dev.ployz/ployz) and on [Glama](https://glama.ai/mcp/connectors/dev.ployz/ployz)).

```text
> ClickHouse hit its 20 GB cap on hetzner-fsn1. Grow it to 40 GB and move it to digitalocean-fra1.
$ ployz volume set clickhouse-data --size 40 --wait
$ ployz volume mirror clickhouse-data --to digitalocean-fra1 --wait
$ ployz service move clickhouse --to digitalocean-fra1
$ ployz deploy
```

## How Ployz compares

| | **Ployz** | **Managed PaaS** (Railway, Render) | **Coolify / Dokploy** |
|---|---|---|---|
| **Coding agents & IaC** | Built-in agent sidebar, local + remote MCP, `--json` CLI, passkey guardrails by default, TypeScript `ployz.ts` | Partial CLI/API, PaaS lock-in | API tokens without per-deploy passkey approval |
| **Monthly cost** | Your VPS (~$7 to $15/mo). Ployz is free on unlimited servers | $50 to $250+/mo metered per vCPU, RAM, and database | Bigger VPS for a 2 GB panel, or paid cloud |
| **Multi-server scaling** | Custom Rust orchestrator (`ployzd`) over WireGuard. Up to 50 replicas, Caddy HTTPS on every public box, zero rented LB | Metered per replica and region | Coolify: no traffic spreading or Compose multi-server. Dokploy: Docker Swarm + external registry |
| **Heavy stacks & volumes** | Native templates (25-service Sentry, 12-service Supabase). Capped volumes grow live and move across servers | Metered volumes, vendor lock-in | Uncapped host Docker volumes; one runaway disk can take the server down |
| **Panel on your VPS** | **0 MB** (free hosted Ployz Cloud or self-host the Apache-2.0 dashboard) | Managed | ~2 GB RAM and 30 GB disk living on your server |
| **Security model** | Client-signed deploys, no standing root SSH, terminal-sealed secrets. Even a hacked dashboard can't push new code | Vendor-controlled | Panel holds SSH access to every managed server |
| **Included stack** | Git push, PR previews, staging sync, 30d logs & metrics, encrypted S3 backups, login-gated domains | Add-ons or separate tools for logs, metrics, backups | Deploy panel; bring your own mesh, monitoring, and LB |

One platform replaces your metered PaaS, external load balancer, VPN mesh, database markup, log host, metrics tool, backup scripts, and internal auth proxy. Read the full [Ployz vs. Coolify comparison](https://ployz.dev/vs/coolify).

## Feature catalog

### Deploys and builds

- **Git push deploys from GitHub.** Deploy on push, wait for CI checks, filter by watch paths, and deploy multiple services from a monorepo.
- **Railpack, Dockerfiles, or any registry.** Build Node, Python, Go, Rust, Ruby, PHP, Java, and Elixir without a Dockerfile, bring your own Dockerfile, or pull from any public or private Docker registry.
- **Builds off your app servers.** Run builds on a dedicated build box (including one behind NAT) or GitHub Actions with build caching and resource limits, with zero container registry to maintain.
- **Zero-downtime swaps, staged diffs, and rollbacks.** Swap replicas behind HTTP health checks (custom port, up to 1-hour slow-boot timeout), run pre-deploy migrations, stage newer image or commit updates before shipping, review every diff, and undo or roll back from full deploy history.

### Multi-server WireGuard mesh and networking

- **Mix any providers plus NAT boxes.** Join Hetzner, OVHcloud, Netcup, DigitalOcean, Vultr, Scaleway, bare metal, and office or home machines behind NAT into one encrypted WireGuard network with `ployz server add`.
- **Up to 50 replicas and region placement.** Spread replicas across servers automatically, run global services, and keep an environment's services pinned to servers in one region.
- **Automatic Caddy HTTPS, zero rented load balancer.** Every server with a public IP serves HTTPS directly and routes each request to a healthy replica anywhere on the mesh. Includes free `ployz.app` addresses, custom domains, and Cloudflare Tunnel support for zero open ports.
- **Built-in Ployz login gate.** Put internal apps like Grafana or admin paths (`/ghost/*`) behind your organization's Ployz sign-in with zero extra auth proxy, while leaving paths like `/webhook/*` public.
- **Private DNS and request tracing.** Services reach each other across servers at `NAME.internal`, and `/.well-known/ployz/trace` reports which server and replica answered any request.

### Databases, capped volumes, and native templates

- **One-click databases.** PostgreSQL, MySQL, Redis, and MongoDB with sealed generated passwords, cross-service variable references (`${{ postgres.DATABASE_URL }}`), and local `ployz service port-forward`.
- **Built-in templates.** Install single-container tools or full multi-service stacks from the [template catalog](https://ployz.dev/templates) with `ployz template install`, including **Sentry (25 services)**, **Supabase (12)**, **Dify (12)**, **Plane (11)**, **Firecrawl (7)**, **LibreChat (7)**, **Langfuse (6)**, **Penpot (6)**, **n8n**, **ClickHouse**, **Immich**, **Directus**, **authentik**, **Grafana**, **Ghost**, and **Umami**, plus local `TemplateSpec` JSON files.
- **Capped volumes that grow live.** Hard storage limits on every managed volume plus a 10% OS disk reserve stop a runaway container like ClickHouse from filling `/` and taking down the whole server. Grow volumes live without restarting the service, and recover deleted volumes from 7-day trash.
- **Mirror, move, and restore across servers.** Mirror volumes to a second server, move stateful services across WireGuard with seconds of cutover keeping the same `.internal` address, and restore a mirror into the live volume if a server is lost.
- **Encrypted S3/R2 backups and read-only configs.** Scheduled hourly, daily, weekly, and monthly volume backups (kept up to 90 days) encrypted on your servers before uploading to your own S3-compatible bucket, plus mounted shared config files.

### Environments and pull-request previews

- **Staging with two-way sync.** Copy production into `staging` with empty volumes and fresh secrets, verify changes there, and sync diffs in either direction as a reviewable draft.
- **One-click PR previews.** Turn previews on once and every GitHub pull request gets a **Deploy as a preview** link, cloned from staging at its own HTTPS URL with isolated empty databases. Team pushes auto-redeploy, fork commits wait for your passkey, and merge or close cleans everything up.

### Coding agents, MCP, and `ployz.ts`

- **Built-in Ployz Agent sidebar.** Ask the dashboard's agent to inspect logs and metrics, spot OOM kills, resize volumes, and stage multi-server moves right on your canvas.
- **Local MCP, Remote MCP, and `--json` CLI.** Connect Claude Code, Codex, or Cursor over `ployz mcp`, connect claude.ai or ChatGPT over Remote MCP (`https://ployz.dev/mcp`, `dev.ployz/ployz`), or drive any CLI command with `--json`. Bringing a `docker-compose.yml`? Your agent reads it and adds each container and database as Ployz services.
- **Try without an account.** Let an agent spin up and test a stack in a sandbox before you claim it.
- **Passkey guardrails by default.** Agent deploys and destructive actions (deleting services, volumes, servers, or environments) pause on the canvas for your passkey approval by default, configurable per organization or environment.
- **TypeScript config in `ployz.ts`.** Export any running environment with `ployz init`, detect dashboard drift with `ployz plan`, and stage updates with `ployz apply`.

### Observability and alerts

- **30 days of searchable logs and metrics included.** Live-streaming service and build logs (removed services included), CPU, memory, network, and disk charts per service and server with deploys marked, and a unified activity feed.
- **Crash, OOM, offline, and 90%-disk alerts.** Email alerts included free across every server and service.
- **External uptime checks and cookie-free web analytics.** Included with Ployz Cloud Production.

### Security, teams, and zero lock-in

- **Zero-trust signed deploys.** Your servers only run container specs signed by keys you hold, with no standing root SSH connection. Even if Ployz Cloud were compromised, nobody could put new code on your servers.
- **Terminal-sealed secrets and cluster recovery.** Secrets sealed in your terminal open only on your servers and stay unreadable to Ployz Cloud. A recovery code unlocks your backup bucket even if you lose every server.
- **Unlimited team seats, CI keys, and self-hosting.** Owner, Admin, and Member roles, scoped `PLOYZ_KEY` CI deploy keys, Apache-2.0 source for the engine and dashboard, and apps that keep running on your servers if Ployz Cloud goes down or you leave.

Full guides live in [docs/user/](docs/user/README.md).

## Declare your stack in `ployz.ts`

Generate `ployz.ts` from any live environment with `ployz init`, or write it from scratch in TypeScript. No YAML.

```ts
import { project, service, domain, secret, ref, env, use } from "ployz";

const db = use("postgres@2");

const web = service("web", {
  repo: "acme/shop",
  branch: "main",
  root: "apps/web",
  replicas: env.name === "production" ? 4 : 1,
  domains: [
    domain.generated(),
    domain("acme.com", { only: "production" }),
    domain("admin.acme.com", { login: true }),
  ],
  env: {
    AUTH_SECRET: secret.generate(32),
    STRIPE_KEY: secret.elsewhere(),
    DATABASE_URL: ref("postgres", "DATABASE_URL"),
  },
});

export default project("acme", { services: [web, ...db.services], volumes: db.volumes });
```

```sh
ployz plan     # catches drift against edits made in the dashboard
ployz apply    # stages changes for review
ployz deploy
```

## Quick start

You need any Linux server with systemd you can reach as root over SSH ([requirements](docs/user/servers/add-a-server.md#what-you-need)).

1. Install the CLI.
   ```sh
   curl -fsSL https://ployz.sh | sh
   ```

2. Sign in to Ployz Cloud.
   ```sh
   ployz login
   ```

3. Add your first server. Ployz installs `ployzd`, Docker, Caddy, and WireGuard on it.
   ```sh
   ployz server add root@your-server
   ```

4. Ship a GitHub repo (and redeploy on every push), or install a built-in template.
   ```sh
   ployz github connect
   ployz project new acme
   ployz service add acme --repo you/acme
   ployz deploy
   ```
   ```sh
   # Or deploy a full multi-service template right away
   ployz template install sentry
   ployz deploy
   ```

Moving a critical app? Run through the [production checklist](docs/user/production-checklist.md) first.

## Pricing

Ployz is free on any number of your own servers, with unlimited projects, team members, custom domains, PR previews, 30-day logs and metrics, crash alerts, and S3 backups. You pay your hosting provider directly for the servers.

Turn on **Production** on [Ployz Cloud](https://ployz.dev) when you want external uptime checks (with downtime and recovery emails) and cookie-free web analytics. It costs $10/month with two servers included, then $5 per extra server.

## Self-hosting the dashboard

Run the dashboard yourself instead of Ployz Cloud. See [dashboard/README.md](dashboard/README.md#self-host) and [docs/user/self-hosting.md](docs/user/self-hosting.md).

## Contributing

Bug reports and feature requests go in [GitHub Issues](https://github.com/getployz/ployz/issues).

The repository holds two projects. [core/](core/README.md) is the Rust engine, CLI, and daemon, and [dashboard/](dashboard/README.md) is the TypeScript web dashboard.

## License

Ployz is licensed under [Apache-2.0](LICENSE).
