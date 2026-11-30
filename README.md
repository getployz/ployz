<p align="center">
  <img src="dashboard/public/assets/logo-mark.svg" width="64" height="64" alt="Ployz">
</p>

<h1 align="center">Ployz</h1>

<p align="center">
  <strong>The agent-first platform for your own servers.</strong>
  <br>
  Preview environments on servers you own. One command from a fresh server to https.
</p>

<p align="center">
  <a href="https://ployz.dev">Website</a> · <a href="#use-it-with-your-agent">Agents</a> · <a href="#quick-start">Quick start</a> · <a href="#status">Status</a> · <a href="#self-hosting-the-dashboard">Self-host</a>
</p>

Ployz turns Linux servers you rent into a platform your coding agent can run. It builds your app,
gives it an https address and runs its databases and workers next to it. Any pull request can get
its own preview environment. Start with one server and add more when you need them.

<p align="center">
  The workflow of the hosted platforms you like, on servers you rent.
  <br><br>
  <img src="docs/readme/platforms.svg" width="560" alt="Logos of Vercel, Railway, Fly.io, Render, Netlify and Heroku">
  <br>
  <sub>Six hosted platforms. Ployz isn't affiliated with any of them.</sub>
</p>

## Use it with your agent

Paste this into your coding agent.

```text
Set me up for Ployz: https://ployz.dev/agents.md
```

It installs the CLI and the Ployz skill, signs you in and registers the Ployz MCP tools. From
then on it runs the same commands you would: it deploys, adds databases, reads logs and metrics,
scales services and rolls back.

An agent app with no terminal can add `https://ployz.dev/mcp` as a remote MCP server instead
([how](docs/user/account/connect-an-agent.md)). The server is `dev.ployz/ployz` in the
[MCP Registry](https://registry.modelcontextprotocol.io/v0/servers?search=dev.ployz/ployz) and on
[Glama](https://glama.ai/mcp/connectors/dev.ployz/ployz).

```text
> web got slow when traffic picked up. Find out why, then run it on both servers.
$ ployz metrics web               # CPU, memory, network and disk
$ ployz logs web --since 1h       # what web printed in the last hour
$ ployz set web.replicas=2        # Staged web.replicas in shop/production.
$ ployz deploy
```

## What's different

- **The CLI does what the dashboard does.** Commands print JSON with `--json`, so your agent can
  run the whole platform. Every deploy, stop or restart your agent asks for through `ployz mcp`
  waits for you to approve it, and a change that would delete a service, a volume or a domain
  asks a person first.
- **A preview environment for any pull request.** Turn previews on once, and each open pull
  request gets a **Deploy as a preview** link. One click runs the pull request's code as a copy of
  staging at its own https address, with its own empty databases. Each push from a member
  redeploys it, and it's deleted when the pull request closes.
- **Review before you deploy.** Edits from the dashboard, the CLI or an agent wait as a draft. You
  read the diff, then deploy it.
- **One private network across your servers.** Add a server with `ployz server add`. Your servers
  share a WireGuard network, and a service runs up to 50 replicas across them. A service with a
  volume runs on the server that holds its data, one replica by default.
- **Apps that outlive Ployz Cloud.** Your apps keep running on your servers if Ployz Cloud is down
  or goes away. The engine and the dashboard are open source.

## Quick start

You need a Linux server with systemd that you can reach as root over SSH. See the
[server requirements](docs/user/servers/add-a-server.md#what-you-need).

1. Install the CLI.
   ```sh
   curl -fsSL https://ployz.sh | sh
   ```

2. Sign in to Ployz Cloud.
   ```sh
   ployz login
   ```

3. From your app's directory, point Ployz at your server.
   ```sh
   ployz up --server root@your-server
   ```

   Ployz installs itself on the server, builds your app and prints its https address.

4. Deploy on every push.
   ```sh
   ployz github connect                # install the Ployz GitHub App
   ployz set shop.repository=you/shop  # build from GitHub instead of uploads
   ployz deploy
   ```

   `ployz up` names the service after your app's directory, here `shop`.

5. Give pull requests a preview. Copy production into `staging` with
   `ployz env new staging --from production`, then `ployz deploy --env staging`. In Ployz Cloud,
   open **Preview settings**, pick `staging` for previews to copy, and turn previews on with your
   passkey. Each open pull request then gets a **Deploy as a preview** link. See
   [Preview environments](docs/user/environments/preview-environments.md).

## How it works

Each server runs a small Ployz daemon next to Docker. Your servers share a WireGuard network and
keep each other up to date. Every server serves https itself through Caddy, so there's no load
balancer to rent. The dashboard and the CLI tell your servers what to run. Once deployed, your
apps depend on neither. Generated `ployz.app` addresses use Ployz's DNS. A custom domain with an
A record pointing at your servers doesn't.

## Status

**Can I move a production app?** Yes, if the gaps below are fine for you. If you need managed
backups and automatic failover today, wait. Ployz is young and changes quickly. Work through the
[production checklist](docs/user/production-checklist.md) first.

- **You look after the OS.** Ployz doesn't install OS updates.
- **No offsite backups yet.** Volume mirrors keep a copy on another server. Dump your databases
  on a schedule and keep the dumps off your servers, or keep your hosted database.
- **No automatic failover.** If a server dies, what ran only there stops. Replicas on other
  servers keep running.
- **Rollback is by hand.** Roll back to an earlier deployment or saved version from the deploy
  history. A failed deploy doesn't undo itself.
- **Docker Compose files don't run as they are.** Your coding agent reads one and adds each
  container as its own service.
- **Alerts are email only.** Ployz Cloud emails you when a service crashes. With Production it also
  emails you when a service goes down.

**Soon:** offsite backups and automatic rollback of a failed deploy.

## Pricing

Ployz is free on your own servers, custom domains included. Your hosting provider bills you for
the servers.

Mark your cluster as production on [Ployz Cloud](https://ployz.dev) when you depend on it. That is
$10 a month with two servers included, then $5 for each extra server. Production pays for what
Ployz Cloud runs for you: uptime checks from outside your servers with an email when a service goes
down, and web analytics for your domains. Longer log and metrics history is next.

Without Production, Ployz keeps checking and counting. You see the results once you add it.

## Self-hosting the dashboard

Run the dashboard yourself instead of Ployz Cloud. See [dashboard/README.md](dashboard/README.md#self-host).

## How Ployz is built

Agents write most of Ployz. I design the loop they run in, and I answer for what comes out of it.

Every change ships as a small PR. The agent has to prove it by running Ployz the way you would,
on real servers. If it can't show me that, it doesn't merge. Low-risk PRs merge once the checks
pass. The orchestrator, networking and anything touching your data get a human review first.

When an agent gets something wrong, we turn the mistake into a lint rule or a test. Every mistake
makes the system stricter, and that's the part I trust.

## Contributing

Bug reports and feature requests go in [GitHub Issues](https://github.com/getployz/ployz/issues).

The repository holds two projects. [core/](core/README.md) is the engine, CLI and daemon, in Rust.
[dashboard/](dashboard/README.md) is Ployz Cloud, in TypeScript. Each README explains how to build it.

## License

The engine in `core/` is [Apache-2.0](core/LICENSE). The dashboard in `dashboard/` is [AGPL-3.0](dashboard/LICENSE).
