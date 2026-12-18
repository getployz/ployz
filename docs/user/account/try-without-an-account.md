---
title: Try Ployz without an account
description: An agent gets its own organization with one call, deploys to your server, and hands you a link to keep it.
---

An agent can start on Ployz before anyone signs in. One call gives it a key and an
organization of its own, named Agent sandbox. It can add a server and deploy right away. To keep
what it built, a person opens the claim link and signs in with GitHub within 24 hours.

## Get a sandbox

1. Ask Ployz for a sandbox.

   ```sh
   curl -fsS -X POST https://ployz.dev/api/agent/signup
   ```

   The reply holds a `key`, the `organization`, a `claimUrl` and `expiresAt`, 24 hours from now.
   The key is shown once. Ployz Cloud keeps only a hash of what it acts with.
2. Give the key to `ployz`. Every command after this acts in the sandbox.

   ```sh
   export PLOYZ_KEY=<key>
   ```

   The key acts only in Ployz Cloud. Your servers never trust it to sign anything, and it can't
   make or change keys.

One address gets 5 sandboxes an hour and 20 a day. Past that, the call answers `429`. Try again
later.

## Add a server and deploy

Run these on the agent's own computer, with root SSH to the server. The server trusts this
computer's device, and the device signs every deploy.

1. Set the key and point `ployz` at the server, install Ployz, and add the server.

   ```sh
   export PLOYZ_KEY=<key>
   export PLOYZ_CONNECT=ssh://root@HOST
   curl -fsSL https://ployz.sh | sh
   ployz server add root@HOST --accept-new-host-key
   ```

   `--accept-new-host-key` trusts the server's SSH host key the first time this computer sees
   it. Leave it out when you have already recorded that key.

2. Make a project with one service, and give it an https address on the port the image listens on.

   ```sh
   ployz project new demo
   ployz service add web --image nginx:1.29-alpine
   ployz domain add web --port 80
   ```

3. Deploy. `--yes` signs it with this computer's device, as nobody else is there to say yes.

   ```sh
   ployz deploy --yes
   ```

4. Run `ployz get web.domains` for the address, like `web.anon-56br6lsh.ployz.app`.

Volumes and secret variables work too, since the device signs them. Only that device signs in a
sandbox: a deploy that needs a new signature, such as one through Ployz's MCP tools, is refused,
and you deploy from that computer instead. To add another server, run
`ployz server add root@HOST2 --accept-new-host-key` the same way: `PLOYZ_CONNECT` lets this computer approve its join
on the first server.

## Hand over the claim link

Send the person the `claimUrl`. They open it and sign in with GitHub, and they keep the sandbox
on their way back. A person who is already signed in clicks **Keep this Organization** instead.
The organization, its servers and its projects are theirs now, and they become its owner. The
agent's key keeps working for 90 more days, and the servers keep trusting the agent's device.

To keep the agent working for you, have it sign in as you. It runs `ployz login` without
`PLOYZ_KEY` and gives you the link, then `ployz login --wait`. Approve it, and check that `ployz
status` names you and the kept organization. If it names someone else, the agent runs `ployz
logout` and signs in again for you to approve; if only the organization differs, `ployz org use
<organization>`. From then on
its deploys are yours: signed by the device your servers already trust, with nothing to approve.

Your servers trust only the agent's device until you approve your passkey on them. Copy the
`ployz device approve …` command **Security** shows beside your passkey, and have the agent run it
with `--yes` added.

If the agent is gone, approve your own computer over SSH instead:
`ployz device approve --this-device --connect ssh://root@HOST`.

If the link says **This sandbox expired**, the 24 hours are up. Run the agent again for a new
sandbox. If someone already kept it, its owner can invite you.

## What waits for a claim

Until someone keeps the sandbox, these wait for a claim.

- add a custom domain
- make a CI key or an agent login
- invite a member
- manage billing
- connect GitHub

Each one stops with **Claim this Organization** and the claim link. Open it, sign in, and try
again. Generated addresses work before a claim. Once a person owns the organization, a deploy
with the sandbox key asks them first, as any agent's does, until the agent signs in as them. See [Deploy what the agent staged](connect-an-agent.md#deploy-what-the-agent-staged).

## When nobody claims it

A sandbox nobody keeps ends 24 hours after the call, and its claim link stops working. Ployz
looks for ended sandboxes every 15 minutes. When it finds one, it removes the projects, then the
organization, and the servers leave it. A claim made in time keeps everything, even when a removal
starts at the same moment.

A server that doesn't answer holds the removal up. Ployz forgets it only after an hour of silence,
then removes the organization without it. The hour starts when Ployz first fails to reach the
server. It starts again each time the server answers, and when the server is paired again. A
server answers as soon as Ployz connects to it, even if the removal then fails there. A server
that keeps answering is never forgotten, and the removal waits for it.

A forgotten server keeps running its services, and its volume data stays on the disk. To clean
it up, see [Forget a server that is gone](../servers/manage-servers.md#forget-a-server-that-is-gone).

**Next:** [connect an agent to Ployz Cloud](connect-an-agent.md) once you have an account.
