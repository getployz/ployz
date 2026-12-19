---
title: Troubleshooting servers
description: Fix install failures, servers that don't join or go offline, and full disks.
---

Fixes for adding a server, keeping it connected and keeping its disk free. Commands with `sudo` run
on the server; `sudo journalctl -u ployz -n 200` shows Ployz's logs there.

## The command can't use sudo

You'll see `sudo: command not found` or `run this command with sudo`.

- **`sudo: command not found`**: you're root on a server without `sudo`. The CLI is already
  installed, so run the part after `&&` again without `sudo`, and paste the token when it asks:

  ```sh
  ployz server add
  ```

- **`run this command with sudo`**: keep the `sudo` the dashboard command includes, or run it as
  root.

## `server add` stops at the server's SSH host key

- `This computer doesn't know the SSH host key of 203.0.113.10 yet.` With `--yes`, or from a
  script, `ployz server add` can't answer ssh's question. If it's the server you just created, run
  the same command again with `--accept-new-host-key`, as the `next:` line shows.
- `The SSH host key of 203.0.113.10 changed since this computer last connected.` A reinstalled
  server gets a new key, but so does someone in the way. Check the key with your host provider,
  remove the old one with `ssh-keygen -R 203.0.113.10`, and run the command again.
  `--accept-new-host-key` never trusts a changed key.
- `SSH to 203.0.113.10 didn't log in within 60s.` Run the `inspect:` line to see where ssh stops.

## My server isn't supported

You'll see `Unsupported platform`, `Ployz requires systemd`, `unsupported Machine architecture`,
`Ployz Machine must be Linux` or `Disk is 6 GiB. Ployz needs 7 GiB.`

Use an amd64 (x86_64) or arm64 (aarch64) server running a Linux distribution with systemd, with a
main disk of 8 GB or more. To see everything that would stop Ployz on a server, without changing
anything, run this once the install has downloaded Ployz; `assessment.blockers` lists each problem:

```sh
sudo ployzd install --probe --json
```

## The server couldn't reach GitHub

You'll see `Couldn't reach GitHub. Run the command again (it resumes)`, or
`Couldn't reach GitHub or ployz.sh. Run the command again` from the install line.

