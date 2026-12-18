---
title: CLI and coding agents
description: Install the ployz CLI, set up your coding agent, deploy a directory and use tokens in CI.
---

The `ployz` CLI does what the dashboard does, from your terminal. Install it, set up your coding
agent, and the agent can deploy and change your services for you.

## Install the CLI

```sh
curl -fsSL https://ployz.sh | sh
```

It runs on Linux and macOS. On Windows, install it inside WSL. To upgrade, run the same command
again.

The line installs the stable release to `/usr/local/bin`. For the beta channel, end it with
`sh -s -- beta`. For one version, name it after `sh -s --` instead. To install somewhere else, set
`INSTALL_BIN_DIR` to a directory that exists:

```sh
curl -fsSL https://ployz.sh | INSTALL_BIN_DIR="$HOME/.local/bin" sh
```

The install script checks that the release is signed by Ployz before it installs anything. It needs
OpenSSL 3, which current Linux releases include, or [minisign](https://jedisct1.github.io/minisign/).
On macOS, run `brew install minisign` first. Without either, it stops with
`Cannot verify the release signature: install OpenSSL 3 or minisign, then rerun`.

## Sign in

1. Run `ployz login`. It prints a code and opens your browser.
2. Sign in with GitHub if the page asks.
3. On **Sign in the Ployz CLI**, check that the code matches your terminal, then click
   **Approve**.

This computer starts in the organization the page names. Switching organization in the dashboard
later doesn't move it, and `ployz org use ORGANIZATION` does. `ployz logout` signs this computer out.
If Cloud can't be reached, or refuses because you've left the sign-in's organization, `ployz logout`
still forgets the sign-in here and warns that Cloud may still honour it until it expires. An unreadable sign-in is forgotten too, and `ployz login` replaces it. While it
is unreadable, `PLOYZ_KEY` also needs `PLOYZ_CLOUD_URL`.

When a command says `Cloud ended this device's sign-in`, run `ployz login` again. A computer
that signed in before November 2026 sees this once, because Cloud no longer accepts those older
sign-ins. CI keys and connected agents keep working.

The sign-in is saved in `~/.config/ployz`, or in `$XDG_CONFIG_HOME/ployz` when
`XDG_CONFIG_HOME` is an absolute path. Set `PLOYZ_CONFIG` to a file path to keep a separate one.

Commands act on your only project and its default environment. With more than one, add
`--project my-app --env production`, or run `ployz link --project my-app --env production` once in
your app's directory.
`ployz ctx` shows where commands act from here. In a directory with no project linked, it asks Cloud
which projects there are: it names your only project, says the organization has none yet, or says
it has several and how to link one. If Cloud doesn't answer within a few seconds, it shows `(none)`.
With a token or device sign-in, it still suggests `ployz link`. When signed out, it says
`organization = (none: not signed in)` and suggests
`ployz login` only when it has no Server route. A selected context, `PLOYZ_CONTEXT`, or `--connect`
still provides a Server route without Cloud sign-in.

The CLI connects to each server it needs. With `--connect ssh://USER@HOST` or a local socket,
you can see the other servers in `ployz server ls`, but you can run commands only on the server
you connected to. To act on several servers, use a context with a connection for each server
or sign in and use the connections from Ployz Cloud.

Without Ployz Cloud, list each server's SSH connection in `~/.config/ployz/config.yaml` (mode `0600`
in a `0700` directory) and select it with `ployz ctx use`:

```yaml
current_context: prod
contexts:
  prod:
    connections:
      - ssh: root@web-1.example.com
      - ssh: root@web-2.example.com
        ssh_key_file: ~/.ssh/id_ed25519
```

If two servers have the same name, use the ID from `ployz server ls --json`. When a command returns
partial results, check the named servers before retrying. If the CLI had no connection for a
server, it sent no request there. If a connection closed before the reply, the change may
already have taken effect.

Signed out, without `--connect` or `--context`, and with a config file that sets no current
context, commands reach no server, so it shows
`servers = (none: no current context)` and `next: ployz ctx use '<CONTEXT>'`. With no contexts in the
file, it shows `(none: no contexts)` and the step those commands name, such as `ployz login`. In
JSON, `servers.via` is `none` then.

With no config file, `--connect`, sign-in or token, it reports no local daemon socket when that socket
is absent. If it cannot inspect the socket because of permissions, it says to use `sudo` or join
the `ployz` group. Socket presence alone does not confirm that the daemon answers. In JSON,
`credential` names `device`, `agent`, `token` or `local`, or is null when signed out.
`servers.local_socket_exists` is true when the local socket is visible, false when it is
absent, and omitted when the check failed. The added
`servers.local_socket_status` distinguishes `visible`, `missing`, `permission_denied` and
`unknown`; `servers.via` still names the selected route.

A link belongs to the organization it was made in. Acting in another one, a command that uses the
link, such as `ployz status`, refuses. When both are Ployz Cloud organizations, it names
`ployz org use ORGANIZATION` to switch back. When either is the local organization, it names `ployz link`
to link the directory where you act now. If the organization the link was made in was replaced by
a new one with the same name, it says the directory `is linked in an
earlier Organization ORG, which another Organization of that name replaced` and names
`ployz link` instead: `org use` can't reach the old one, so link the directory again.

## Set up your coding agent

Paste this into your coding agent, such as Claude Code or Codex:

```text
Set me up for Ployz: https://ployz.dev/agents.md
```

The agent installs the CLI, signs you in, and registers the Ployz MCP tools. To sign in, it
gives you a link and a code, and you click **Approve**. Restart or reload the agent afterwards so
it loads the tools. From then on you can ask it to deploy, add a database or read logs.
`ployz --help` and `ployz schema --json` list every command and setting.

