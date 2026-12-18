---
title: Add a server
description: What a server needs, the command to paste on it, and the ports to open.
---

Your apps run on your own servers. To add one, you paste a single command into it, and it joins
your other servers on a private network.

## What you need

- **A Linux server with systemd**, amd64 or arm64, from any provider: a Hetzner Cloud server, a
  DigitalOcean Droplet, a bare-metal box.
- **cgroup v2** to run builds. Every current distribution uses it. A server on cgroup v1 joins and
  runs apps, but its builds fail.
- **Ubuntu LTS, Debian 12–13 or Amazon Linux 2023 on a VM or bare metal** for managed volumes.
  Anything else works [without them](#start-without-zfs).
- **A main disk of 8 GB or more, and 30 GiB for room to grow.** Ployz keeps a tenth of the disk,
  between 1 GiB and 20 GiB, free for the system, and managed volumes use the rest. EC2's 8 GB
  default fits a volume of about 1 GiB beside your images.
- **Root**, or a user that can run `sudo`.
- **Outbound internet access** over IPv4 or IPv6, and a **public IP address** on at least one
  server so visitors can reach your apps. A server with only IPv6 runs Ployz, but some of your
  images and builds may need more; see [IPv6-only servers](#ipv6-only-servers).

You don't need Docker: Ployz installs it if it's missing. Debian 13's own `docker.io` is too old
for Ployz. Leave it off, or add `--replace-docker` and Ployz swaps it for Docker's own packages;
see [Already running Docker?](#good-to-know).

## Add one server that joins right away

From your own computer, signed in with `ployz login`:

```sh
ployz server add --command
```

It prints a line to paste on the server and an enrollment token beside it, then waits until the
server joins. Paste the line in a shell on the server, as root or as a user with `sudo`, and paste
the token when it asks. The prompt doesn't show what you paste, so the token never enters the
server's shell history or process list. It takes one line: a paste of more than one line is
refused and nothing is kept, so paste the token alone. The token works for 24 hours.

A script, such as cloud-init or `ssh host '...'`, has no terminal to answer the prompt. There,
`export PLOYZ_ENROLL_TOKEN=pmet_…` before the line: it keeps that variable through `sudo`. You can
also pipe the token to `sudo ployz server add --token-stdin` after the install part of the line.

The server takes its hostname as its name, lowercased, with anything else a name can't hold, such
as `_` or `.`, turned into `-`; `MY-SERVER` becomes `my-server`. The line prints the name it chose.
To choose another, run
`ployz server add --command --name web-1` and the printed line keeps the name. It keeps every other
flag that shapes the server too, such as `--storage`, `--label-add` or `--accepts-ingress`. When it
finishes, the server shows on the **Servers** page, ready for builds, services and web traffic. If
it doesn't show up, see [Troubleshooting servers](../troubleshooting/servers.md).

While the server joins, the line prints `Waiting for the Server's daemon to start…` if it
catches the Ployz daemon restarting after it enrolls, and `Catching up with your other Servers…`
while the server catches up, which usually takes under a minute. If it is still catching up after a minute, the line says so
and names UDP 51820, which your servers use to reach each other. The wait gives up after 5
minutes.

### Put the server in a region

A server joins the `default` region unless you name another one with `--region`:

```sh
ployz server add --command --region fsn
```

The printed line keeps `--region`. A region is made of letters, digits, hyphens, underscores and
dots, such as `fsn` or `eu_west.1`. Capitals are lowered, so `FSN` joins `fsn`. `--label-add
region=fsn` does the same. Give both with different regions and the command stops before anything
starts, saying to keep `--region`. The dashboard's line joins the `default` region; set the
region afterwards, as in [Set a server's region](manage-servers.md#set-a-servers-region).

Run the command again for a server that already joined and it keeps its region. One that joined
before regions stays without a label, which counts as `default`. Name a different region and the command stops and says which
region the server is in. To move a server, see
[Set a server's region](manage-servers.md#set-a-servers-region).

Ask the [Ployz agent](../account/agent-sidebar.md) to add a server in a region, such as Sydney, and
it gives you the `ployz server add` line with `--region` for you to run. It adds nothing itself.

Add more servers the same way, even at different providers. Each server after your cluster's
first waits for a device you approved to sign its join, and you're told the code to approve; see
[Approve a join](#approve-a-join). Nothing moves onto a new server until
you deploy; see [Scaling](../services/scaling.md#add-a-server).

### Approve a join

An existing server admits a new one only under an approval from one of your approved devices.
Until then it publishes nothing about the new server and doesn't share the cluster's key for
sealed values. When you add a server from an approved computer with `ployz server add`, the CLI
signs that approval with your device key. Meanwhile the **Servers** page lists the server as
**Joining**. If the CLI stops before it approves, the server moves under **Waiting for approval**
within a few minutes.

A server that joins with the line from `ployz server add --command` or the dashboard has no
approved device key, so its first join stops and waits for a person to approve it. The line
names the device or passkey the new server trusts to approve its join. The line from
`ployz server add --command` carries your computer's device as `--key pk1_…`. The dashboard's line
carries a code that names your passkey; see [The code on the dashboard's line](#the-code-on-the-dashboards-line).
The new server refuses an approval signed by any other key.

With the dashboard's line, approve the join from your browser. The line ends with
**Next: approve this Server**, the link to your **Servers** page and the join code, then waits.
The **Add server** dialog turns its step into **Approve** with the server's name and join code.
The **Servers** page lists the server under **Waiting for approval**, with its join code. It also shows under **Needs you** in the **Inbox**, the bell in the top bar, while you can approve it. Choose **Approve**, then
**Use passkey**. Approve a server only if you added it. Your passkey approves the join
for that one server, and Ployz Cloud only passes the approval on. The prompt offers only the
passkey the line carried. When that passkey belongs to someone else, the dashboard says so and
offers no button: ask them to approve it. The dashboard's line waits on the server and joins
once you approve.

With the line from `ployz server add --command`, approve from the computer whose device the line
carries. The join command on the server prints a 20-character code, and `ployz server joins`
lists it too, beside each server waiting for approval, its address, when its join expires and
the first key it trusts. On that computer, run:

```sh
ployz device approve --join CODE
```

The code carries 100 bits of the server's identity and key fingerprint. Check the name, subnet
and endpoints the CLI shows before it signs. It also lists the devices the server will trust, and
the passkeys, if your cluster has any, with what a passkey can do. Then run the same join command
on the server again, with its token and options. A new admission needs an approval less than 15 minutes old. If the reply
is lost, run the same command again to recover the stored capsule, even after the approval expires.

On a computer whose device isn't the one the line carries, the command stops before it signs and
names the key the server waits for:

```text
Server web-2 trusts only passkey tbpigkmhxf, not this computer's device vgu6xrfgwt. Approve it with that passkey: choose Approve on the Servers page in Ployz Cloud. Nothing was approved.
```

If a join was approved with another key anyway, the server refuses it and the join stays open
until the server joins. Approve it again with the key the server waits for, then run the join
command again.

A new server refuses to join without an approval. If the approval goes missing on the way, the
join stops and says the join approval carries no signature. Nothing changes on the server, so
you can run the join again.

The new server trusts the same devices, passkeys and CI or agent keys as the server that admits
it, and none that server removed. It takes that list from the admitting server, sealed under the
cluster's key, and not from the approval. A key someone removed while the join ran is removed on
the new server too.

When you run `ployz server add` over SSH, the CLI tells the new server which devices may sign its
approval: your own. A join from a
pasted line trusts the key that line carries. The new server refuses an approval signed by any
other key, and a join with neither stops:

```text
copy the install command again, or run sudo ployz key add LINE on this Server
```

When `ployz server add` or `ployz device approve --join` reaches your cluster through Ployz
Cloud, the CLI signs only for a cluster whose key you pinned with `ployz device pin`, or that
this computer started with `ployz server add ssh://…`, and otherwise stops before it signs
anything:

```text
Server web-2 would join a Cluster this computer hasn't pinned, and the join was relayed through Ployz Cloud, which can't vouch for it. Pin your Cluster's key from one of its Servers, then add the Server again. Nothing was approved.
```

Run `ployz device pin --connect ssh://USER@SERVER` against one of your servers, then add the
server again.

Each server checks new servers against its own devices before it accepts them as members or
WireGuard peers.

The admitting server doesn't publish the new server as a member until the new server proves it
opened its capsule. Opening the capsule gives the new server the cluster's key for sealed values,
and it answers with a confirmation only that key can produce. The join command sends the
confirmation back the same way as the join, and the admitting server checks it before it
publishes the new server. Until then, no server peers with it.

### Join through Ployz Cloud without an approved device

`ployz server add root@HOST` tells the new server which devices may approve its join: this
computer's device. From a computer with no device key it has nothing to tell it, so it stops
before the server joins:

```text
web-2 can't join from here: this computer has no device key, so nothing tells the new Server which devices may approve its join. Run the same command from an approved device. Nothing was enrolled.
```

The line the dashboard or `ployz server add --command` gives you runs on the server itself and
carries the key that may approve its join.

### The key on an install line

The key a line carries is public: it names a device or passkey, and holds no secret. The server
keeps it as its first key, in `/var/lib/ployz-first-key.json`. It trusts that key to found the
cluster, or to approve its join, once. After the server enrolls, the first key is used up, and
the server trusts only what the cluster does.

Check that the line you paste is the one you copied. Someone who changes the key on a line before
you run it can approve that server's join.

A server that already has a first key keeps it. Running a line with a different key asks you at
the server's terminal to type the new key's code. It never takes the new key from `--yes` or the
environment. With no terminal, as under cloud-init, it changes nothing and prints the command to
run at one:

```sh
sudo ployz key add pk1_…
```

The uninstaller uses up the first key too. To add a server you removed or reinstalled, run `sudo ployz key add` with the key from a
new install command at the server's terminal, then join it again.

A cluster always trusts a key from the start, so a server with no first key, or one it already
used, never founds one through Ployz Cloud:

```text
error: This Server has no First Key to trust, so a token alone can't make it found a Cluster. Ployz Cloud let go of this founding attempt. Nothing was founded.
next: run ployz server add --command, then run the line it prints at a terminal on the Server
```

`ployz server add USER@HOST`, signed in to Ployz Cloud, gives a server with no first key your
computer's device as its first key over SSH, so a cluster it founds trusts your computer. Run
`ployz server add --command` for a server you can't reach over SSH, and run the line it prints at
the server's terminal. With `--json`, `ployz key add` never asks, so it changes nothing there.

## Your first server's first key

A new cluster's first server trusts the key its install line carried, and nothing else. A line
from the dashboard carries your passkey, so the first server trusts your passkey to approve
joins, automatic deploy rules and Private Access. Ployz Cloud can't give it a device. Until you
approve one on the server itself, it refuses deploys and the other changes that
[need an approved device](manage-servers.md#what-needs-an-approved-device). Approve one over SSH on that server:

- **From your computer, over SSH.** Run
  `ployz device approve --this-device --connect ssh://root@HOST`, as in
  [Approve a device](manage-servers.md#approve-a-device).
- **With the code `ployz login` prints.** Run `ployz login` on your computer, then on the server run
  `sudo ployz login` and `sudo ployz device approve CODE`.

Servers you add later trust the same devices and passkeys as the server that admits them.

When `ployz server add USER@HOST` starts a new cluster through Ployz Cloud, it lists your passkeys
and asks whether the cluster trusts them too, defaulting to yes. Your device signs that approval
once the server trusts it, and every server you add later trusts the same passkeys. With
`--json`, or when nothing can answer, such as a coding agent or CI, it stops before enrolling
anything and lists each passkey with its code. Choose with one of these flags:

- `--trust-passkey CODE` trusts that passkey. Repeat it for more.
- `--no-passkeys` starts the cluster without them. Approve one later with
  `ployz device approve CODE`; see [Add a passkey](manage-servers.md#add-a-passkey).

`ployz key add pk1_…` acts on the server it runs on. It refuses `--connect`, and on a computer
that isn't a server it prints the `ployz device approve` command instead.

## Add a server from the dashboard

Before your first server, the **Servers** page shows the card **Add your first server**. While
you have no server, the bottom bar of an environment offers the same card under **Add server**;
you can skip it and build your project first. Once you have a server, click **Add server** on the
**Servers** page, which opens **Add a server**.

The card shows its install line as soon as it opens:

```sh
curl -fsSL https://ployz.sh | sh -s -- VERSION join abcd-efgh-ijkl-mnop-qrst-uvwx
```

Copy it, open a shell on the server as root or as a user with `sudo`, and paste it. Nothing asks
for a token. Not on Ubuntu, Debian or Amazon Linux, or can't run ZFS? See
[Start without ZFS](#start-without-zfs).

Under the line, **Works for one server, for 24 hours** says what the code adds, and the steps
below it follow the server as it goes: **Server connected**, **Installing Ployz**, **Starting your
cluster** (or **Joining your cluster**), then **Online**.

If a run fails, its step shows what went wrong and **Run the command again on the server.** When
the server's Docker is too old and Ployz can replace it, **Copy command to replace Docker** copies
the same line with `--replace-docker` added. `ployz server add --wait`, `ployz server ls` and the
agent's `server_show` show the same failure.

Each time the card opens it shows the line a server is still running, or one you copied that can
still add a server. Otherwise it makes a new code. A code you didn't copy and no server used stops
working then, so an old card left open can't add a server. A code you copied keeps working until
it expires or adds its servers.

To start the server from user data, choose **Use cloud-init**. It shows the same line as user
data:

```yaml
#cloud-config
runcmd:
  - curl -fsSL https://ployz.sh | sh -s -- VERSION join abcd-efgh-ijkl-mnop-qrst-uvwx
```

Tick **Turn on security updates and add 2 GB of swap** to set up the server before Ployz installs.
On Debian and Ubuntu it turns on automatic security updates. On any server with no swap and at
least 10 GiB free on its main disk, it adds a 2 GB `/swapfile` that stays after a reboot and sets
`vm.swappiness` to 10. A step that doesn't apply is skipped, and Ployz installs either way. Ployz
itself never changes these settings.

### Add many servers at once

Choose **Options** and set **Servers**, from 1 to 100. The card makes a new code that adds that
many servers within 24 hours, and says how many are left. Each server that runs the line takes one,
so you can put the same line in the user data of every server you start. Running the line again
on the same server doesn't take another.

The server joins the `default` region. To put it in another, see
[Set a server's region](manage-servers.md#set-a-servers-region), or add the server with
`ployz server add --command --region NAME` instead.

### Your first server

Your first server starts your cluster as soon as its line runs, and the card shows **Online** when
it's in.

### Every server after the first

A later server waits for your approval to join.

1. Run the line on the server. It prints a link to your **Servers** page and a join code, and waits.
2. Choose **Approve** in the dialog, or on the **Servers** page under **Waiting for approval**.
   See [Approve a join](#approve-a-join).

The server then joins and trusts the same devices and passkeys as your other servers. A code for
many servers needs one approval per server.

### The code on the dashboard's line

The code is 24 characters: a short token from Ployz Cloud, then the first 80 bits of your passkey's
fingerprint. The server fetches your passkey's key from Ployz Cloud and refuses it unless it
matches that fingerprint, so Ployz Cloud can't swap in a key of its own. The token works only
for the servers the code was made for, and Ployz Cloud stops taking codes for your organization
for an hour after 20 wrong ones.

The line that runs the code is `ployz server add --code CODE`, which the installer runs after it
installs Ployz.

### The key on the dashboard's line

Ployz Cloud asks for your passkey when you sign up, before any organization opens, so the line
for your first server always carries it, and your first server trusts that passkey.

For a later server, the line carries your passkey once every server trusts it. The server takes
only that passkey's approval, so `ployz device approve --join` doesn't work for it.

When your servers trust no passkey of yours, the dashboard shows no install line. It names the
people whose passkey your servers trust, who can add the server instead, and the command that
makes a server trust yours:

```sh
sudo ployz key add pk1_…
```

Run it on each server; members of its `ployz` group can leave out `sudo`. It changes only the
server you run it on.

Only an owner or admin, or [Ployz support](../account/organizations.md#let-ployz-support-in), can
get an install command. For a member, **Add server** and the card say so instead.

### Choose a name and Cloudflare Tunnel first

Before your first server, the install line on the onboarding card and on **Add your first
server** shows how visitors reach your apps under **Options**.
Ployz remembers it, and your first server starts with it.

- **Cluster name** is the name your services' private addresses end in, like
  `.acme.ployz.internal`. It starts as your organization's slug. Change it here, or later in
  **Servers → Private networking**.
- **Public ports** opens ports 80 and 443 on your servers, and your apps get addresses under your
  organization's free domain. A new organization starts with it.
- **Cloudflare Tunnel** serves your apps through your own Cloudflare zone, so your servers never
  open ports 80 and 443. It opens the **Cloudflare Tunnel** dialog: paste a Cloudflare API token
  with **Zone Read**, **DNS Edit** and **Cloudflare Tunnel Edit**, click **Find zones**, pick the
  zone, like `example.com`, and click **Use Cloudflare Tunnel**. Ployz checks the token can set up
  the tunnel and that `*.example.com` is free, and creates nothing yet.

The token stays in this tab and Ployz never stores it. If you reload or come back later, the
choice says **Paste your token again before your first server**, and the card shows no line
until you paste it again or pick **Public ports**.

With Cloudflare ready, the install line starts your first server with ports 80 and 443 closed.
Keep the tab open while it joins: the tab holds your token, and Ployz never stores it. Once the
server joins, Ployz creates a tunnel named `ployz-<your organization>` and one `*.example.com`
record, opens the tunnel on the server, drops the token, and the Servers page says **Cloudflare
Tunnel is set up on example.com**. With no open ports to keep your apps answering meanwhile,
Ployz then switches your web traffic to the tunnel by itself, and a deployment that is already
running when it looks moves with it. Your apps get addresses like `web-production.example.com`. If that
switch stops, **Servers → Public networking** says why, and **Retry** finishes it.

If setup stops, the Servers page says why. **Try again** runs it with the same token. **Use
public ports instead** opens ports 80 and 443. A setup that fails once it has reached your server
opens the ports instead, so your apps answer, and says so. If you closed the tab before the server joined, the
Servers page says your apps aren't reachable yet: paste the token again to finish, or open the
ports. A server whose `ployz` predates this can't start closed, and adding it says to update
`ployz` or get an install command without Cloudflare Tunnel.

A Cluster remembers the doors you chose: `ployz server add --ingress-closed` and `ployz ingress use`
record them on the Cluster. A server joins with them whichever way you add it, and a server that
restarts doesn't start a tunnel connector the Cluster left closed. A server whose `ployz` is too old to follow
them can't join a Cluster that is closed or uses the tunnel, with or without the ports. Adding it says
to update `ployz` on it and run the join command again. A Cluster that never recorded its doors works
as it did: new servers copy the doors the servers already run. So does one whose entry server runs an
older `ployz`, when no server of the Cluster can record doors. When one can, `ployz ingress use` run
through the older server records the doors on that one and goes on.

Once a server has joined, the card is gone. Rename the Cluster in **Servers → Private networking**,
and switch between public ports and Cloudflare Tunnel in **Servers → Public networking**; see
[Cloudflare Tunnel](../services/cloudflare-tunnel.md).

## Use an empty spare disk for volumes

To put managed volumes on a spare disk, name it when you add the server:

```sh
sudo ployz server add --storage zfs:/dev/disk/by-id/virtio-data
```

A by-id path stays stable when the kernel renames disks after a reboot. You can also
name a kernel path such as `zfs:/dev/vdb`. The disk must
be an empty whole disk. Ployz refuses a disk with a filesystem, a partition table,
partitions, or mounts. It creates the `ployz-device` pool on the selected disk.
Retrying installation on the same disk also imports an exported pool before checking
whether the disk is empty. After a reboot, a volume lookup, mount, or storage request
imports that pool again. Ployz records device ownership before serving volumes,
including when the operating system already imported the pool. If the device is
unavailable, storage operations fail instead of creating a replacement pool on the
main disk.

With `--storage zfs` and no device, Ployz prepares ZFS and creates a file-backed pool
on the main disk when you deploy the first managed volume. A failed named-device
attempt that creates no pool leaves this option available. Existing file-backed
storage takes priority over pools found on attached disks. If a previously owned
device pool is missing, preparation refuses instead of forgetting it. For installer-only use,
`ployzd install --storage zfs:/dev/vdb` accepts the same device form.

## Start without ZFS

The command sets up managed volumes with ZFS, so every [volume](../services/volumes.md) gets a
storage limit. ZFS needs:

- Ubuntu LTS with its stock kernel, Debian 12 or 13, or Amazon Linux 2023.
- Secure Boot off, on Debian and Amazon Linux.
- A VM or bare metal, not an OpenVZ or unprivileged LXC container.
- Free space on the main disk for your volumes.

On Ubuntu, ZFS comes ready-made. On Debian and Amazon Linux, the server builds it, so the command
takes longer: 15–20 minutes on a 2-vCPU Amazon Linux Server, a few minutes on Debian. The build
tools stay installed, so ZFS can be rebuilt when the kernel updates.

If your server can't run ZFS, add `--storage none` to the end of the install line, or run
`ployz server add --command --storage none` and the line it prints keeps it.

The server then shows **Docker only**. If none of your servers has managed volumes, every new volume,
a database's included, fails to deploy until you open it and tick **Use a plain Docker volume
(not recommended)** under **Advanced**; see
[When your servers show Docker only](../services/volumes.md#when-your-servers-show-docker-only).

## Open the firewall

Ployz opens the ports it needs on the server itself. If your provider runs a firewall in front of
it, like a Hetzner Cloud Firewall, a DigitalOcean Cloud Firewall or an AWS security group, allow
these there:

| Port | From | Needed for |
| --- | --- | --- |
| TCP 80, TCP and UDP 443 | Anywhere | Your apps over https, and their certificates, on servers that take web traffic. Not needed behind a [Cloudflare Tunnel](../services/cloudflare-tunnel.md) |
| UDP 51820 | Your other servers | Services on different servers reaching each other |

On a server that runs firewalld (`systemctl is-active firewalld` says `active`), also open UDP
51820 and trust `ployz-wg` in firewalld, as
[A server that runs firewalld doesn't answer your other servers](../troubleshooting/servers.md#a-server-that-runs-firewalld-doesnt-answer-your-other-servers)
shows.

If you filter traffic inside `ployz-wg`, allow IPv4 echo requests and replies between the
servers' private gateways. Ployz uses these to check the path your services take. Blocking
them can keep a server out of private DNS and stall a rolling deploy even when you can
still manage the server. You don't need to allow public pings.

## IPv6-only servers

A server whose only route out is IPv6 sets up and runs Ployz like any other. The install line
downloads `ployz` through ployz.sh when it can't reach github.com, which has no IPv6 address.
Ployz's own images on ghcr.io, which has no IPv6 address either, come through ployz.sh too, but
only on a server with no IPv4 route. Servers join each other and Ployz Cloud over IPv6.
Amazon Linux is the exception: Ployz builds ZFS there from a download on github.com, so
give it a route to IPv4 while it sets up, or [start without ZFS](#start-without-zfs).

Your own services need more when what they use has only IPv4 addresses:

- **Your images on ghcr.io**, or on any registry with no IPv6 address, don't pull. A deploy says
  `network is unreachable`. Push the image to a registry with an IPv6 address, such as Docker Hub.
- **Builds from GitHub repositories** and builds without a Dockerfile need github.com and ghcr.io,
  so they fail. Build on a server with IPv4, or from a Dockerfile whose base images come from
  Docker Hub.
- **Visitors with only IPv4** can't reach an app on a server with no IPv4 address.

To reach IPv4 from the server, do one of these:

- **Give the server an IPv4 address.** Most providers sell one as an add-on, such as a Hetzner
  Primary IPv4. The server is then dual-stack and works like any other.
- **Use NAT64 and DNS64.** DNS64 answers an IPv6 address for names that only have IPv4 ones, and
  NAT64 carries that traffic to IPv4. You need both, and they must agree on the prefix: a DNS64
  resolver alone, such as a public one, gives addresses nothing answers unless a NAT64 gateway
  serves its prefix. Use your provider's NAT64 and DNS64, or a public service that runs both.
  The server advertises only its own IPv6 addresses, never the gateway's IPv4 one, and your
  services resolve names through Ployz as on any other server. A container you start yourself
  with `docker run` on Docker's default network has only IPv4, so it reaches neither its
  resolvers nor anything else. Run it with `--network host`, or on a Docker network with IPv6
  turned on.

With NAT64 and DNS64, your services reach the internet over IPv6. A container's IPv6 address is
private, so it lists a name's IPv4 addresses first, and the server can't reach those. Your app's
client must try each address, as curl and Python do. One that tries only the first, such as
BusyBox `wget`, fails.
A service that publishes a port on the server has only IPv4, so it can't reach the internet at
all. Give it a domain instead.

## Good to know


- **Operating system updates stay with you.** Ployz doesn't install them.
- **Already running Docker?** Ployz keeps it and its settings, if it's Docker 29.2 or newer
  with buildx 0.18 or newer and the containerd image store turned on. Otherwise setup checks
  first, before it installs or changes anything, and lists every problem at once; see
  [The install stops while checking Docker](../troubleshooting/servers.md#the-install-stops-while-checking-docker).
  When Docker came from your distribution's or Docker's packages, `--replace-docker` fixes all
  of them in one run: it removes the old packages and installs Docker's own, or for a smaller
  problem only swaps Buildx or turns on the image store. It says first how many containers
  restart and what gets hidden, and asks in a terminal. Running containers stop when Docker
  restarts. Images and containers made before the image store was on stay on disk but are
  hidden while it's on. Volumes stay. Add it to any form of `ployz server add`, or to the end of
  the line Ployz Cloud gives you. A Docker from a snap, or one no package manager installed,
  isn't replaced.
  When you removed your distribution's Docker yourself, Ployz removes what it left behind, such
  as Debian's `docker-cli` and `docker-buildx`, before installing Docker.
  Ployz turns on Docker's live-restore, adding `"live-restore": true` to
  `/etc/docker/daemon.json` beside your other settings and reloading Docker, so containers keep
  running when Docker restarts or crashes. The reload doesn't stop running containers.
  Keep Docker's default iptables firewall: Ployz connects containers across servers with a rule
  in Docker's `DOCKER-USER` chain.
  Docker's default never rotates container logs, so they can fill the disk; see
  [The server's disk is filling up](../troubleshooting/servers.md#the-servers-disk-is-filling-up).
- **Which Caddy runs?** The one the server's Ployz release ships with. Upgrading Ployz on the
  server moves its web server to the new release's Caddy.
- **A server that never joined doesn't hold up the next one.** If a token was used but its server
  never joined, `ployz server ls` lists it as unknown with no version and warns that it hasn't
  joined and may still be joining. `ployz status` shows the same. Both name
  `ployz server forget <its ID>`. A join keeps going on the server after
  `ployz server add` stops waiting, so run it only once that server is deleted or won't join,
  from wherever you're signed in to the Organization. A Cloud add that fails before the server
  takes the join, for example over a policy that differs from the server's, prints that command
  after `undo:`. The next `ployz server add` doesn't wait on it: it warns `Server web-3 may still
  be joining` and points you to `ployz server ls`. A server whose add is still running looks the
  same, so check first: if it's still down with no version after a few minutes, take it out with
  the `ployz server forget <its ID>` the warning names. With `--json`, the result
  lists each such server under `unarrived`, with its `id`, `name` and that command as `next`; run
  it only on the same condition. You get the warning, the command and the list even when the add
  then fails for another reason, such as a down server.
- **Cloud refuses an enrollment with HTTP 409.** The CLI shows Cloud's reason and next step,
  such as "This Server needs your approval to join…" with the `ployz device approve --join`
  command to run, or contacting support to move a Cluster connected to another Organization.
  It does not add advice to repeat the same command. `--json` reports `conflict`, with a
  stable word for the reason in `details.reason`, such as `approval_required`,
  `attempt_replaced` or `forgotten`. An older Ployz Cloud sends no reason, and some of its
  refusals read only `enrollment rejected`.
- **Downloads survive a slow link.** Ployz retries each download and switches to ployz.sh when
  GitHub is slow or unreachable. A rerun keeps what already downloaded and skips the download
  when the server already has this release.
- **A failed add can be retried with other options.** If `ployz server add` fails after Cloud took
  the server, for example while downloading or installing the daemon, run it again on the same
  host, with the same token while it lasts or a new one. It may change options such as
  `--storage`. The retry finishes the same server and keeps its address. After
  `ployz server forget`, the retry is refused and says how to add it with `--reset` and a new
  token; a server forgotten before it finished joining needs a fresh install first. Once the server has joined, a retry must match it; to add the host again
  with other options, run `ployz-uninstall` on it, remove the old server, and add it again.
- **Client IPs stay out of Ployz's web server logs, not your app's.** Caddy passes the client IP to
  your app in `X-Forwarded-For`, over IPv4 and IPv6. If your app logs requests, its logs, and Cloud's copy of
  them, can hold client IPs and user agents. Those logs are yours to manage.

Next: [manage your servers](manage-servers.md).
