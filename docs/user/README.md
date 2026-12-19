# Ployz docs

Ployz turns your Linux servers into a deployment platform: Git push deploys, preview
environments, databases and https, on servers you own. These docs cover the dashboard
at [ployz.dev](https://ployz.dev).

Writing or editing a page? Read [STYLE.md](STYLE.md) first.

## Start here

New to Ployz? Follow these steps from a first deploy to real users.

1. **Deploy an example app:** [Quick start](getting-started/quick-start.md)
2. **Deploy your own app:** [Deploy from GitHub](deploy/github.md)
3. **Configure it:** [Variables](services/variables.md) and [Databases](services/databases.md)
4. **Test changes:** [Preview environments](environments/preview-environments.md)
5. **Get ready for production:** [Production checklist](production-checklist.md)

## Getting started

- [Introduction](getting-started/introduction.md): whether Ployz fits, what you need, what it costs
- [Quick start](getting-started/quick-start.md): an example app on your server at an https address
- [The basics](getting-started/the-basics.md): how your app is organized and how a change ships

## Deploy

- [Deploy from GitHub](deploy/github.md): connect GitHub, deploy on push, wait for CI, monorepos
- [Deploy a Docker image](deploy/docker-image.md): public and private registries
- [Deploy your changes](deploy/deployments.md): staged changes, Deploy, approving what runs, confirming data loss
- [Follow a deployment](deploy/follow-a-deployment.md): its page, its status, old replicas left running
- [History and rollback](deploy/history-and-rollback.md): saved versions, undo, roll back, redeploy or cancel
- [Deploy without downtime](deploy/zero-downtime.md): health checks, update order, servers cut off mid-deploy

## Services

- [Services](services/services.md): add, rename, restart or delete a service
- [Service settings](reference/service-settings.md): what each field does
- [Variables](services/variables.md): variables, secrets, references between services
- [Databases](services/databases.md): PostgreSQL, MySQL, Redis and MongoDB, connecting, backups
- [Volumes](services/volumes.md): files that survive deploys
- [Configs](services/configs.md): shared text files mounted read-only into services
- [Mirror a volume](services/mirror-a-volume.md): keep a read-only copy of a volume on a second server
- [Move a volume](services/move-a-volume.md): move a volume and its service to another server
- [Restore a volume](services/restore-a-volume.md): make a copy the volume again when its server is gone
- [Back up volumes](services/backups.md): keep copies of every volume in your own S3 bucket
- [Domains](services/domains.md): generated addresses, custom domains, https
- [Cloudflare Tunnel](services/cloudflare-tunnel.md): serve your apps through a tunnel instead of open ports
- [Private networking](services/private-networking.md): how services reach each other
- [Scaling and multiple servers](services/scaling.md): replicas, more servers, when a server goes down
- [Regions](services/regions.md): keep an environment's services on the servers in one region

## Environments

- [Environments](environments/environments.md): production, staging and copies of them
- [Preview environments](environments/preview-environments.md): a copy of your app for every pull request

## Builds

- [How builds work](builds/overview.md): what triggers a build, when one is reused, build logs
- [Railpack and Dockerfiles](builds/railpack-and-dockerfiles.md): building without a Dockerfile, build commands
- [Where builds run](builds/where-builds-run.md): your servers or GitHub Actions, and in what order
- [Build resources and cache](builds/build-resources-and-cache.md): limit what builds use, clear the cache

## Servers

- [Add a server](servers/add-a-server.md): requirements, the install command, the ports to open
- [Manage servers](servers/manage-servers.md): status, what runs where, draining, web traffic, regions
- [Devices and keys](servers/devices-and-keys.md): approve a device, add a passkey, pin your cluster's key, CI and agent keys
- [Upgrade servers](servers/upgrade-servers.md): by hand or automatically, Stable or Beta, from the CLI
- [Remove a server](servers/remove-a-server.md): remove or forget a server, and clean up after a deleted environment
- [Recovery code](servers/recovery-code.md): get the code that opens your sealed values after you lose every server, and recover with it

## Observe

- [Logs](observe/logs.md): service logs and deployment logs
- [Metrics](observe/metrics.md): CPU, memory, network and disk per service and server
- [Activity](observe/activity.md): deploys, crashes, healthcheck changes and servers joining or leaving, in one list
- [Uptime](observe/uptime.md): whether visitors can reach each service, checks after each deploy and on demand. Part of Production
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
- [The Ployz agent](account/agent-sidebar.md): ask the dashboard's agent to look around or deploy, and deploy what it staged
- [Connect an agent to Ployz Cloud](account/connect-an-agent.md): add Ployz to claude.ai, ChatGPT or another MCP app through Remote MCP
- [CLI and coding agents](cli/overview.md): install the CLI, set up your coding agent, MCP tools, tokens for CI
- [CLI reference](reference/cli/ployz.md): every command and flag
- [Self-host Ployz Cloud](self-hosting.md): what a self-hosted dashboard changes, and the operator guide

## Troubleshooting

- [Builds](troubleshooting/builds.md): detection failures, out of memory, stuck builds
- [Deployments](troubleshooting/deployments.md): failed health checks, crashing services, queued deployments
- [My app isn't reachable](troubleshooting/app-not-reachable.md): error pages, wrong ports, domains and certificates
- [Trace a request](troubleshooting/trace.md): which server answered, its deploy and replicas, Cloudflare
- [Servers](troubleshooting/servers.md): install failures, servers that don't join or go offline, full disks
- [Volumes](troubleshooting/volumes.md): moves that stop partway, busy volumes, a server lost mid-move