To set it up by hand, follow the steps in [ployz.dev/agents.md](https://ployz.dev/agents.md)
yourself.

Every call an agent makes says why. Each MCP tool takes `intent`, a short sentence on the goal
the call serves, and a call without one is refused with the line to send. The CLI takes
`--why "<goal>"`: a coding agent is refused with exit code 2 until it gives one. The reason goes
to Ployz with the tool or command name and how long the call took. Arguments, results and secrets
never do. Give the reason in general terms and refer to people by role, not by name. You and your
scripts need no `--why`; only a run that Ployz recognizes as a coding agent's is asked for one.
`--version`, `--help`, `ployz completion` and `ployz mcp` itself need
none either. An agent that
could not do something with the tools it has can say so with the `send_feedback` tool; the Ployz
team reads it.

Ployz recognizes an agent by the variable its harness sets, such as `CLAUDECODE`,
`CODEX_THREAD_ID` or `CURSOR_AGENT`, or by `AI_AGENT=<name>`. Ployz Cloud then treats the run as an
agent's, so its deploys ask a person first where the environment says so. See
[Permissions](../account/permissions.md#who-counts-as-an-agent). This is best effort. If one of
these variables leaks into your own shell, set `AI_AGENT=0` there to turn detection off.

### Give the agent Ployz tools

An agent app can also use the Ployz tools without the CLI; see
[Connect an agent to Ployz Cloud](../account/connect-an-agent.md).

`ployz mcp` gives your agent Ployz tools over MCP. The setup prompt above registers it. To add it
by hand for every project:

```sh
claude mcp add -s user ployz -- ployz mcp
```

For Codex, run `codex mcp add ployz -- ployz mcp`.

`ployz mcp` acts as you, counted as an agent. Where the environment's **Agent deploys** is
**Allow**, its deploys sign with this computer's device key and go out like yours. Where it's
**Ask first**, it asks you in the agent's app, or gives a link when the app can't ask. Attaching a
volume's existing data always asks. Deleting something also asks unless **Destructive deploys** is
**Allow**. See [Deploy with AI agents](../account/deploy-with-ai-agents.md).

If this computer has an [agent login](#log-an-agent-in), or `PLOYZ_KEY` is set, `ployz mcp` acts
as that instead and never uses the device key.

### Log an agent in

An agent login is an agent token in your current organization and an agent key every server
trusts. Your computer's device signs the key, so run it from your own login:

```sh
ployz login --agent --env staging --env production
```

It shows where the key may deploy and asks before it makes it. `--env`, `--service`, `--volume`
and `--name` work as they do for [CI keys](../servers/manage-servers.md). The token acts as you in
that organization, expires after 365 days, and shows under **Organization → Tokens** in the
dashboard.

`ployz mcp`, and any command run with `PLOYZ_LOGIN=agent`, acts as the agent login:

```sh
PLOYZ_LOGIN=agent ployz deploy --env staging --approve link
```

Like a CI key, it signs a new image, variables and start command by itself with
`ployz deploy --image SERVICE=IMAGE --var SERVICE.NAME=VALUE --start-command SERVICE=COMMAND`;
see [Deploy from CI with a key](../deploy/deployments.md#deploy-from-ci-with-a-key). Its MCP
tools sign nothing, so their deploys that change a service wait for a person.

An agent login always counts as an agent, and never says yes for you. Its deploys wait for a
person where the environment's **Agent deploys** is **Ask first**, and so does anything
destructive where **Destructive deploys** is: with `--approve link` its changes stay staged and it
prints a link where you deploy them, and without it the command stops with exit 4 and names `--approve link`. It
refuses `--yes` and never prompts, even in a terminal, except that `ployz env rm` and
`ployz project rm` take `--yes` from it to confirm what goes. Where **Destructive deploys** asks
first, in any of a project's environments for `project rm`, each prints a link a person approves
and exits 4, and `ployz approval wait <id>` waits for the decision. It has no access to your
servers, so it removes one through `ployz mcp`. It never reads this computer's
[device key](../servers/manage-servers.md#what-needs-an-approved-device); `ployz mcp` says so on its
first line of stderr.

Your own login still works beside it. An agent that runs commands in your terminal without
`PLOYZ_LOGIN=agent` acts as you, and can answer your questions. Ployz counts it as an agent only
when it recognizes one. Ployz can't stop a process that
runs as you from reading your device key either. To keep every yes with a person, add an agent
login and set `PLOYZ_LOGIN=agent` in the agent's environment.

There is one agent login per computer. To replace it, run `ployz logout --agent`, which revokes
its token and removes its key from your servers, then `ployz login --agent` again. Once its token
is revoked or expired, each command fails with `Cloud refused this computer's agent login`.

The tools create
Projects, read and stage changes in them, review and deploy them (or save them for the next deploy), restore or undo a
saved version, list, follow, redeploy, start and cancel their deployments, show Services, Servers
and Volumes, and read a Service's recent logs. They also start, stop and restart Services, change
a Server's roles, drain and upgrade it, and move or mirror Volumes. The agent can resend a call after a lost reply
without running it twice. Each call acts where the agent's directory is linked when the call
starts, so after `ployz link` or `ployz org use` the next call follows it.

Some things are not tools. Run these yourself in a terminal:

- `login`, `ctx use` and other commands that act on this computer.
- `server add`, which installs Ployz over SSH or on this computer.
- `exec`, `service port-forward`, `logs --follow` and `up`.
- Tokens.
- Secrets and registry credentials. `ployz set web.env.KEY --secret` seals a secret on this
  computer, and `ployz set web.registryCredential --secret --username octo` seals an image's
  token and its username for its registry. It takes the registry from the image the same command sets, or from
  `--registry ghcr.io`. Otherwise Ployz Cloud names the service's registry, and you confirm it
  at a terminal; a script must pass `--registry`. A login reaches Cloud only sealed:
  a new token inline on the command line is refused before anything is sent, and one read
  by `--patch -` from stdin is sealed here once its registry is known. In a terminal it asks `Value for web.env.KEY:` and takes one line without showing what
  you type; Ctrl-C, or Ctrl-D on an empty line, cancels. A paste of more than one line is
  refused and nothing is kept. Pipe in a value of several lines, such as a PEM key. A run that
  can't prompt (no terminal, `CI`, or a coding agent) refuses with exit code 4 and `secret_required`, naming which,
  rather than show what you type, and prints the command that pipes the value in:
  `printf %s "$VALUE" | ployz set web.env.KEY --secret`. A new secret needs a Server first, so run `ployz server add` if you have none. An
  older `ployz` can't set a secret and tells you to update. A secret never goes on the command
  line: `ployz set 'web.env.KEY={"secret":"…"}'` is refused and points at `--secret`, as an
  inline `--patch` with a new secret is. A copy's secrets start Not
  set: `ployz env new --from` lists them, like
  `1 secret not set in staging: web.env.TOKEN`, with the command to set one.

Tools that can delete something when they run are marked destructive: `deploy` (a redeploy
with `retry` too), `deployment_start`, `discard`, `environment_remove`, `project_remove`, the
server commands that drain, clean or remove a server (forgetting a gone one included), the Volume
commands that mirror or restore a copy or remove a mirror, and
`org_member_remove`, which removes a member or revokes an invite. Staging a removal, such as `service_remove`, deletes nothing until the next deploy, so it
isn't marked.

By default an agent's deploy leaves its changes staged under its name and comes back with a link
where you deploy them from the canvas. Anything
[destructive](../account/permissions.md#what-counts-as-destructive) comes back with a link to a
proposal you approve. The environment's
**Agent deploys** and **Destructive deploys** settings can let them run instead; a destructive
call then comes back once with what it destroys, and runs when the agent repeats it with
`approve` set to the yes Ployz handed back. Stops, restarts, drains and upgrades run without
asking. An agent app that can open links for you, such as a recent Claude Code, asks you to open
that page itself; otherwise the agent passes you the link. Agreeing to open it approves nothing:
you still approve or deny on the page. Changing a member's role and `org_member_remove` always
come back with a link. What only a person does is refused with where a person does it: in Ployz
Cloud, or the `ployz` command when there is one. No tool can approve a link.

`ployz mcp` stops a call that runs for more than 30 minutes. A deployment it
started keeps going in Cloud, and the error names the tool that shows where it stands. A call
stopped while Cloud had not yet answered its change says the change may have landed, and the
agent can resend it without running it twice.

Agent apps that run `ployz mcp` and support MCP tasks, such as Claude Code and VS Code 1.149 or
later, follow a deploy, redeploy or started deployment as a task instead. The task shows each
step as the deployment goes, then its result, with no 30-minute limit. A deploy that waits for
you shows as a task that asks you to open its page. An app that can't open links gets the link in
the tool's reply, as before. Opening the page deploys nothing: the task waits until you deploy or
discard the agent's changes, then follows the deployment. Cancelling the task cancels the deployment, as
`deployment_cancel` would.

## Search the docs

`ployz docs` searches these docs from your terminal, offline. Ask a question and it prints the
five sections that match best, each with its page and an excerpt:

```sh
ployz docs add a custom domain
```

Name a page instead to print it whole, as Markdown: `ployz docs services/domains.md`, or just
`ployz docs domains.md`. With `--json`, a search returns `results` with each section's `path`,
`anchor` and `excerpt`, and a page returns its `content`. Your coding agent gets the same search
as the `docs` tool from `ployz mcp`.

Many commands' `--help` ends with the page that shows them: `ployz config put --help` ends
with `Docs: ployz docs services/configs.md`. A command that needs a role's permission names it
there too: `ployz deploy --help` ends with `Needs changes:deploy`, and a member of the wrong role
who runs it gets "You can't deploy here." and exit code 5. See
[Invite people](../account/organizations.md#invite-people) for what each role can do.

## Commands from Ployz Cloud

Some commands come from Ployz Cloud instead of the CLI itself, so a new one reaches you without
an upgrade. Today they include `ployz server upgrade-policy show` and `set`, `ployz uptime`,
`ployz analytics show`, `on` and `goal`, and the team commands below.

When you're signed in, `ployz --help` lists them with the others, and they take `--json` like any
command. `ployz schema --json` marks each one `"origin": "cloud"`. The first one you run fetches
the list from Ployz Cloud and keeps a copy on this computer, so `--help` still shows them offline.
If Cloud no longer has a command, it fails with `unknown_command`; `ployz --help` then shows the
current list.

Your coding agent gets the ones meant for agents as tools from `ployz mcp`, and its tool list
follows Ployz Cloud without a restart. Commands that ask you to type a name run only in a terminal.
Without Ployz Cloud, none of these commands exist.

## Manage your team

Owners and admins manage who belongs to the Organization this device acts in:

```sh
ployz org member ls
ployz org member invite bob@example.com --role admin
ployz org member role bob@example.com member
ployz org member rm bob@example.com
ployz org invite ls
ployz org member rm --invite bob@example.com
```

`invite` prints the link, which works once and lasts 7 days. When Ployz Cloud sends email, it
emails the link to the address you gave and says so. Otherwise, send the link yourself.
Roles are `owner`, `admin` and `member`. Only an owner can make, change or remove an owner.
Any member can run `ployz org member ls`. Pending invites name who was invited, so
`ployz org invite ls` refuses anyone but an owner or admin. `member rm --invite` revokes
an invite, by its ID or the email it names.

Through Ployz Cloud, commands that talk to your servers directly need an owner or admin too: `exec`,
`service start`, `service stop`, `service restart`, `service move`, `service port-forward`,
`server ls`, `server show`, `server logs`, `server set`, `server drain`, `server upgrade`,
`server volumes`, `server rm`, `server forget <server>` and `server clean` without `--namespace`. A member gets
`Server access needs an admin. Ask an owner or admin of <organization>.` and exit code 5. A
[CI key](#deploy-from-ci) can't run them either, even an owner's: it gets
`This token's grant doesn't include servers:shell.`

`exec` and `service port-forward` also need an approved device. `ployz login` approves this
computer with your passkey. See
[Approve a device](../servers/manage-servers.md#approve-a-device). `deploy` signs with your
device key. It prints every setting it signs and asks first; a script or CI job on an approved
device adds `--yes`. See
[Deploy from an approved device](../deploy/deployments.md#deploy-from-an-approved-device).

`ployz ps` prints one table whichever way it reads: SERVICE, SERVER, STATE, RESTARTS and UP.
STATE reads like `running, unhealthy` or `exited with code 137`. RESTARTS counts the restarts
Docker's restart policy made since Ployz last started the replica, so a crash loop shows as a
climbing count and a short UP, which is read on the replica's own server's clock. A `-` means
the server didn't say. A CONTAINER column appears when two rows would otherwise read the same.

`logs`, `ps` and `metrics` work for anyone who can read logs and metrics, including members and
`read` and `deploy` tokens. Without server access they read through Ployz Cloud instead: `logs`
shows each server's newest 200 lines at most, with sealed variables scrubbed, and can't use `--follow`,
`--until`, `--machine` or a container name. Name the environment with `--project` and `--env`
if the directory isn't linked. A server that doesn't answer Ployz Cloud is named, and the command
exits 3, as it does when Ployz reads your servers itself. A `deploy` token reads only its own environment, so
`ployz logs --env production` with a staging token fails with `This token can deploy only to the Environment it was made for.`,
even before anything is deployed to production. See
[Reach a server from the CLI](../servers/manage-servers.md#reach-a-server-from-the-cli).

Pick a member by email or by name. When two members share a name, the command refuses with
`ambiguous`, lists both emails and exits 2, so name the one you mean by email.

`role` and `rm` show what they will change, and in which Organization, and ask yes or no
before they run. Without a terminal they change nothing and name the command to run again with
`--yes`. Through `ployz mcp`, your agent is refused and told to do it in Ployz Cloud. The
dashboard's Members page never asks. `ployz org member ls` never asks.

`ployz org leave` takes you out of the Organization this device acts in, after you confirm. It
leaves that Organization even if you switched to another one in the dashboard since.
Pass `--yes` to skip the question. It then moves this device to another Organization of yours,
the way `ployz org rm` does, and prints which one.

`ployz permissions --env production` shows what you may do there, what asks someone first and
what's refused, with the rule behind each and the environment's approval settings. `ployz permissions check deploy --env production` answers
one action with its exit code. See [Permissions](../account/permissions.md#see-what-you-can-do).

## Change environments from the CLI

These `ployz env` commands do what the dashboard's environment controls do. See
[Environments](../environments/environments.md) for what each one means.

| In the dashboard | From the CLI |
| --- | --- |
| **New environment**, copying staging | `ployz env new qa --from staging` |
| **New environment**, **Empty** | `ployz env new qa` |
| **Default environment** in **Settings → General** | `ployz env default staging` |
| **Sync** on production's canvas, from staging | `ployz env sync --from staging` |
| **Approvals** in an environment's row in **Settings** | `ployz env asks production --agent-deploys allow` |

A copy's changes arrive staged, not deployed: run `ployz deploy --env qa` to start it. Its volumes
start empty. `ployz env --help` lists the rest.

## Require a Ployz login from the CLI

These do what the domain's **Require Ployz login** switch does. See
[Require a Ployz login](../services/domains.md#require-a-ployz-login).

| In the dashboard | From the CLI |
| --- | --- |
| **Require Ployz login** on a new domain | `ployz domain add web grafana.example.com --login` |
| **Require Ployz login** on a domain you have | `ployz domain set web grafana.example.com --login` |
| **Open paths** | `--login-open /webhook/*`, once per path |
| **Login paths**, with **Require login only on these paths** checked | `--login-only /admin/*`, once per path |
| **User header** | `--login-user-header X-WEBAUTH-USER` |
| Turning the switch off | `ployz domain set web grafana.example.com --login=off` |
| A new public domain beside one behind the login | `ployz domain add web hooks.example.com --login=off` |

Any login flag replaces the domain's whole login. `ployz get web.domains` shows each domain's
login, and `ployz open grafana.example.com` opens it signed in with this computer's key when the domain has no user header.

## Deploy without a key

On a computer with no device key or `PLOYZ_KEY`, `deploy` and `up` print a link when servers
need a passkey to run the deploy:

```text
Waiting until 09:20 for a person to approve this deploy:
  https://ployz.dev/cloud/acme/approve/6f1c2b9e-…
Approved.
```

Then it follows the deploy as usual. If no one approves within 10 minutes, it stops with
`Nothing deployed yet` and the link, which still works. If someone approved but the deploy
hasn't started by then, or Cloud stops answering, it says so with the link. A denied deploy
stops with the reason given. With `--json` or `--detach`, or with no person at a terminal, as in
CI or when a coding agent runs it, it returns the link at once and exits 4, and `--json` also gives the
`proposal_id`. A denied deploy, or one nobody approved in time, exits 4. When you have no passkey to approve it with,
`deploy` doesn't wait, even with `--approve link`: it exits 4 at once, keeps the link for someone
who has one, and names `ployz device approve --this-device --connect ssh://root@HOST`, which
approves this computer on that server. Run it for each server that needs to trust the device.
See [Deploy with no key](../deploy/deployments.md#deploy-with-no-key).

### Wait for a person's yes

A deploy that needs a person's yes asks at the terminal. With no terminal to ask in, it refuses
and names `--approve link` as the next step. With `--approve link`, or `PLOYZ_APPROVE=link` set
once for a script or agent, it doesn't ask, even at a terminal: it prints a link, waits up to 10
minutes for a person to approve it with their passkey, then follows the deploy, even with
`--json`. With no device key here and no passkey of yours, it stops at once instead, as above. `--forget-older` still needs this computer's yes, which a link can't give: answer at
the terminal, or pass `--yes`. This also works with a device key or `PLOYZ_KEY`, for a deploy
the key can't sign alone.

```sh
PLOYZ_APPROVE=link ployz deploy --json
```

`ployz deployment redeploy` takes `--approve link` too. A redeploy waits on a link
when Ployz Cloud asks a person to approve it, as it does for an agent's. A rollback's own question
is still yours: answer it at the terminal or pass `--yes`.

With `--no-wait`, the deploy prints the link and exits 4 at once. Follow it later with the ID it
printed, from the same sign-in or token:

```sh
ployz deploy --approve link --no-wait --json
ployz approval wait 6f1c2b9e-4a7d-4c1e-9a55-0b8f1e2d3c4a
```

`ployz approval wait` waits up to 10 minutes again, then follows the deployment and exits as the
deploy would have. A denied link exits 4, as does a deploy whose staged changes moved since it was asked
for: it reads as denied everywhere at once, and the one who asked asks again. For a link anything else printed, such as an agent's
`ployz server rm`, it waits for the decision and exits 0 once a person approves; Ployz Cloud
then runs it.

## Deploy your code

Ployz Cloud builds your code from GitHub. Connect a repository and turn on automatic deploys,
and every push deploys: see [Deploy from GitHub](../deploy/github.md). To deploy a container
image instead, set it on the service and run `ployz deploy`.

`ployz github ls` lists the GitHub accounts your organization is connected to, and the link to
connect another. `ployz github ls acme/web --branch main` lists that branch's newest commits; deploy an
older one with `ployz deploy web --at 3f2a91c`. Services that run web's image deploy with it. `ployz github disconnect <login>` disconnects one from this organization only.

## Deploy from CI

A CI job acts with one CI key. Make it from your approved device, and store the line it prints as
the secret `PLOYZ_KEY`:

```sh
# On your computer: a key that can deploy only to staging. PLOYZ_KEY is shown once, so copy it.
ployz key add --ci --env staging --name github-actions

# In CI, with the secret PLOYZ_KEY set
ployz deploy web --image web=ghcr.io/acme/web:1.5.0 --var web.APP_VERSION=1.5.0 --project my-app --env staging
```

The key signs new images, variables and start commands on your servers, and acts in Ployz Cloud by itself: it needs no other
secret. In Cloud it can read what you can read, and stage and deploy changes, in the one
Environment it names. A key with several `--env` reaches every Environment in Cloud, and your
servers still take its deploys only in the ones it names. Its deploys don't wait for anyone's
approval: making the key was the yes. See
[Deploy from CI with a key](../deploy/deployments.md#deploy-from-ci-with-a-key) for what it may
deploy, and [Add a CI or agent key](../servers/manage-servers.md#add-a-ci-or-agent-key).

Always pass `--project` in CI. Ployz ignores spaces and newlines around `PLOYZ_KEY`, as a paste
into a secret or `.env` file often leaves. A value that isn't a key fails, and Ployz never prints
it. A key made before Ployz 0.4 isn't known to Cloud, and an Organization Token (`ployz_…`) no
longer works, in `PLOYZ_KEY` or the old `PLOYZ_TOKEN`: make a CI key instead.

The key's Cloud token lasts 365 days. It stops working at once if you leave the organization, are
removed from it, or the organization is deleted. `ployz key rm` stops trusting the key on every
server and revokes its Cloud token. While `PLOYZ_KEY` is set, Ployz acts with the key even after
`ployz login`: run `unset PLOYZ_KEY && ployz login` to act as yourself.

Each CI key's and [agent login](#log-an-agent-in)'s Cloud token shows under **Organization →
Tokens** in the dashboard and in `ployz org token ls`. Owners and admins see and can revoke every
token in the organization, members only theirs. `ployz org token rm ID` revokes one by its ID, such
as another member's agent login.

When a command fails, Ployz prints what went wrong, then a `cause:` line with the underlying
error, such as the operating system's or the server's own message.

Commands that take `--context` accept it before or after the command. For example,
`ployz --context verify server ls` and `ployz server ls --context verify` act on the same
Servers. `-c` is the short form. Commands that use only Ployz Cloud refuse a context.
`ctx ls`, `ctx use`, and `ctx rm` also refuse `--context`; `ctx use` and `ctx rm` take the
context's name as a positional argument.
`PLOYZ_CONTEXT` applies only to commands that take `--context`.

A command prints its result on stdout and everything else on stderr: progress, warnings, the
`next:` line, prompts and errors. `ployz service ls > services.txt` saves only the table.
With `--json` everything is in the JSON instead and stderr stays quiet: what a person would read
beside the result is the result's `notes` and `warnings`, and an error carries the ones said
before it. A command that prints events sends each note as it happens, as a `note` event with
its `message`. A command that prints lines, such as `ployz logs`, has no result, so its warnings
come as `warning` events too. Only a failure after the result has printed still goes to stderr, along with whatever a program
Ployz runs for you writes there itself, such as `ssh` and the installer during `ployz server add`.

A `retry:` line is the command you ran, with every flag you typed, such as `--ployz-config`,
`--json` and `--why`, plus what the retry adds, such as `--yes`. Flags that
pick where a command runs, `--context`, `--connect`, `--project` and `--env`, are spelled out
even when they came from a variable. A retry repeats a value you typed only when it reads as what
the argument takes, such as a name, a number, a choice, an image, a file on this computer or a
`${{ service.VARIABLE }}` reference. Anything else shows as a placeholder in angle brackets that
names what goes there:

- A variable's value, a registry token, or a value its Setting refuses:
  `ployz set 'web.env.TOKEN=<VALUE>'`. A `--patch` with any of these: `--patch '<JSON>'`.
- A command: a Setting that runs one, such as `'web.startCommand=<VALUE>'`, and what `ployz exec`
  runs as `-- '<COMMAND>'`.
- Free text, such as `--why '<REASON>'`, and a value of the wrong kind, such as a URL in `--repo`:
  `--repo '<OWNER/REPO[@BRANCH]>'`.
- A `--connect` other than a `tcp://` address or a `unix://` socket on this computer, such as
  `ssh://`: `--connect '<CONNECT>'`.
- A Cloud URL with a user, a path, a query or a fragment: `--cloud-url '<CLOUD_URL>'`.

Replace each placeholder before you run the line. A command that still holds one is refused
before it does anything, naming the flag, so a placeholder is never sent as a value.

An error never repeats a word you typed that doesn't read as what its place takes, since it may
be a secret typed in the wrong place. A value an option refuses shows as `<VALUE>`, and a word no
command takes as `<WORD>`, unless it is a command or a flag. A context name shows as typed
when it reads as one, else as `<CONTEXT>`. An error that
names a Cloud or a connection shows its scheme, host and port, and marks what it leaves out:
`<USER>` or `<USER>:<PASSWORD>`, then `/<PATH>`, `?<QUERY>` and `#<FRAGMENT>`, as in
`https://<USER>@cloud.example/<PATH>`. When SSH to a server fails, Ployz says why in its own words,
such as a refused key or a host key that doesn't match, and never repeats ssh's output, which can
include the user; run `ssh` to the server yourself to see it. `--help` names each variable it
reads, such as `PLOYZ_CLOUD_URL` and `PLOYZ_CONTEXT`, without its value. `--ployz-config` takes a
file path and refuses a URL.

Nothing Ployz prints shows the user name or password of a URL, whether you typed it, stored it or
an app logged it. Results, `--json`, errors, hints, `ployz get` and `ployz logs` all print
`postgres://app:hunter2@db/shop` as `postgres://<USER>:<PASSWORD>@db/shop`, and
`ssh://root@203.0.113.7` as `ssh://<USER>@203.0.113.7`. Ployz masks everything between a URL's
`://` and the last `@` before the next space, so a password with `/`, `@` or `?` in it is hidden
whole. A URL with an `@` after its host loses more: `https://registry.npmjs.org/@scope/pkg`
prints as `https://<USER>@scope/pkg`. So does an image whose repository name ends in `http`,
`https`, `ws`, `wss`, `ftp` or `file` and that is pinned to a digest: `ghcr.io/acme/my-http:v1@sha256:…`
prints its tag as `<USER>`. Two commands pass output on exactly as
it was written: `ployz exec`, which relays what your command prints in the container, and
`ployz github cat`, which prints a file. To see a value whole, read it where it's used, such as
`ployz exec web -- printenv DATABASE_URL`.
`ployz logs` reading your servers prints each line on the stream your app wrote it to, so add
`2>&1` to pipe every line; see [Logs](../observe/logs.md#read-logs-from-the-cli).

A list is an aligned table in a terminal. Piped, it is tab-separated with an uppercase header
row, so `ployz service ls | cut -f1` prints the names. An empty list prints one sentence on
stderr, such as `No Services in production yet.`; piped, it also prints the header row on stdout.
A single record, such as
`ployz status`, prints one `label = value` line per field when piped.

`ployz status` lists what needs you under **needs attention**: a deployment that didn't complete,
a reference to a removed service, or `Server web-1 isn't answering` when none of the servers a
deploy would reach answers. With `--json` these are the `attention` rows; that one has reason
`no_server_answers` and names the servers in `servers`. It comes from the same single connection
status makes to check your servers (below), not a separate one. A server that accepts the
connection but never answers takes 5 seconds to give up on, and status tries each server once.
A check that can't finish adds no row. Instead it warns why, naming the servers that didn't
answer when it knows them, so no row doesn't prove a server answered. Status then exits 3, as it
does when a server is down or didn't answer, so a script can tell its servers weren't all checked.
A server that the server status asked hasn't learned of yet, as for a minute or two after it joins
a large cluster, shows as `Unknown to the Server status asked. It may still be joining.` and also
makes status exit 3; `ployz server ls` lists it as `unknown`. A server that never joined shows
too, but it doesn't make status exit 3, since it never ran anything to miss. A server whose add is
still running looks the same, so if `ployz server ls` keeps showing it unknown with no
version, take it out with `ployz server forget`.
While a deployment runs, status skips the copy check on purpose, and that alone doesn't make it exit 3. A context or `--connect` that reaches Ployz on this server
through its local socket never gets this row; the **this server** line covers it. Signed in to Cloud, status asks
Cloud for server access once per run. The first `ployz status` or other server command for a
sign-in or token also waits while Cloud sets up your access on each server.

`ployz status` fails with exit code 1 if the Ployz config exists but cannot be read or parsed.
The error names the file and keeps the underlying error as its cause. A missing config is allowed.

When a service that builds from a Git branch runs an older commit than the branch's newest,
`ployz status` adds a line such as `web = 3 commits behind main (9c1d0e4, 2h ago)` and suggests
`ployz deploy web --latest`. A service whose image tag points to a newer image gets a line such as
`web = New image for ghcr.io/acme/web:latest (9f8e7d6, 40m ago)`. With `--json` these are the
`behind` rows. See [See what's behind](../deploy/github.md#see-whats-behind) and
[Ship a new version of your image](../deploy/docker-image.md#ship-a-new-version-of-your-image).

`ployz status` works signed out too. It shows what it can and says `signed in as no one`.

Run on a server whose daemon is running, with `sudo`, `ployz status` also shows a **wireguard key** line.
It is the server's WireGuard key fingerprint. With
`--json` it is `this_machine`, which holds `wireguard_key` and `fingerprint`.

When a server is up but its proxy hasn't picked up a service's current replicas after a deploy,
`ployz status` names it, one line per service, like
`web = web-2 has not picked up the new copies. Check its network.` When a server's proxy sends a
replica's traffic to an address the replica's own server doesn't report, status names that
server too, like
`web = web-3 routes a copy to 10.210.2.2, which its owner does not report. Check its network.`
With `--json` these rows have reasons `routes_not_acked` and `routes_stale_address`. A server
that's down shows as **Down** instead. See
[A server hasn't picked up the new version](../troubleshooting/deployments.md#a-server-hasnt-picked-up-the-new-version)
and
[A server routes a replica at an old address](../troubleshooting/deployments.md#a-server-routes-a-replica-at-an-old-address).

When a service serves fewer replicas than its last deploy gave it, `ployz status` names it and
each replica that isn't serving, in the words `ployz ps` uses, like
`web = Serving 1 of 3 copies. web-1 restarting, web-2 draining.` A replica can be restarting,
exited, unhealthy, starting, or draining. A running replica Docker restarted after a crash less than
10 seconds ago doesn't count as serving yet, and shows as `restarted 6 times, up 3 s`. A starting replica shows as `running, starting` while it
is still inside its health check's start period, and the line clears once the check passes. A
draining replica is out of routing but still running. With `--json` the row has reason
`copies_not_serving`, the `service`, how many replicas are `serving`, how many it `wanted`, and
`copies`, each with its `machine`, `container`, `rotation` and `runtime`, and a `run` with its
`restart_count` and `started_at_unix_nanos` when its server reported one. `wanted` is how many of
the replicas status could see should be serving. A server that is down or didn't answer isn't
seen. A down server shows as **Down**, and status warns about one that didn't answer. Its `next`
is `ployz logs web` when a named replica is still in routing, else `ployz deploy web`. Old
replicas still draining beside a full set of new ones, as just after a deploy, add no row. While
a deployment runs, status skips this check and warns that it did.

When a deployed service has no replica on any server, as after `ployz server rm` took the only
server it ran on, `ployz status` says `api = No copies running. For a global Service, no Server
matches its placement.` With `--json` the row has reason `no_copies` and the `service`, and its
`next` is `ployz deploy api`. When you removed the service from your config but haven't deployed
since, `next` is plain `ployz deploy`, which finishes removing it. Status says this only when
every server answered and none is down, since a replica on a server it can't see may still run.
A global service whose placement no server matches has no replicas, and deploying it again
places none, so the line stays until you change its placement or a server's labels.

When a replica is running but no deploy brought it into routing, it takes no traffic. That
happens when a deploy created it but didn't finish, for example because the connection to its
server dropped, or when Cloud moved a stopped service's volume. `ployz status` names it, like
`web = 1 copy no deploy brought into routing takes no traffic. web-1 running, unhealthy.`
With `--json` the row has reason `copies_left_pending`, the `service`, and `copies` in the same
shape as above. Its `next` is `ployz deploy web`, which removes a replica a failed deploy left.
When you removed the service from your config but haven't deployed since,
`next` is plain `ployz deploy`. A replica on a down server isn't named. While a server joins, or
Cloud moves a volume, a replica that's still starting can be named until it's in routing.

When a deploy stopped a replica for a new one that hasn't taken over yet, `ployz status` says
``web = A deploy is replacing it on web-2, or stopped partway there. If no deploy is running, run
`ployz service start web` to bring the old version back.`` With `--json` the row has reason
`stopped_for_deploy`, the `service` and `copies` in the same shape as above, and its `next` is
`ployz service start web`. `ployz service start` then brings the old version back on those servers,
which stops that deploy there even if it's still running. With `--json`, each replica it brought
back has `handed_back` `restored`, or `kept_replacement` where the deploy already switched to its
new replica.

This check has limits:

- A replica removed outside Ployz, for example with `docker rm`, is unseen, so status can't name
  it.
- A global service's draining replica isn't named.
- While a server that has joined is down, or any server didn't answer, a draining replica isn't
  named.
- After a scale-down that changed only the replica count, a replica left draining can be named
  until the next deploy removes it.

See
[Status says a service serves fewer copies than it should](../troubleshooting/deployments.md#status-says-a-service-serves-fewer-copies-than-it-should).

A `read` or `deploy` token without server access doesn't show these lines yet. To check this, `ployz status`
reaches your servers the way `ployz ps` does, so it takes the same `--context` and
`--ssh-timeout` options.

Human output names things: Servers by name and Deployments as `#3`. It shows a short Container
ID only where two rows would otherwise read the same. `--json` keeps every ID. The list of what a
Server's daemon can do, `runtime.capabilities`, is in `ployz server show --json` only.

After 20 failed sign-ins in a minute, or 100 in an hour, from one address, Ployz Cloud refuses
the commands it serves from that address for a while, even one with a working token. The command
fails with `Too many failed sign-ins from this address. Try again in 55 minutes.` Wait that long,
and fix what keeps failing first, such as a script that still sends a revoked token.

Add `--json` to any command to get one JSON object instead of text. A coding agent gets JSON
without asking: when Ployz recognizes one, every command that takes `--json` answers as if it
were given, and so does its error. Commands that pass bytes through, such as `ployz exec`,
`--help`, `--version` and a command line Ployz can't parse stay as they are. A stream, such as `ployz logs`,
prints JSON Lines instead: one object per line. `ployz deploy`, `ployz deployment redeploy` and
`ployz server add` print events as they happen, one per line, and end with the same result
object as the last line:

```text
{"event":"approval","at":"…","state":"waiting","id":"…","url":"https://…","until":"2026-11-30T09:20:00Z"}
{"event":"approval","at":"…","state":"approved","id":"…"}
{"event":"deployment","at":"…","state":"started","id":"…","number":42}
{"event":"plan","at":"…","deployment":"…","environment":"shop/production","nodes":[{"type":"service","id":"…","name":"web"}]}
{"event":"service","at":"…","service":"web","server":"fra-1","phase":"booting","deployment":"…"}
{"event":"service","at":"…","service":"web","phase":"switched 2/2","deployment":"…"}
{"id":"…","number":42,"status":"applied",…}
```

`plan` comes once for each deployment it follows, and lists what that deployment ships. `approval` comes only while a deploy waits on a link,
and ends `approved`, `denied` (with the `reason` given), `timed_out` or `stopped`. `service` and
`node` events use the words the progress lines use, and those lines come too, as `note` events. `server add` sends `phase` events
instead: `installing`, `enrolling`, `storage`, `joining` and `publishing`. Read the last line for
the result. Without `--json`, when stderr isn't a terminal, the same progress prints one line at a
time and nothing is redrawn. If the command fails before it prints anything,
that object is `{"error": {...}}`. A stream that fails after it printed names the failure on stderr
and exits with code 3. Its `cause` lists every underlying error, outermost first, and
`details` holds the next command to run when there is one. When a Ployz Cloud command such as
`ployz org member rm` refuses, `details` also says whether it wrote anything (`writes`), and for
an input it can't take, the JSON Schema `expected`. `field` names the input that is wrong. It is
left out when the input isn't a JSON object, and when it has a name the command doesn't take,
because Cloud never repeats that name.

Scripts can tell failures apart by exit code:

| Exit | Meaning |
| --- | --- |
| 0 | Done. A deploy that applied also exits 0 when the only things left are old replicas no proxy sends requests to any more, or a skipped prune. It names them. |
| 1 | It failed: something wasn't found, a server couldn't be reached, a deploy failed, Ployz refused, the server or Cloud doesn't support what you asked, or the output couldn't be written, as with `> /dev/full`. |
| 2 | Fix the command: a bad argument, a flag the command doesn't take, or a name that matches more than one thing. |
| 3 | You got a result, but part of it is missing or didn't happen: some servers didn't answer, the output stopped partway, or some work couldn't be done. Examples: a `ployz server drain` that leaves a service where it is because no other server can take it, a `ployz env rm`, `ployz project rm` or `ployz env shutdown` whose removal didn't finish, a deploy that applied but couldn't see every server, left an old replica that may still get requests or left a service waiting, a `ployz status` with a server that joined down or not answering, or a deploy a newer one replaced or someone cancelled. A deploy that failed exits 1, unless it went live first and left an old replica running, which exits 3. The output says what's left. Run it again once the servers are back, or once there's somewhere for the work to go. |
| 4 | It needs an answer nobody gave: a question with nobody to ask, such as a missing `--yes`, a choice no flag made or a secret nothing piped in, or an approval link nobody approved yet. With `--json` the error's `code` is `confirmation_required`, `choice_required`, `secret_required`, `approval_required` or `allowed_needs_confirm`. A denied link exits 4 too. The error names the command that answers it, such as `ployz approval wait <id>`. |
| 5 | You aren't allowed to: your role or your token refuses it, or only a person can do it. The error says what you can't do, such as "You can't deploy here." |
| 6 | `ployz plan --detailed-exit-code` found changes to apply. |
| 130 | You cancelled: pressed Ctrl-C, didn't confirm a prompt, or said no. Before the work starts, nothing changes. A `ployz deploy` following its Deployment also cancels this way on SIGTERM, which CI runners, `timeout` and container stops send, and on Linux on SIGHUP, which closing its terminal or losing its SSH session sends. Under `nohup` it ignores SIGHUP and goes on. A `ployz deploy` cancelled after its services applied keeps them, and its `--json` says `applied`. Once Ployz Cloud runs it, as with a `server rm` or `server upgrade` it's following, Ctrl-C only stops the following: the work goes on in Cloud and finishes on its own. A `server upgrade` run from your computer works the same way: the server goes on with the upgrade it took, and `ployz server show` says how it ended. |

If `ployz exec -T db -- true` finds no running container on the servers that answered,
and another server did not answer, it names the missing servers and exits 3, like `ployz ps`
and `ployz logs`. The service may still run on one of those servers. Ployz does not claim
which one without an observation. If every server answers and none reports the service,
it exits 1 with `No running Service`.

Once it starts, `ployz exec` exits with your command's own exit code. When the container stops under it,
because a deploy replaced it or the service was stopped, it exits 1 with
`The container for web stopped; exec ended.` A `retry:` line follows when another container of the
service runs. It is the command you ran: `-T` as `--no-tty`, the `--context`, `--connect`,
`--project` and `--env` you gave as flags or variables, and your command as `'<COMMAND>'`, since any word
of it may be a secret, like `retry: ployz exec --no-tty web -- '<COMMAND>'`. Put your command back and
run it to attach there. It names no container, so it reaches whichever one runs. When `ployz exec` stops before your command does,
because you pressed Ctrl-C, a script killed it or the connection dropped, the server stops the
command too: it sends SIGTERM, then SIGKILL after 10 seconds. The signal reaches the command
you ran, not processes it started, so a shell like `sh -c 'a | b'` can leave `a` and `b` running.
With a TTY, Ctrl-C reaches the command as a keypress first. When the connection drops, exec
exits 1 with `Lost the connection to machine-1; exec ended, but the command may still be running
there.` The server stops the command as above once it notices the connection is gone, and until
then the command goes on. When `ployz device rm` removes the device that ran it, the server stops
the command the same way before the removal returns, also one started with `--detach`.

A change can reach Ployz Cloud even when its answer never comes back. Then `ployz set`,
`service add` and other changes exit 1 with `Cloud ... stopped answering after it got this
change, so it may have applied.` Its `inspect:` line names the read that shows whether it
landed, such as `ployz diff` or, for a deploy, `ployz deployment ls`. Check there before you
run it again. With `--json` the error's `details` says `"writes": "unknown"`. When Cloud
can't be reached at all, the error says `Could not reach Cloud` and nothing changed.

A command that deletes something, such as `ployz project rm shop`, shows what goes and asks
`Remove Project shop? [y/N]`. Anything but y, or Ctrl-C, cancels. `--yes` answers ahead. Without a
terminal, in CI, with `--json`, or when nobody is there to answer it never asks: without `--yes` it exits 4 and
prints the command to run again with `--yes`. Commands that would otherwise ask you to choose, such as `ployz ctx use` without
a name or the storage choice in `ployz server add`, exit 4 with `choice_required` and name the flag or argument that chooses. `ployz server add` on a server whose Docker it can't use asks before replacing it; `--replace-docker` answers ahead, and without a terminal it exits 4 and prints the command again with `--replace-docker`. Its `--json` error lists every problem in `details.blockers` and sets `details.fix` to `replace_docker` when that flag fixes them all. A `deploy`, with or without
`--skip-deploy`, that deletes a volume's data asks yes or no in a terminal. Without one it changes
nothing, exits with `confirmation_required` and names the command to run again with `--yes`. See
[Destructive actions ask first](../account/organizations.md#destructive-actions-ask-first).

Ployz reviews a `ployz env rm` or `ployz project rm` before it runs when it takes a deployed
service or volume off your servers. Your yes binds that review: the command says
what goes, such as `Removing shop/qa removes Service web.`, and removes it at the version it
reviewed. To bind a version yourself, pass `--expect-version`: the removal refuses if anything
changed since, and names the version it reviewed now. The version binds only a removal that Ployz
reviews before it runs. Removing an environment with nothing deployed, such as a new empty
project, doesn't compare it, so it goes ahead even when the version you pass is stale.

`ployz env rm` and `ployz project rm` take what runs off your servers and wait for it. If a server
doesn't answer, the command returns with the environment still being removed, names the server,
and exits 3. Ployz Cloud tries again each hour, so it finishes within the hour after the server
answers or you remove it with `ployz server rm`. To finish it sooner, run the same `ployz env rm`
or `ployz project rm` again: it needs no new `--expect-version`, but still asks yes or no as the
first run did. Once it's off your servers, it says `Moved Environment shop/qa to Trash.` with the
date it's deleted for good, and `ployz env restore` or `ployz project restore` brings it back
until then (see [Get a deleted one back](../environments/environments.md#get-a-deleted-one-back)).
With `--json` it reports `removal: trashed` with `deletes_at`, or `removal: removed` without Ployz
Cloud, once the environment is gone from `ployz env ls`, or for `project rm` the project from
`ployz project ls`. Until then it reports
`removal: removing`, with the removal's `id` and the removal deployments it ran in `deployments`.
When one of them didn't apply, it also reports that deployment in full under `deployment` (its
`status`, `outcome` and `nodes`) and `next`: the command that finishes it, with the same
`--ployz-config` when you passed one. Each server it waits on is under `waiting_on`, by its name
in `server` and its ID in `server_id`.

Ployz colors its output in a terminal. With `CI` set or `TERM=dumb`, it prints plain text even in
one. A question goes to the terminal itself (`/dev/tty`), so it still asks with `TERM=dumb` and with
stdin or stderr piped. With `--json` nothing asks: the command exits 4 and its error names the
flag that answers.

### When nobody is there to answer

When a coding agent runs `ployz`, nothing prompts and nothing waits for a person, even under a
terminal: Ployz runs as it does in CI, and answers in JSON as if `--json` were given. A yes-or-no question exits 4 with the
command that answers it and says what stopped the question, a deploy waiting on a passkey and `github connect` print their link
and exit, and `server rm` or `server forget` follows Ployz Cloud's removal for one minute, then
leaves it running there. Ployz knows an agent by the variables agents set, such as `CLAUDECODE` or
`CODEX_THREAD_ID`, or by `AI_AGENT`; `AI_AGENT=0` turns that off. Any other run without a
terminal, or with `CI` set, never prompts or waits for a person either: it prints links and exits as above. On Linux, nor does one at a terminal whose input has already ended,
such as under `script` with nothing piped in: it refuses as it does with no terminal, and names the flag to pass.

A `ployz deploy` that nobody can be asked in does what Ployz Cloud's
[permissions](../account/permissions.md) decide for that login:

- **allow**: when the environment's **Agent deploys** is **Allow** and the run is an agent's, it
  deploys, though one that destroys something still needs `--yes`. Allowed any other way, it stops
  and exits 4 with `allowed_needs_confirm`: `You're allowed to do this. Continue with
  --yes if that's what the user wants, or show this to the user first.` One that turns on or
  changes automatic deploys always stops this way, because every later push to the branch deploys
  too: `This turns on automatic deploys: every push to main of acme/web builds and runs
  web on your servers. You're allowed to do this. Continue with --yes if that's what the user wants,
  or show this to the user first. Nothing deployed.` It names the command with `--yes`.
- **ask**: as for an agent's deploy where **Agent deploys** is **Ask first**, it prints the reason
  and a link a person approves with their passkey, and exits 4 with `approval_required`. `ployz approval wait <id>` follows it, and `--approve link` waits for it
  instead.
- **deny**: it deploys nothing, exits 5 and names the rule, such as your role's or the key's.

Data only a person can approve, such as a volume mount that holds existing data, always asks,
whatever the settings allow. A CI key or `ployz login --agent` never turns on automatic deploys
itself: its deploy waits for a person's link, or for someone to turn on **Deploy every push** once.
Check first with `ployz deploy --dry-run --json`: it adds `decision` (`allow`, `ask` or `deny`),
`reason`, `rule`, `needs_yes` and `automatic_deploys` (`creates`, `widens`, `renews` or `null`) to
the plan. `needs_yes` means a run with nobody to ask stops for `--yes` if it has anything to sign.
The `review` tool gives an agent the same answer. At a terminal, turning on automatic deploys is
part of the deploy's one question: `Deploy web to app, then every push to main of acme/web?`

Set `NO_COLOR=1` or pass `--color never` to turn color off, or `--color always` to keep it
when you pipe the output. A piped list stays plain tab-separated text either way. Put `--color` before `--`, and before the command `ployz exec` runs;
after either, it belongs to that command.

## Follow and inspect deployments

`ployz deployment ls` lists the environment's deployments, newest first, with each one's status
and saved revision. `ployz deploy` keeps following a queued deployment. If it is still queued after
30 seconds, the CLI names the deployment it waits for, like
`Deployment #2 waits for Deployment #1 to finish.`, with the `ployz deployment show` command for
that one. If nothing is ahead of it, the CLI says no server has started it yet and points at
`ployz server ls`.

If the CLI stops following, run `ployz deployment follow 37` to resume watching
Deployment #37 without starting another deployment. Use `ployz deployment show 37`
if you only want its current status.

After a `git push`, `ployz deployment follow --commit $(git rev-parse HEAD)` waits for the
deployment that push starts, then follows it like `ployz deploy`. A push held by
[Wait for CI](../deploy/github.md#wait-for-ci) waits until its checks pass, and stops if one
fails or they're still pending 30 minutes after it first sees the hold. If no matching deployment
appears within 5 minutes, it
stops with the usual reasons: no automatic deploy covers the branch or **Auto-deploy** is off,
the push changed no watch path, or the deploy waits for a person's approval. Check `ployz deployment ls` to see what did run.

`ployz deploy` prints **Live** when the last new copy is in rotation and listed by the
proxies and the Store has recorded the switch. A start-first replacement keeps its
old copies in rotation until that record commits. You can keep watching `stopping_old`
while Ployz retires the old copies. A cancellation that reaches the Store before the
switch rolls the replacement back. After Live, cancellation stops cleanup and leaves
the new copies serving. Cleanup names each old copy whose removal could not be
confirmed. The command returns after cleanup and exits 3 if an old container was
left running, including when a later scale-down step failed. If cancellation
interrupts a removal reply, the command reports the copy's cleanup as unconfirmed
and exits 3. A removal whose reply was interrupted may still complete.

To inspect per-server progress, run:

```sh
ployz --json deployment show 37
```

Each service's `nodes[].rows[]` records the servers where work ran, its state, and its start
and finish times. Each row identifies its server with `machine_id`. The `server` field is a
display name and can repeat across servers. Volume rows use the same server IDs to group
the work of services that mount them. A running row also names its phase. Failed rows retain
the cause chain and up to ten final container log lines when available, with sealed variables
and secret-shaped values such as `password=…` replaced. Other values, such as `NODE_ENV` from
the image, show as the container printed them. These outcomes stay with that deployment
when you deploy again. Unchanged services have no rows because no server work ran.

`ployz deployment show` shows when the deployment went live, including deployments that
reported a later failure. In JSON, `live_at` is in Unix seconds. Every Service with new
copies must confirm its switch before the timestamp is recorded. A waiting Service
prevents that confirmation. A plan that only removes copies or updates them in place
goes Live when its last step succeeds. History marks the revision with the most
recent recorded switch as Live, even if cleanup failed. Deployments recorded by
older Stores use their Applied result. An Applied shutdown clears the Live marker.

The command ends with the deployment's steps and how long each took, such as
`building api  +2.1s  41.3s`. Waits are steps too, so a slow deployment shows what it waited
on: `queued` until a runner picked it up, `health_check`, `waiting_for_new_routes` until every
proxy lists the new copies, `waiting_for_switch`, `waiting_for_old_routes` until every proxy
drops the old ones (a Service that replaces at most 4 replicas can skip it, unless a proxy still lists older replicas that are gone), and `recording` while the runner saves what happened. Work steps include
`pulling_images`, `starting`, `switching_traffic`, `stopping_old` and `checking_ingress`. A
step the deployment stopped in reads `stopped here`. Old
replicas retire once traffic switched to the new ones. Usually that is after the deployment
applied; a deployment that also deletes volumes retires them first and applies only once the
deletion succeeds, so it can still fail after they are gone. On an applied deployment, a
`stopping_old` still going reads `running` while the runner is cleaning up. It reads
`left running` when a replica was left running or `not seen gone` when removal could not
be confirmed. With
`--json`, `steps[]` has each step's `name`, its `service` when it belongs to one, and
`started_at` and `ended_at` in Unix milliseconds. A step it stopped in has no `ended_at`.

Work your cancel stopped reads `cancelled`. In `--json`, its row keeps `"state": "failed"` with
`"cancelled": true`, and so does its service: `"outcome": "failed"` with `"cancelled": true`. Work
Ployz stopped because the deployment lost its runner reads `interrupted`, and its row keeps
`"state": "failed"` with `"interrupted": true`. A build reads `interrupted` when its deployment
ended, or lost its runner, before the build reported how it ended, and keeps `"status": "failed"`
with `"interrupted": true`. Older Ployz versions ignore these markers and read the work and the
build as failed. If the runner stops reporting, unfinished rows read `unknown`. Completed and
failed rows keep their recorded outcomes.

`ployz deployment redeploy`, `start` and `cancel` do what the buttons on a deployment's page do.
Before a rollback, `ployz deployment redeploy 4` asks in a terminal; outside one, it needs `--yes`. A redeploy Ployz Cloud sends to a person takes `--approve link` and `--no-wait`, as
[`deploy` does](#wait-for-a-persons-yes). A rollback that deletes volume data lists those volumes
and asks `Delete the data of postgres-data? [y/N]`; `--yes` answers that too.

`ployz history` lists the environment's saved versions with when and by whom each was saved, the
settings it changed and its message; the live one says `(live)`. It shows the newest 50; `--limit 100`
shows more.
`ployz history restore 2 --preview` reviews a rollback without writing. `ployz history undo 2` stages an Undo, and
`ployz history undo 2 --change web.env.LOG_LEVEL` undoes only that one change, with any change the same save tied to it. One that
would overwrite draft changes refuses, names those fields and gives the same command with
`--accept-overwrite`; run it only after reviewing them. Both list each variable that came back Not
set, and `--json` carries them as `not_set`. The agent's `deployment_list` tool, with `versions`, lists them with
each change's path, and its `history` tool restores or undoes one by revision number, or one change by
its path; one that would overwrite draft changes refuses and names them first.

When a deploy would delete a volume's data, `ployz deploy` and `ployz deploy --skip-deploy` show
what goes and ask once, like `Delete the data of postgres-data? [y/N]`. Your yes holds for the
version it showed. If the environment changes before the deploy runs and it would now delete
something else, it asks again with `What this deletes changed since your yes.` Without a terminal,
pass `--yes`. If Ployz can't check your servers for that data and you passed `--connect`, the
refusal names the address you gave when Ployz doesn't know which server that is. With `--json`,
the error's `cause` lists it.
