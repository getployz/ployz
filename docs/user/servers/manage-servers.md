---
title: Manage servers
description: Server status, what runs where, roles, upgrades, and removing a server.
---

The **Servers** page lists every server in your organization. Open one to see what runs on it,
turn builds on or off, or remove it.

## Check your servers

Each row shows a server's name and the services on it, up to three by name and then a count like
**+2**. A green dot means the server is online, and the row says nothing more. A row names its
status only when someone should look.

![The Servers page, listing each server, what runs on it and its status](../images/servers-page.png)

| Status | What it means |
| --- | --- |
| Green dot, no word | The server is up and in touch with your other servers. |
| **Building** | Online, and running builds right now. |
| **Offline** | Your other servers can't reach it. See [A server shows Offline](../troubleshooting/servers.md#a-server-shows-offline). |
| **Unknown** | Ployz can't tell whether it's up. Check it as you would an offline one. |
| **Upgrading** | Ployz is upgrading it. See [Upgrade Ployz on a server](#upgrade-ployz-on-a-server). |
| **Upgrade failed** | Its last upgrade didn't finish: it failed, stopped partway, or Cloud couldn't tell how it ended. A failed upgrade goes back to the release it ran before. **Show details** on its page has where it stopped and any error. |

When the list is wide enough, each row also shows the name of the server's region, if it has one, and how much
of its CPU and memory is in use right now. The meters stay empty until the server sends a reading, and an offline server shows
none. A dash means no recent reading reached Ployz for that meter: the server sent none, or its
clock runs behind, so its readings look old. The server's page has disk and the full picture.

A server that can hold [managed volumes](../services/volumes.md) shows nothing about storage.
**Docker only** means it was added with **Docker only** storage, or fell back to it because it
can't run ZFS, and holds plain Docker volumes only. See
[Start without ZFS](add-a-server.md#start-without-zfs).
**Volume support unknown** means Ployz couldn't confirm that managed volumes are available.
If it appears after a restart, run `sudo zpool status` on that server to check whether its
storage pool came back before replacing or removing any volumes.

If the page shows **Can't reach your servers right now**, see
[Troubleshooting servers](../troubleshooting/servers.md#cant-reach-your-servers-right-now).

## See what runs on a server

Click a server. Its page shows its status and public IP address, then:

- **Resources**: meters for CPU, memory and disk now, then charts of CPU, memory and network over
  the range you pick, from **1h** to **30d**. The meters and the values above each chart always
  show the last few minutes, whatever the range; a dash means no recent reading, either because the
  server sent none or because its clock runs behind.
  Network shows each interface in its own color, out as a solid line and in as a dashed one. The
  disk bar splits used space into **Volumes**, **Mirrors**, **Logs and metrics** and **Other**,
  then **Free**. Space the server couldn't attribute to one of those shows as **Used**. A stretch
  the server didn't measure is hatched **Not measured**. A server on an older Ployz version reads
  **Upgrade web-1 to see its metrics**. If it doesn't reply, the section reads **web-1 didn't answer**.
  While the server is offline, the page leaves Resources out.

  ![A server's Resources: CPU, memory and disk meters over CPU, memory and network charts](../images/server-resources.png)

- **Running here**: the server's services, with the CPU and memory each uses on this server now,
  refreshed when you open or return to the page. A service with no recent readings on this server
  shows **–**. Past five, **All 12 services** opens the
  full list, with a filter. While the server is offline, each one says whether it's **Still on**
  another server or **Down**.
- **Services**: **Run services here** and **Drain**. See
  [Change what a server does](#change-what-a-server-does).
- **Builds**: **Run builds here** and **Builds at once**. See
  [Where builds run](../builds/where-builds-run.md#build-on-your-servers).
- **Region**: where the server sits. See [Set a server's region](#set-a-servers-region).

![A server's page: Running here with each service's CPU and memory, then Services](../images/server-running-here.png)

An entry marked **Not in any Project** is left over from a deleted project or environment; see
[Clean up after a deleted environment](#clean-up-after-a-deleted-environment).

When you restore a server from a snapshot of its disk, Ployz picks its services and web server back
up as they were when the snapshot was taken. Your next deploy updates them as usual.

## Reach a server from the CLI

When the CLI reaches your servers through Ployz Cloud, only owners and admins can run these commands:
`exec`, `service start`, `service stop`, `service restart`,
`service port-forward`, `server ls`, `server show`, `server logs`, `server set`,
`server drain`, `server upgrade`, `server rm`, `server forget <server>` and `server clean`
without `--namespace`. A member who runs one gets this, and the command exits 1:

```text
Server access needs an admin. Ask an owner or admin of acme.
```

Members can still deploy, and still see logs and restart services on these pages. `logs`, `ps`
and `metrics` still work for them in the CLI: Ployz Cloud reads the servers for them and shows
each server's newest 200 lines at most, so `logs --follow` needs an owner or admin. An admin
moved to member loses this access within 5 minutes.

### Use Ployz on a server without root

On a server, `ployz` and `--connect ssh://USER@HOST` reach Ployz through its local socket, which
root and members of the server's `ployz` group can use, with the same full access. The install
adds the user that ran it with `sudo`, and `ployz server add USER@HOST` adds `USER`. To let
another user in, run this on the server; it takes effect at their next login or SSH connection:

```sh
sudo usermod -aG ployz USER
```

Anyone in the group can do anything root can do with Ployz on that server, so add only users you
would give root. Installing Ployz and setting a fresh server's first key still need root.

### Approve a device

`exec` and `service port-forward` need an approved device. Until yours is approved, they refuse
and point you at `ployz login`. Every other command works as before.

`ployz login` signs you in and approves this computer's device in one step:

```sh
ployz login
```

It opens one page in your browser. Confirm the sign-in code, then check that the page shows the
same 20-character device code as your terminal, such as `mmg42-klgyq-p3w7d-xa5re`, and choose
**Approve**. Your passkey approves this computer on every server that doesn't trust
it yet, and `login` waits, then lists what each server did. Approving needs an owner or admin
whose passkey your servers trust. Ployz Cloud only passes the approval on, and each server checks
your passkey and the device it names. A server that's down then doesn't get the device; run
`ployz login` again once it's back. While any server still runs a release before 0.4, `login`
signs you in, approves nothing, and warns with the `ployz server upgrade` command to run first.

`exec` and `port-forward` use the device only once a server approves it, so a login nobody
approves leaves them as they were.

With `--json`, `login` prints the page at once unless you pass `--wait`, and while it waits it
streams an `approval` event with the page and the device code.

You can also approve someone else's device from a device that's already approved:

```sh
ployz device approve mmg42-klgyq-p3w7d-xa5re
```

`approve` takes the code with or without dashes, in any case. The device must have run
`ployz login` in the last 24 hours, and runs it again afterwards to start using the device.

To approve your computer's own device, run this on your computer, connecting to any one of your
servers:

```sh
ployz device approve --this-device --connect ssh://root@HOST
```

It makes the device key if your computer has none and adds it to every server it reaches through
that one. With
`--connect`, the server's first key trusts only your computer and the server's SSH. Run on a
server's own terminal, it refuses: a device made there would stay trusted after the server is
gone.

`approve` refuses a key from Ployz Cloud that doesn't hash to the code you typed. It says the
device gets Full access to every server you approve it on, and asks first. Pass `--yes` to skip
the question. Take the code from the person who ran `ployz login`, not from a web page.
It then adds the device to every server and lists what each server did. A server that's down when you approve doesn't get the device.
Run `approve` again once it's back.

```sh
ployz device ls
ployz device rm mmg42klgyq
```

`device ls` shows this computer's device and each passkey by its full code, and other devices by
the first 10 characters of theirs. `device rm` takes either form and removes the device from every server
that answers. A server that doesn't answer is listed under failures, and one with no direct
connection under omissions. Either way the command exits 3.

A removal is for good: a server that removed a key never trusts it again, even when someone
approves it later. A command from that device that a server is still working on stops at its next
step and changes nothing more. That covers a command waiting behind another one, a removal waiting
for a service's connections to drain, and a volume change waiting behind another volume change. A
volume step already running on a server, such as a move's switch or a resize whose command was
cancelled, finishes first: the removal waits for it there, so once `device rm` returns, nothing that
device asked for is still changing the server. The one exception is a volume step the server's
storage plugin is still working on after 2 minutes: the server stops waiting for it, so the removal
can return before it does, and a resize like that can still finish afterward. If the same key also holds another connection slot on
that server, such as Ployz Cloud's, the command goes on with Operator access only, so it can't start
a container that only that device approved.
What that device left running on a server stops there before `device rm` returns, even when its
key holds another slot: an `exec`, with or without `--detach`, a `port-forward`, a build, queued or
running, and a build grant, including an image push still on its way to the server. If any of it
doesn't confirm it stopped within 90 seconds, for example because Docker stopped answering, that
server reports the removal as failed and names each thing that didn't stop. The same goes for work
that ended earlier without confirming it stopped, such as a build whose builder Docker couldn't
remove. The device is removed there all the same, and every later key change on that server, such
as another `device rm` or `ployz key add`, reports the same work again until the server sees it
stopped. An image push whose last step got no answer stops being reported once the server finds
the image stored, and the next key change names it as stored after the removal, once. It also
stops once the server process that took the push has restarted without storing it. An `exec`
that Docker lost track of by restarting before the server saw the command start stays reported,
because the command may still run. A build that can't confirm it stopped has the secret values it opened deleted at once,
and starts no further step. For an `exec`, "stops" means the command's own process. A child it
started in the background, for example with `&` or `nohup`, can keep running in the container after
the command exits; to be sure nothing a removed device started is left, redeploy the service.
Every server that answers marks the key removed, including one that never
trusted it, so an approval of that key still on its way there is refused. If no server can name
the key in full, for example because every server that trusted or removed it is away, a server that never held
it shows `not marked removed` and the command exits 3; run it again once those servers answer.
A server that removed the key while it still ran 0.3 doesn't keep the full key. If it was the last
one that knew the key, a retry keeps showing `not marked removed`. That only matters while an
approval of that key is still on its way and hasn't expired.
A server that is still joining when you remove the key that approved its join is refused too. If
it still waits for approval, approve the join again with another key; if it had already used its
approval, install it fresh: run `sudo ployz-uninstall` on it and add it again. A server refuses to remove
the last device or passkey it trusts; approve another one first.
Removing this computer's own device warns first. To manage your servers from it again, delete the
`device.key` file the warning names, then run
`ployz device approve --this-device --connect ssh://root@HOST`.

### Pin your cluster's key

`ployz private-access on`, `ployz ingress use tunnel` and sealed variables seal the secret on
your computer, to your cluster's key. Before the CLI seals through Ployz Cloud, it checks the key Ployz Cloud sends
against one it read from a server itself. When you start a cluster with
`ployz server add ssh://…`, the CLI reads the first server's key over that SSH connection and
pins it for you. Otherwise read it once per organization, over SSH or on a server:

```sh
ployz device pin --connect ssh://root@203.0.113.10
```

`pin` reads the key from that server, never through Ployz Cloud, and keeps it on this computer
for the organization you're signed in to. It reads only over SSH or the server's local socket,
and refuses a plain TCP connection or one Ployz Cloud chose. It also refuses a server whose key
isn't the one Ployz Cloud has for that organization.

Until you pin the key, the CLI refuses to seal through Ployz Cloud and names `ployz device pin`.
If Ployz Cloud later sends a different key, the CLI refuses too, and the secret never leaves your
computer. The pin stays when you forget your servers, since the next server may recover the same
key, and the next cluster you start over SSH pins its own key. If your cluster's key changed, for example after you [started fresh](recovery-code.md#start-fresh)
or started a new cluster without a recovery code, run `pin` again. Over
`--connect ssh://`, `ployz private-access on` and `ployz ingress use tunnel` read the key from
that server and need no pin.

### Add a passkey
