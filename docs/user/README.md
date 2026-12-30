# Ployz docs

Ployz turns your Linux servers into a deployment platform: signed deploys,
environments, databases and https, on servers you own. These docs cover the dashboard
at [ployz.dev](https://ployz.dev).

Writing or editing a page? Read [STYLE.md](STYLE.md) first.

## Start here

New to Ployz? Follow these steps from a first deploy to real users.

1. **Deploy an example app:** [Quick start](getting-started/quick-start.md)
2. **Deploy your own app:** [Deploy a Docker image](deploy/docker-image.md)
3. **Configure it:** [Variables](services/variables.md) and [Databases](services/databases.md)
4. **Test changes:** [Environments](environments/environments.md)
5. **Get ready for production:** [Production checklist](production-checklist.md)

## Getting started

- [Introduction](getting-started/introduction.md): whether Ployz fits, what you need, what it costs
- [Quick start](getting-started/quick-start.md): an example app on your server at an https address
- [The basics](getting-started/the-basics.md): how your app is organized and how a change ships

## Deploy

- [Deploy from GitHub](deploy/github.md): connect GitHub and read repositories; builds from GitHub aren't in this release
- [Deploy a Docker image](deploy/docker-image.md): public images, new versions, the start command
- [Deploy your changes](deploy/deployments.md): staged changes, Deploy, approving what runs, deploying from the CLI
- [Follow a deployment](deploy/follow-a-deployment.md): how a deploy went on each server, old replicas left running
- [History and rollback](deploy/history-and-rollback.md): the versions your servers keep, and rolling back to one
- [Deploy without downtime](deploy/zero-downtime.md): how replicas are replaced, deploys that stop partway, servers cut off

## Services

- [Services](services/services.md): add, restart, stop or delete a service
- [Service settings](reference/service-settings.md): what each field does
- [Variables](services/variables.md): variables and secrets
- [Databases](services/databases.md): Postgres and Redis from templates, connecting, backups
- [Volumes](services/volumes.md): files that survive deploys
- [Configs](services/configs.md): text files mounted read-only into a service
- [When a volume's server goes down](services/move-copy-or-restore-a-volume.md): what still works without mirrors or moves
- [Back up volumes](services/backups.md): keep copies of the volumes you choose in your own S3 bucket
- [Domains](services/domains.md): generated addresses, custom domains, https
- [Cloudflare Tunnel](services/cloudflare-tunnel.md): serve your apps through a tunnel instead of open ports
- [Private networking](services/private-networking.md): how services reach each other
- [Scaling and multiple servers](services/scaling.md): replicas, more servers, when a server goes down
- [Regions](services/regions.md): give servers a region, and names that show in Ployz Cloud

## Environments

- [Environments](environments/environments.md): production and staging side by side
- [Preview environments](environments/preview-environments.md): test a branch in an environment of its own

## Builds

- [How builds work](builds/overview.md): why builds from GitHub aren't in this release, and what to do meanwhile
- [Build resources and cache](builds/build-resources-and-cache.md): clear a server's build cache

## Servers

- [Add a server](servers/add-a-server.md): requirements, the install command, the ports to open
- [Manage servers](servers/manage-servers.md): status, what runs where, draining, web traffic, regions
- [Devices and keys](servers/devices-and-keys.md): approve a device, add a passkey, pin your cluster's key, agent keys
- [Upgrade servers](servers/upgrade-servers.md): by hand or automatically, Stable or Beta, from the CLI
- [Remove a server](servers/remove-a-server.md): remove or forget a server
- [Recovery code](servers/recovery-code.md): see who keeps a copy of the key that opens your sealed values, print an optional code, and recover after you lose every server

## Observe

- [Logs](observe/logs.md): what your services print, live and from Cloud's history
- [Metrics](observe/metrics.md): CPU, memory, network and disk per server, and per service from the CLI
- [Activity](observe/activity.md): deploys, crashes, healthcheck changes and servers joining or leaving, in one list
- [Uptime](observe/uptime.md): checks from outside your servers, not set up for new services in this release
- [Analytics](observe/analytics.md): visitors, pages, sources and goals per Environment, without cookies. Part of Production

## Account

- [Your account](account/account.md): your profile and which emails you get
- [Security](account/security.md): your passkeys and devices, which servers trust them, sessions and connected agents
- [Organizations and billing](account/organizations.md): your organization, deleting it, billing
- [Permissions](account/permissions.md): roles, tokens, and what asks a person first, in one place
- [Deploy with AI agents](account/deploy-with-ai-agents.md): Local MCP and Remote MCP, which deploys wait for you, and how to let your agent deploy on its own
- [Try Ployz without an account](account/try-without-an-account.md): let an agent start in a sandbox, then claim it
- [Notifications](account/notifications.md): choose which emails you get, and unsubscribe from one

## More

- [Production checklist](production-checklist.md): before you move real users
- [The Ployz agent](account/agent-sidebar.md): ask the dashboard's agent how Ployz works, or about uptime, analytics and members
- [Connect an agent to Ployz Cloud](account/connect-an-agent.md): add Ployz to claude.ai, ChatGPT or another MCP app through Remote MCP
- [CLI and coding agents](cli/overview.md): install the CLI, set up your coding agent, MCP tools, tokens for CI
- [CLI reference](reference/cli/ployz.md): every command and flag
- [Self-host Ployz Cloud](self-hosting.md): what a self-hosted dashboard changes, and the operator guide

## Troubleshooting

- [Deployments](troubleshooting/deployments.md): failed health checks, crashing services, queued deployments
- [My app isn't reachable](troubleshooting/app-not-reachable.md): error pages, wrong ports, domains and certificates
- [Trace a request](troubleshooting/trace.md): which server answered, its deploy and replicas, Cloudflare
- [Servers](troubleshooting/servers.md): install failures, servers that don't join or go offline, full disks
- [Volumes](troubleshooting/volumes.md): a volume on the wrong server, a missing pool, busy volumes
