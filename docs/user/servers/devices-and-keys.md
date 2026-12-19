---
title: Devices and keys
description: Reach your servers from the CLI. Approve a device, add a passkey, pin your cluster's key, and make CI and agent keys.
---

Your servers decide who may act on them, not Ployz Cloud. A passkey approves from your browser, an
approved device (a computer where you ran `ployz login`) acts from the CLI, and a CI or agent key
ships new versions of what a person approved. Ployz Cloud carries their signatures but can't make
one. **Security** shows which of yours each server trusts; see [Security](../account/security.md).

## Reach your servers from the CLI

When the CLI reaches your servers through Ployz Cloud, only owners and admins can run the commands
that act on a server: `exec`, `service start`, `service stop`, `service restart`,
`service port-forward`, `server ls`, `server show`, `server logs`, `server set`, `server drain`,
`server upgrade`, `server rm`, `server forget` and `server clean` without `--namespace`. A member gets this, and the
command exits 1:

```text
Server access needs an admin. Ask an owner or admin of acme.
```

Members can still deploy, and see logs and restart services in the dashboard. `logs`, `ps` and
`metrics` still work for them in the CLI, with each server's newest 200 lines of logs at most, so
`logs --follow` needs an owner or admin. An admin moved to member loses this access within 5
minutes.

### Use Ployz on a server without root

On a server, `ployz` and `--connect ssh://USER@HOST` reach Ployz through a socket that root and
members of the server's `ployz` group can use, with full access. The install adds the user that ran
it with `sudo`, and `ployz server add USER@HOST` adds `USER`. To let another user in, run this on
the server; it takes effect at their next login:

```sh
sudo usermod -aG ployz USER
```

Anyone in the group can do anything root can do with Ployz on that server, so add only users you
would give root.

## Approve a device