The server couldn't download Ployz from GitHub or ployz.sh. Run the same command again; `ployz`
picks up the download where it stopped. If it keeps failing, check the server's outbound access
with `curl -I https://ployz.sh`. On a server with no IPv4, see
[IPv6-only servers](../servers/add-a-server.md#ipv6-only-servers).

## The install stops while preparing ZFS

The server can't set up managed volumes as it is. Find your message below. Either way, you can add
`--storage none` to the end of the command and run it again: the server shows **Docker only**; see
[Start without ZFS](../servers/add-a-server.md#start-without-zfs) for what that costs.

- `Managed volumes need Ubuntu LTS, Debian 12–13 or Amazon Linux 2023`, or
  `apt-get is required for ZFS storage preparation`: reinstall the server with one of those, from
  its provider's stock image.
- `Secure Boot is on, so this Server can't load the ZFS module`, or `Couldn't tell whether Secure
  Boot is on`: turn Secure Boot off in your provider's settings, or reinstall with Ubuntu.
- `Amazon Linux 2023 has no kernel-devel package for the running kernel`: update the kernel with
  `sudo dnf upgrade -y`, reboot, then run the command again.
- `Ubuntu has no packaged ZFS module for the running kernel`: switch to Ubuntu's stock kernel and
  reboot.
- `Couldn't build ZFS for kernel …: the OpenZFS checksum check failed`: run the command again. If
  it fails the same way, something between the server and GitHub, like a proxy, changes downloads.
- `Couldn't build ZFS for kernel …: … failed`: the output above it shows why that step failed.
- `OpenVZ does not allow this Machine to load the host ZFS kernel module`, or the same for
  unprivileged LXC: use a VM or bare metal.
- `The disk has … free, and managed volumes need …`: free disk space, give the server a bigger
  disk, or [put volumes on a spare disk](../servers/add-a-server.md#use-an-empty-spare-disk-for-volumes).
  Use 30 GB or more for room to grow.

## The install stops while checking Docker

You'll see `Docker on this server is too old`, with each problem Ployz found listed below it. Setup
checks before it installs or changes anything.

When Docker came from a package manager, run the `Fix:` line: `--replace-docker` fixes every
listed problem in one run, and asks first in a terminal. See
[Good to know](../servers/add-a-server.md#good-to-know) for what it replaces and what restarts.

To fix Docker yourself instead, run the command each problem names, such as the packages to remove
or `sudo systemctl start docker`, then run the command again. A few need more:

- `Docker's packages can't install beside …, left from an earlier Docker`: another package, such as
  `podman`, needs what's left. Run the command again with `--replace-docker`, or remove them first.
- `Docker isn't using the containerd image store`: after you turn it on and restart Docker, images
  you pulled before don't show, so pull them again.
- `Ployz can't change Docker's settings because /etc/docker/daemon.json isn't a JSON object`: fix
  the file.
- `Ployz turned on live-restore in /etc/docker/daemon.json, but Docker still reports it off after a
  reload.`: `sudo journalctl -u docker` says why, for example a `--live-restore` flag in Docker's
  systemd unit. Fix it, and check `docker info -f '{{.LiveRestoreEnabled}}'` prints `true`.

## Managed volumes are missing after a kernel update

After a Debian or Amazon Linux server reboots into a new kernel, its managed volumes are
unavailable and the services that use them don't start. Your volume data is still on the disk.

ZFS failed to build for the new kernel, for example because the kernel is newer than ZFS supports.
Either:

- rebuild ZFS for the running kernel, then reboot:

  ```sh
  sudo dkms autoinstall
  sudo reboot
  ```

  If it fails, install the running kernel's headers first, then try again:

  ```sh
  # Debian
  sudo apt-get install linux-headers-$(uname -r)
  # Amazon Linux
  sudo dnf install "kernel-devel-uname-r = $(uname -r)"
  ```

- or boot the previous kernel, which stays installed. Choose it in the boot menu from your
  provider's console.

## Cloud no longer takes this enrollment token

You'll see `Cloud no longer takes this enrollment token`, or, from an old install line or a
server's check-in, `Ployz Cloud no longer adds Servers from a Fleet Token.`

The token expired (a token works for 24 hours), was mistyped or already used, or your organization's
servers were forgotten, which voids every earlier token. Click **Add server** on the **Servers**
page, or run `ployz server add --command` where you're signed in, and run the new line.

## A server refused the command

You'll see `web-1 refused:` or `Server web-1 couldn't give this command access:` followed by the
server's reason, or `Server web-1, tried last, refused the connection.`

The server answered, but this computer's access doesn't cover the command, so nothing changed. The
CLI prints the server's next step under the reason, when it gives one.

- If the reason says the command needs Full access,
  [approve this computer as a device](../servers/devices-and-keys.md#approve-a-device).
- If it says only Cloud manages slots, make the change from the dashboard.
- Otherwise the server is running, so don't forget it. Its logs say why:
  `sudo journalctl -u ployz -n 200`.

## Removing a server says Ployz Cloud can't read an environment

You'll see `Ployz Cloud can't read shop/production from the Config Store` from `ployz server rm`,
**Remove server**, or a move of volumes off a server. The **Remove server** list shows that
environment's volumes as **Unreadable volume**.

Ployz Cloud holds settings for that environment it can't read back, as happens when a self-hosted
Cloud is rolled back below the release that wrote them. Ployz removes nothing rather than risk a
volume's only copy. If you rolled Ployz Cloud back, roll it forward (see
[Self-hosting](../self-hosting.md)) and try again. Otherwise, contact support.

## The server's name is invalid

You'll see `invalid Machine Name: a 1-63 character lowercase DNS label`, with the closest valid
name below it.

A name is one lowercase word of letters, digits and hyphens, up to 63 characters. Only a name you
pass with `--name` is refused: pass the suggested name and run the command again.

## The server is already initialised

You'll see `This Server is already initialised`, or
`Server web-2 already participates, but Cloud doesn't list it as joined`.

If the second message follows an add that just stopped partway, run the same command again in a
minute. Otherwise the server is in a cluster, or partway through joining or leaving one, as a server you
[removed](../servers/remove-a-server.md#remove-a-server) or
[forgot](../servers/remove-a-server.md#forget-a-server-that-is-gone) is when it kept running. The
token that add used now belongs to the server's old identity, so add it again with `--reset` and a
new token. Signed in, either:

- run `ployz server add --command --reset`, and run the line it prints on the server, or
- run `ployz server add root@203.0.113.10 --reset` to add it over SSH.

The reset removes every container Ployz runs on the server, so its apps go down, and it can delete
its mirrors. Don't use it while a mirror there may be the last copy of a volume.

When the server would start your organization's cluster again, as the first server after
[Forget servers you deleted](../servers/remove-a-server.md#forget-servers-you-deleted), SSH says
`This Server already used its First Key`. Use the line instead: run
`ployz server add --command --reset`, run its line at a terminal on the server, and type the code
it asks for.

## The first server is already in a Cluster

You'll see `This Server is already in a Cluster with other Servers, or something other than Ployz
Cloud manages it.`, `this Server is already in a Cluster this enrollment didn't found`, or
`a new founding claim requires an uninitialized Server`.

Your organization's first server starts a new cluster, so it can't be one already in a cluster. The
server stays where it is; don't run another token on it as it is.

Run `ployz server add --command` for a new token, and add a server that isn't in a cluster. If that
says `This Organization's Servers can't be reached`, reset the founding attempt as in
[My first server never finished joining](#my-first-server-never-finished-joining). This server can
keep running in its cluster: the reset only revokes Ployz Cloud's access to it.

To make this server your first instead, once the message says
`Ployz Cloud let go of this founding attempt` or you've reset it, run
`ployz server add --command --reset` and run its line on the server. Mind the reset's
[warning](#the-server-is-already-initialised): it takes the server out of its cluster.

## A server belongs to another Cluster

You'll see `Server web-2 belongs to another Cluster`, and the add stops before changing it.

[Remove it](../servers/remove-a-server.md#remove-a-server) from that cluster first, then run
`ployz server add --command` for a new token and run its line on the server. If you can't manage
that cluster, run `ployz server add --command --reset` and its line instead, minding the reset's
[warning](#the-server-is-already-initialised).

The other cluster may still list the server as down. When the add warns
`Server web-2 (ID) reset, but couldn't confirm that its old Cluster removed it`, it prints the
`ployz server forget` line for whoever manages that cluster. If the add stopped instead, your own
list may show it as down too: forget it by the ID that `ployz --json server ls` shows as
`machine.id`, since the server you add again can share its name.

## The server's Cluster is connected to another Organization

Adding your organization's first server stops with
`This Server's Cluster is already connected to another Organization in Ployz Cloud. Contact Ployz support to move it.`
If `ployz server add` was about to show a recovery code, the first line reads
`Recovery code not saved. Run ployz recovery rotate now to make one.` instead.

Ployz Cloud connects a cluster to the first organization that added it. Add a server that isn't in
that cluster, or manage it from the organization that added it. To move the cluster here, or if you
don't recognize the other organization, contact Ployz support, or whoever runs your self-hosted
Ployz Cloud.

## The server doesn't finish joining

You'll see `the joined Server did not become ready`, or `the first Server did not become ready` on
your first server.

- If the cause says `ployzd refused to start:`, go straight to step 3.
- If it says `The Server is running but still joining.`, the server started but can't reach your
  other servers. Start at step 2.
- Otherwise, start at step 1.

1. Run the same command again. A first start can take several minutes.
2. Make sure your servers reach each other on UDP 7575 and UDP 51820, in both directions, in the
   server's own firewall and in any firewall your provider runs in front of them. On a server that
   runs firewalld, see
   [A server that runs firewalld doesn't answer your other servers](#a-server-that-runs-firewalld-doesnt-answer-your-other-servers).
3. Read the error's `cause:` line, or the server's logs with `sudo journalctl -u ployz -n 200`. If
   they say `refusing to change the retained WireGuard interface` or
   `refusing to replace the existing Docker network`, see
   [Ployz stops over a leftover network](#ployz-stops-over-a-leftover-network). If they say
   `UDP port 51820 is in use`, see
   [Another program holds UDP port 51820](#another-program-holds-udp-port-51820).

## A new server joined, but Global catch-up can't read another server

You'll see:

```text
Joined Server web-3.
error: Server joined, but Global catch-up is incomplete; it remains a Cluster member.
  cause: Global catch-up cannot plan: no other Server answered (…); this ployz can't read web-1's answer, so update ployz on this host and redeploy
```

The server has joined and stays joined, but the web proxy didn't start on it. When the cause says
`this ployz can't read`, the `ployz` that ran the join, on your computer or on the new server, is
older than web-1. Otherwise it names the servers that didn't answer: check that your servers reach
each other on UDP 51820.

1. Update `ployz` where the join ran to the release your other servers run. For the new server,
   [upgrade Ployz on it](../servers/upgrade-servers.md#upgrade-every-server).
2. Redeploy, so the web proxy starts on it.

If the join says `web-3 won't run` a service, see the next section.

## Move a service off `deploy.mode: global`

A service deployed from a Compose file with `deploy.mode: global` by a much older Ployz runs on every
server. A new server doesn't get it (`web-3 won't run`), a drain stops before it moves anything, and
a deploy can't give it a replica count (`service mode cannot be changed`). If a drain stopped after
turning the server's services off, turn **Run services here** back on, or run
`ployz server set SERVER --accepts-services=true`.

To run it like your other services, remove it and add it back. It's down in between:

1. If its image keeps data in a volume, `ployz ps SERVICE` names each container and its server, and
   `docker inspect CONTAINER` on that server lists its volumes under `Mounts`.
2. Delete the service and deploy. Its volumes stay on each server.
3. Add it back with a replica count and a [volume](../services/volumes.md#add-a-volume) at that
   path, and deploy.
4. Copy the files from `/var/lib/docker/volumes/NAME/_data` on the old server to the server
   `ployz ps` shows for the new container, into it with `docker cp`, then remove the old volume with `docker volume rm NAME`.

## Another program holds UDP port 51820

You'll see `UDP port 51820 is in use by avahi-daemon (pid 812), so WireGuard can't listen` in
`sudo journalctl -u ployz -n 50`, or `by another program` when Ployz can't tell which, and Ployz
keeps restarting. It needs that port to reach your other servers.

See what holds it with `sudo ss -ulpn 'sport = :51820'`, then stop or restart that program.
avahi-daemon, for one, can take the port at random and lets it go when restarted. Ployz starts on
its next restart.

When `ss` lists the port with no program, another WireGuard interface, such as a `wg-quick`
tunnel, probably holds it. `sudo wg show all listen-port` names it. Move that tunnel to another
port, or take it down.

## Ployz stops over a leftover network

`sudo systemctl status ployz` shows the service failed with `status=78`, and its logs, or a
`ployz` command over SSH after `ployzd refused to start:`, say
`refusing to change the retained WireGuard interface` or
`refusing to replace the existing Docker network`. Adding the server can also stop with
`refusing to enroll over an earlier enrollment's network`.

A `ployz-wg` interface or `ployz` Docker network is left from an earlier install, often after
`/var/lib/ployz` was deleted, or from something else, and Ployz won't take it over. The message ends
with the commands that clear it. If something other than Ployz made the network, move its containers
through whatever deployed them first. Clear every leftover, since each start names only the first:

```sh
sudo systemctl stop ployz.socket ployz
sudo ip link delete ployz-wg
docker network inspect ployz --format '{{range .Containers}}{{.Name}} {{end}}'
docker rm -f MY-CONTAINER ...
docker network rm ployz
sudo systemctl reset-failed ployz.socket ployz
sudo systemctl start ployz
```

The containers on the network are the apps and web proxy the server ran before. Removing them stops
them, and their volume data stays on the disk.

If you deleted `/var/lib/ployz`, your server list shows the old identity as a second row with the
same name. [Forget it](../servers/remove-a-server.md#forget-a-server-that-is-gone) by the ID
`ployz --json server ls` shows, then redeploy. Keep nothing of your own in `/var/lib/ployz`:
`--reset` empties it.

## My first server never finished joining

You'll see `This Organization's Servers can't be reached` when you add another server, and
**Your first server didn’t finish joining** on the **Organization** page. The alert also shows
while your first server installs, so give it a few minutes first.

No other server can join until the first one finishes.

1. If the first server still exists, run its command on it again. If its token expired, run
   `ployz server add --command` for a new one; it picks up where the server left off.
2. If that server is gone, or you want to start over, make sure it's stopped or erased at your
   provider. On the **Organization** page, click **Reset founding attempt**, tick
   **I confirm the old Machine has been stopped or erased.** and click **Reset enrollment**. Tokens
   you made for other servers keep working.
3. Add a server again.

If the reset says `Use Forget Servers`, or your first server did join and you want to start over,
stop or erase your servers and [forget them](../servers/remove-a-server.md#forget-servers-you-deleted)
instead. That voids every token, so make new ones.

## Two servers show `conflict`

`ployz server ls` on either approving server shows two new servers as `conflict`. Neither takes new
services. Each may still say it's joining, or may have joined and then lost its private routes.

Two servers approved the same subnet while they couldn't reach each other. Before you choose which
new server to keep, check both for running services and volume data: losing a route doesn't stop a
database. If you can't account for both copies, leave the conflict in place.

Once the data is safe and the server you're retiring is stopped,
[forget it by the ID](../servers/remove-a-server.md#forget-a-server-that-is-gone) that
`ployz --json server ls` shows on an unaffected server. Keep your other servers reachable so the
one you keep recovers, and check the server list again before you deploy.

## Can't reach your servers right now

The **Servers** page shows **Can’t reach your servers right now**, with what your servers last
reported or nothing at all. The CLI says `Server web-1 isn't answering`, or
`Server web-1 isn't answering through Ployz Cloud`, and a deploy can't run until it answers.

Ployz Cloud can't reach your servers. A server that just joined or restarted answers within a
minute, so try again then.

1. Check at your provider that the servers are running.
2. On a server, run `sudo systemctl status ployz`. If Ployz is stopped, run
   `sudo systemctl start ployz`, and read its logs with `sudo journalctl -u ployz -n 200`.
3. If your servers' outgoing traffic is filtered, allow https to `relay.ployz.dev`, from Cloud too
   if you host it yourself. Adding your first server fails the same way with
   `Cloud can't reach this Server through the relay or directly`.
4. If you deleted the servers,
   [forget them](../servers/remove-a-server.md#forget-servers-you-deleted).

The page can show two other states:

- **Waiting for a server that holds your cluster’s key**: a server answers but doesn't hold your
  cluster's key yet. Keep it running, and don't forget it. Ployz Cloud uses it once a server that
  holds the key is back online. If none can come back, give it the key with your
  [recovery code](../servers/recovery-code.md#when-sealed-values-are-locked).
- **Server needs upgrade**: a server runs a Ployz too old to show live status. Your services keep
  running. Click **Upgrade servers**, or run the command the page shows.

## The CLI says to use a CLI from the server's release line

You'll see `This Server runs Ployz 0.5.0. Use a CLI from the same release line.`, or
`This Server does not serve this Ployz release line's Machine RPC. Use a CLI from the Server's release line.`

Your `ployz` and your servers are on different release lines, such as 0.4 and 0.5, which can't
talk to each other. With the first message, install the CLI of the version it names. With the
second, your servers run an older line: `ployz --version` on a server says which, so install that
release. Then run the command again. See [New release lines](../servers/upgrade-servers.md#new-release-lines).

```sh
curl -fsSL https://ployz.sh | sh -s -- 0.4.6
```

When a message says `Update ployz`, your CLI is older than your servers on the same line: run the
install line it prints.

## A server shows Offline

The server's page says **Can’t reach web-2**, and its containers read **Server offline**. Services
that run only there are down. The CLI says `! web-2 is down. If it's gone: ployz server forget web-2`
and exits 3, and `ployz ps` shows its services as `unknown (web-2 down)`.

Your other servers can't reach it: it's powered off or unreachable, or Ployz stopped on it.

1. Check at your provider that the server is running, then run `sudo systemctl status ployz` on
   it. Start Ployz with `sudo systemctl start ployz.socket ployz`, and it reads online again.
2. Make sure UDP 51820 is open between your servers.
3. If the server is gone for good, [forget it](../servers/remove-a-server.md#forget-a-server-that-is-gone)
   with **Forget server** on its page, then deploy again. See
   [When a server goes down](../services/scaling.md#when-a-server-goes-down) and, for volumes,
   [When its server goes down](../services/volumes.md#when-its-server-goes-down).

A server that answers in part reads differently, and never needs `server forget`:

- `! web-2: Docker isn't running on web-2`: start Docker there with `sudo systemctl start docker`.
- `web-2 is up, but its ployzd isn't answering`: start Ployz there with
  `sudo systemctl start ployz.socket ployz`.
- `web-2 did not answer`: it's up but didn't answer in time. Run the command again.

## A server shows Degraded

`ployz status` says `Storage stopped answering`, naming the call that hung, and `ployz server ls`
shows the server as `degraded (storage)`.

A storage call on the server didn't answer in time. Volumes on that server refuse changes until
storage answers again. Its running services keep serving, and upgrades still run.

1. Run `sudo zpool status` on the server. A suspended pool usually means its disk went away.
2. Once the disk is back, run `sudo zpool clear` on that pool. If the call is stuck in the kernel,
   only a reboot frees it.

## A server's address changed

`ployz server ls` shows an old public IP for a server, or a server came back from a stop with a new
address.

Ployz reads a server's addresses each time it starts there, and the other servers learn the new
one. If the lookup failed, the server keeps its old address and logs a warning: run
`sudo systemctl restart ployz` on it to try again. An address you set yourself with `--public-ip` or
`--wg-endpoint` never changes on its own: run `ployz server set` again to change it.

If every server's address changed at once, see
[Servers lost each other after their IPs changed](#servers-lost-each-other-after-their-ips-changed).

## Servers lost each other after their IPs changed

Every server got a new public IP at once, for example after your provider moved them. Each server
shows itself running and the others as not answering, in `ployz server ls` and in Ployz Cloud.

Tell the servers where one of them is now, with its name and new public IP. Run it from your
computer through Ployz Cloud, or on another server:

```sh
ployz server set web-2 --wg-endpoint 203.0.113.20
```

The other servers dial `web-2` there right away, and they find each other within seconds:

```text
web-1 now dials web-2 at 203.0.113.20:51820.
Updated Server web-2.
```

If the second line reads `! web-2 didn't answer, so its record may or may not have changed.`, run
the command again once both servers show up in `ployz server ls`. Repeat it for any other server
that still shows as not answering.

## Large packets to a server are dropped

You'll see `! Large packets to web-2 are dropped on its mesh path from the Server that answered, so
calls with large replies to web-2 fail.` in `ployz server ls`. `web-2` still answers small
requests, but its rows may read `Volume support unknown` or `did not answer`.

Something between your servers, often a provider's network or a VPN, drops UDP packets above 1280
bytes. Ployz works around smaller limits on its own (`ployz server show` lists the peer with
`, mtu 1310`), but not this one. A deploy keeps the old copy of a service when a proxy can't confirm
the new one over that path.

Ask your provider why UDP packets on port 51820 above that size are dropped between the two
servers, or move one of them. The warning goes away within 5 minutes of the path recovering. Then
run the deploy again.

## The server a command entered by can't reach another

A command through `web-1` fails or comes back partial with:

```text
web-1, the Server this command entered by, has had no WireGuard handshake with web-3 for 6m.
```

or `has never had a WireGuard handshake with web-3` for a server that just joined.
`ployz server ls` says it as a warning and still exits 0, so check its warnings.

The two servers can't reach each other over UDP 51820. A powered-off server gets the same line: if
`web-3` is meant to be off, power it on, or remove it for good with `ployz server forget web-3`.

1. Allow UDP 51820 between `web-1` and `web-3`, in both directions, in each server's own firewall
   and in any firewall your provider runs in front of them.
2. Until then, run the command through another server with `--connect`.
3. For a server that just joined, run `ployz deploy` once the two connect, so its services that run
   on every server start on it.

## Services on other servers stop answering after a firewall change

Services on other servers stop answering after a tool such as ufw-docker, `firewall-cmd --reload` or
a security agent changed the server's firewall.

Ployz keeps its iptables rules first in `INPUT` and Docker's `DOCKER-USER` chain, and puts back any
that are missing or out of place every 5 minutes, so traffic returns within 5 minutes with no
restart. `journalctl -u ployz` names each one it put back, as in
`restored firewall rules that were missing or no longer first: filter DOCKER-USER: -i ployz-wg -o ployz -j ACCEPT`.

When that line repeats at every check, something keeps rewriting the firewall. Find it and have it
add its rules below Ployz's. If the log says `failed to reapply firewall rules`, it gives
iptables' reason, and Ployz tries again 5 minutes later.

## A server that runs firewalld doesn't answer your other servers

A command or deploy says `! web-2 did not answer; its rows are missing.` with
`cause: Permission denied (os error 13)`, and a deploy leaves an old replica running on another
server. `systemctl is-active firewalld` on `web-2` says `active`.

firewalld refuses your other servers' calls, even though Ployz opens its ports in iptables. Find
the zone of the server's public interface, such as `eth0`:

```sh
sudo firewall-cmd --get-active-zones
```

Open Ployz's ports in that zone, shown here as `public`, and trust `ployz-wg`, the interface your
servers reach each other on:

```sh
sudo firewall-cmd --zone=public --permanent --add-port=51820/udp --add-port=7575/udp
sudo firewall-cmd --zone=trusted --permanent --add-interface=ployz-wg
sudo firewall-cmd --reload
```

`ployz-wg` only carries traffic from your own servers and their apps, and Ployz keeps its own ports
closed to everything else. If the reload clears Ployz's iptables rules, Ployz puts them back within
5 minutes.

## Ployz stops because Docker uses its nftables firewall

`journalctl -u ployz` says `Docker doesn't pass forwarded IPv4 through iptables' DOCKER-USER chain`,
and Ployz doesn't start its network.

Containers on other servers reach this server's through a rule in Docker's default iptables
firewall. The log line names the setting that turns it off, such as
`/etc/docker/daemon.json sets "firewall-backend": "nftables"` or
`dockerd runs with --iptables=false`. Remove it, then run:

```sh
sudo systemctl restart docker
sudo systemctl restart ployz
```

## Virtual machines on another bridge lose their network after you install Ployz

Ployz sends traffic between containers on one bridge through the firewall, and that setting covers
every bridge on the server. Traffic on another bridge, such as KVM's `br0` or LXC's `lxcbr0`, now
meets Docker's firewall, which drops forwarded traffic it doesn't know. Allow that bridge, as
Docker's own documentation does:

```sh
sudo iptables -I DOCKER-USER -i br0 -o br0 -j ACCEPT
```

Docker rebuilds its chains when it restarts, so run the same command from your firewall's startup
to keep it after a reboot.

## Apps see IPv6 visitors as 10.210.x.1, or services can't reach IPv6 addresses

Through a domain, your app's `X-Forwarded-For` shows your server's private gateway, such as
`10.210.0.1`, for visitors over IPv6, or services can't reach IPv6 addresses. The server's
container network has no IPv6, and `journalctl -u ployz` says why:

- `learn IPv6 from router advertisements`: the server takes its IPv6 route from router
  advertisements, which IPv6 forwarding would stop. Run the `sysctl -w` command the log names, add
  the same setting to a file in `/etc/sysctl.d/` so it survives a reboot, then run
  `sudo systemctl restart ployz`.
- `/etc/docker/daemon.json sets "ip6tables": false` or `dockerd runs with --ip6tables=false`: remove
  the setting where the line says, then restart Docker and Ployz as below. `"iptables": false` and
  `"firewall-backend": "nftables"` read the same way.
- `/etc/docker/daemon.json changed at …, after dockerd started at …`: restart Docker and Ployz;
  `systemctl reload docker` isn't enough:

  ```sh
  sudo systemctl restart docker
  sudo systemctl restart ployz
  ```

- `the IPv6 mesh fence failed`, or `the ployz network could not take IPv6`: the line gives the
  reason. Ployz tries again at its next start.

A port a service publishes on the server always shows IPv6 visitors as the gateway, and that
service has no IPv6 address. Give it a domain instead.

If services still can't reach IPv6 addresses, run `curl -6 https://example.com` on the server. If
it fails, the server has no IPv6 route out: ask your provider for IPv6.

## Services can't resolve each other's names

A service gets `NXDOMAIN` or a timeout for a name like `postgres.internal`, while
`ployz service ls` shows the target running.

1. Run `sudo systemctl status ployz-dns`. Its Status line says `serving generation` and a number
   while it works.
2. If it says `waiting for 10.210.0.1:53` (your server's private address), another program holds
   port 53 there, often `dnsmasq` from libvirt or a local DNS cache. Find it with
   `sudo ss -lntup 'sport = :53'`, then stop it or make it listen only on other addresses. Private
   DNS starts answering on its own once the port is free.
3. Otherwise, read its logs with `sudo journalctl -u ployz-dns -n 200`.
4. If the unit is missing, run `sudo systemctl restart ployz`, which recreates it.

## The bottom bar shows Add server instead of Deploy

Your organization has no server, so nothing can deploy.

[Add a server](../servers/add-a-server.md): click **Add server** and run its line, or run
`ployz server add --command`. Your projects, settings and staged changes are kept. Once it joins,
**Deploy** is back: press it, or run `ployz deploy`.

## The server's disk is filling up

See what uses the space in the server's **Disk** card in Ployz Cloud, or with:

```sh
ployz metrics --server web-1
```

Without Cloud, use `df -h /` and `sudo docker system df` on the server.

- **Images.** Ployz cleans up the images it builds. Images from a registry, like an old `postgres`
  version, stay until you remove them with `sudo docker image rm`.
- **Build cache.** Run `sudo ployz server build-cache-clear` on the server. It keeps your images and
  refuses while a build runs. `docker system df` counts it under Local Volumes.
- **System logs.** `sudo journalctl --vacuum-size=500M` trims the systemd journal now; set
  `SystemMaxUse=` in `/etc/systemd/journald.conf` to keep it smaller.
- **Plain Docker volumes** have no size limit and show in **Other**.
- **Volumes kept from removed containers.** A drain, a lower replica count or a deleted service
  keeps the volumes an image like `postgres` made for itself. `ployz server volumes web-1` lists
  them, and `ployz server volumes web-1 prune` deletes them after asking. See
  [Delete the volumes a server kept](../services/services.md#delete-the-volumes-a-server-kept).

Container logs don't fill the disk: Docker keeps up to three 10 MB files per container.

## A server is down because its disk is full

You'll see `web-2 is down. Its disk is full. Free space there and it comes back on its own.` from
`ployz status`, `ps` or `server show`, or `Server web-2 is down because its disk is full` from a
deploy. A server that can't answer at all, but last reported a nearly full disk, reads
`Its disk was nearly full when it last reported`.

Its apps keep running, but your other servers read it as down. Free space as in
[The server's disk is filling up](#the-servers-disk-is-filling-up). The server reads `up` again
within seconds, with nothing to restart. Don't forget it.

## A server's storage pool is full

A deploy that adds or grows a managed volume stops with
`Not enough disk space: about 12 GB more free space is needed`, or:

```text
Server web-1: The storage pool has room for 34.5 GB more of volume size limits, and this asks for 62 GB. Of its 429 GB, other volumes' limits take 272 GB and snapshots and other data take 91.8 GB.
```

Every managed volume counts at its full size limit, however little it holds, so a server that
`ployz server show` reports as mostly free can still be full. On the main disk, Ployz also keeps a
tenth of the disk, between 1 GiB and 20 GiB, free for the system. A spare disk added with
`--storage zfs:/dev/…` never grows on its own.

- **Lower size limits** of the new volumes, or of volumes that hold far less than their limit.
  `ployz volume ls` shows each volume's limit and use:

  ```sh
  ployz volume set data --size 50
  ```

- **Free disk space** on the main disk, as in
  [The server's disk is filling up](#the-servers-disk-is-filling-up), or give the server a bigger
  disk.
- **Grow a spare disk's pool.** Make the disk bigger at your provider, then on the server run
  `sudo zpool online -e ployz-device /dev/disk/by-id/…` with the disk that
  `sudo zpool status ployz-device` names. Or add a second disk with
  `sudo zpool add ployz-device /dev/disk/by-id/…`. Ployz reads the new size on the next deploy.

When a message says space is in the server's Trash, run `sudo ployz volume trash empty` on it.

## Related

- [Add a server](../servers/add-a-server.md)
- [Manage servers](../servers/manage-servers.md)
- [My app isn't reachable](app-not-reachable.md): error pages, ports, domains and certificates