`exec`, `service port-forward` and the rest of
[What needs an approved device](#what-needs-an-approved-device) need this computer approved as a
device. Until it is, `exec` and `port-forward` refuse and point you at `ployz login`.

1. Run `ployz login`. It opens a page in your browser.
2. Confirm the sign-in code, then check that the page shows the same 20-character device code as
   your terminal, such as `mmg42-klgyq-p3w7d-xa5re`.
3. Choose **Approve**, then **Use passkey**.

Your passkey approves this computer on every server that doesn't trust it yet, and `login` lists
what each server did. Approving needs an owner or admin whose passkey your servers trust. A server
that's down doesn't get the device: run `ployz login` again once it's back. If a server doesn't
trust the passkey you approved with, `login` names it, exits 3 and prints the command that fixes
it; see [Add a passkey](#add-a-passkey).

To approve someone else's computer from your approved device, use the code their `ployz login`
printed:

```sh
ployz device approve mmg42-klgyq-p3w7d-xa5re
```

The device gets full access to every server you approve it on, so take the code from the person,
not from a web page. `approve` asks first, and refuses a key from Ployz Cloud that doesn't match
the code. A request expires after 24 hours.

With no approved device yet, approve your own computer over SSH, once for each server:

```sh
ployz device approve --this-device --connect ssh://root@203.0.113.10
```

Run it from your own computer: the CLI refuses to make a device on a server, since it would stay
trusted after the server is gone.

### Remove a device or passkey

```sh
ployz device ls
ployz device rm mmg42klgyq
```

`device ls` shows this computer's device and each passkey by its full code, and other devices by
the first 10 characters of theirs. `device rm` takes either and removes the device or passkey from
every server that answers. When a server doesn't answer, the command names it and exits 3; run it
again once the server is back.

A removal is for good: a server never trusts that key again, even when someone approves it later.
Before `device rm` returns, each server stops what the device left running there, such as an
`exec`, a `port-forward` or a build; one that can't confirm within 90 seconds reports the removal
as failed and names what's left, though the device is removed anyway. A process an `exec` started in the background can outlive it,
so redeploy the service to be sure nothing is left. Removing the device that approved a version also
stops CI and agent deploys built on that version, until a person deploys on a device again.

A server refuses to remove the last device or passkey it trusts: approve another one first.
Removing this computer's own device warns first; to use it again, delete the `device.key` file the
warning names and approve it again. A server still joining with an approval from the removed key is
refused too: approve its join again with another key, or, if it already used the approval, run
`sudo ployz-uninstall` on it and add it again.

When someone leaves your organization, their passkeys and devices stay trusted until an owner or
admin removes them; see [Invite people](../account/organizations.md#invite-people).

## Add a passkey

A passkey approves from your browser: a deploy, an
[automatic deploy rule](../deploy/github.md#approve-a-rule-for-deploys-on-push), Private Access,
a new server's [join](add-a-server.md#approve-a-join), a server's
[removal](remove-a-server.md), and the [trash](../services/volumes.md#get-deleted-data-back). It
can't open a connection, run `exec` or approve a device.

Ployz Cloud asks you for a passkey when you sign up. A passkey is yours, not an organization's, so
it works in every organization you join. To add another, open **Security** from your avatar and
choose **Add passkey**.

A passkey counts on a server only once that server trusts it. To approve one on every server, run
this on a device your servers trust, with the passkey's code from **Security**:

```sh
ployz device approve 3dcgu-crdnx-p3w7d-xa5re
```

Without a trusted device, run the command **Security** shows on each server instead. It changes
only that server, and members of its `ployz` group can leave out `sudo`:

```sh
sudo ployz key add pk1_…
```

Until a server trusts your passkey, deploy from an approved device with `ployz deploy`. A server you
add trusts the passkeys of the server that admits it.

When your passkey can't act from the browser you're in, the dashboard says why and links to
**Security**:

- `Your passkey didn't answer. Try again.` Your browser offered none of your passkeys, or you
  closed the prompt. Use the device that holds your passkey, or add one in this browser and approve
  it.
- `Your servers don't trust your passkey yet.` **Security** shows the command that approves it.

## Pin your cluster's key

Sealed variables, `ployz private-access on` and `ployz ingress use tunnel` seal the secret on your
computer, to your cluster's key. Before the CLI seals through Ployz Cloud, it checks that key
against one it read from a server itself. A cluster you start with
`ployz server add root@203.0.113.10` pins its key unless another is pinned. Otherwise, pin it
once per organization:

```sh
ployz device pin --connect ssh://root@203.0.113.10
```

`pin` reads the key over SSH or on the server, never through Ployz Cloud, and keeps a
[copy](recovery-code.md#keep-a-copy-on-your-computer). Until then, the CLI won't seal through
Ployz Cloud. If Ployz Cloud later sends another key, the CLI refuses, and the secret never leaves
your computer. If your cluster's key changes, as after you
[start fresh](recovery-code.md#start-fresh), run `pin` again.

## Add a CI or agent key

A CI or agent key ships a new image, variables and start command of services a person approved,
with no device. Volumes, domains, ports, registry logins, removals and anything outside its
environments still need a person. An agent gets its key from
[`ployz login --agent`](../cli/overview.md#log-an-agent-in). Make a CI key on your approved device,
signed in to Ployz Cloud:

```sh
ployz key add --ci --env production --name github-actions
```

A key deploys only to the environments you name, and `--service` and `--volume` narrow or widen
what it can ship; see [`ployz key add`](../reference/cli/key.md#ployz-key-add). The command shows
what the key can reach and which servers will trust it, then asks. Every server must answer. It
prints `PLOYZ_KEY=...` once: store it as a secret in your CI, as in
[Deploy from CI with a key](../deploy/deployments.md#deploy-from-ci-with-a-key).

A CI key made before keys had to name their environments deploys nowhere and can't be rotated.
Make a new one, put its `PLOYZ_KEY` in your CI, then remove the old one.

### Change, rotate or remove a key

`ployz key ls` lists each key with where it can deploy and the servers that trust it.

`ployz key scope <code>` changes where a key can deploy. Its flags name the whole new grant, so a
volume or name you leave out is dropped; `--add-volume` adds a volume and keeps the rest. A change
that only narrows the key goes through at once, and one that widens it asks first; with `--yes` a
widening is refused instead.

A key's volume is one particular volume. When you move a service's volume from the CLI, each key
that could mount it follows to the new one. The same move from the dashboard leaves the key behind,
and its next deploy refuses with the `ployz key scope --add-volume` line that fixes it.

`ployz key rotate <code>` swaps a key for a new one with the same scope. It redeploys what the old
key signed under the new key, and removes the old key once every redeploy applied. Put the new
`PLOYZ_KEY` in your CI as soon as it prints: while CI still deploys with the old key, the old key
stays. If the rotation stops partway, run the same command again on the same computer.

`ployz key rm <code>` removes a CI or agent key from every server, for good. A container the key
approved keeps running until it stops, then refuses to start again with
`The key that approved this was rotated or removed; deploy again.` Signed out, `key rm` can't revoke
the key's Ployz Cloud token: revoke it under **Organization → Tokens**.

> [!WARNING]
> If a key leaks, run `ployz key rm <code>`, then deploy on a device, answering y. Don't rotate a
> leaked key: a rotation signs again whatever the old key deployed, including anything someone
> shipped with it.

## What needs an approved device

Each server checks these itself, whoever asks:

- **Deploys.** A server runs a service only from a spec an approved device or your passkey signed,
  or under an [automatic deploy rule](../deploy/github.md#approve-a-rule-for-deploys-on-push). See
  [Deploy from an approved device](../deploy/deployments.md#deploy-from-an-approved-device).
- **Builds.** A server runs a build only when an approved device started it or a rule covers it.
  See [Which builds need an approved device or a rule](../builds/where-builds-run.md#which-builds-need-an-approved-device-or-a-rule).
- **Joins.** See [Approve a join](add-a-server.md#approve-a-join).
- **`exec`, `service port-forward`, and approving or removing devices.** These need a direct
  connection from an approved device, or SSH to the server. Whoever can SSH into one server as root
  can approve a device on all of them.
- **An exact release.** Ployz Cloud can only follow `stable` or `beta`, and never downgrades. See
  [Upgrade from the CLI](upgrade-servers.md#upgrade-from-the-cli).
- **Removing or forgetting a server.** It takes an approved device, SSH, or your passkey for that
  one removal. A CI or agent key approves none.

These need no signature, only the yes they already ask for: restarting, stopping and starting a
service, deleting a service, volume or environment, upgrading servers along your release channel,
and mirroring, restoring or resizing a volume. For agents, see
[Choose what asks first](../account/permissions.md#choose-what-asks-first).
