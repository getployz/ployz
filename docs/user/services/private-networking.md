---
title: Private networking
description: How services reach each other by name, and how you reach them from your laptop.
---

Services in the same environment reach each other at `NAME.internal`, on any port, over a
private network that spans all your servers. Nothing is reachable from the internet unless you
give it a [domain](domains.md).

## How it works

Your servers are joined into one private network, like a small cloud of your
own. Every pair of servers is linked by an encrypted WireGuard tunnel, over their private LAN
when they share one and over the internet when they don't. Every container gets a private
address on that network.

On a server with IPv6, the server's web server also gets a private IPv6 address, so IPv6 visitors
to your domains reach your app with their own address in `X-Forwarded-For`. Your services get one
too, so they can reach the internet over IPv6. Your app doesn't need to listen on IPv6 for this.

A service that publishes a port on the server is the exception. It stays IPv4-only, so the port
reaches an app that listens only on IPv4. The port still answers IPv6 visitors, but your app sees
them as the server's private gateway, such as `10.210.0.1`, and the service can't reach IPv6
addresses.

A service that was running before the server's upgrade to 0.3.6 gets its IPv6 address the next
time Ployz replaces its container, such as at a deploy that changes its image or a variable. The
upgrade itself restarts nothing.

```mermaid
flowchart LR
  subgraph s1["Server 1"]
    web["web"]
    dns1["Private DNS"]
  end
  subgraph s2["Server 2"]
    postgres["postgres"]
    dns2["Private DNS"]
  end
  web -- "1. where is postgres.internal?" --> dns1
  dns1 -- "2. 10.210.2.5" --> web
  web == "3. WireGuard tunnel" ==> postgres
```

When `web` connects to `postgres.internal`, a DNS server on web's own server answers with the
private addresses of postgres's ready replicas, wherever they run. The connection then goes
straight to postgres, through the tunnel if it's on another server. With several replicas, each
answer lists them in a different order, so connections spread across them.

Every server keeps its own copy of where each service runs and answers from it. Private
traffic never passes through Ployz Cloud, so your services keep reaching each other while Ployz
Cloud is down, and the rest keep working when one server goes offline.

Private DNS and the web server keep the last routes they loaded while the Ployz daemon is
stopped. They receive changes again when the daemon starts. If private DNS itself restarts,
it remembers the last answers it served on that boot. After a server reboot, a lookup for
a private name returns `SERVFAIL` until the server has loaded where your services run.

A server can still answer management commands when its private network can't carry service
traffic. Each server checks the private path separately. If a check fails or the server can't
run it, private DNS and the web server prefer replicas that the server can still reach.
If it can't confirm any path to that service, it keeps the last routes it could verify.
Replicas rejoin automatically when the path works again.

A connection can time out before the next check or if your app cached an old address.
If a lookup returns several addresses, try another one when the connection fails to open.

Two cases still interrupt it briefly. The first upgrade from 0.2.3 or earlier pauses private DNS
and the server's place in the cluster on each server, while they move out of Ployz into
their own processes. When an upgrade replaces private DNS itself, lookups over UDP
carry on, but a connection a service holds open to it over TCP can close, and the service has to
reconnect.

The private network also stays connected while Ployz stops, restarts or upgrades on a server.
Your running services keep reaching services on the other servers. The first upgrade to 0.3.1
is the exception. Ployz fixes each container's private address, and on a server with IPv6 it also
adds IPv6 to the container network, so containers drop off the network for up to about two
seconds. They keep running and keep their addresses, but connections open to them at that moment
can close.

A container keeps its private address when Docker or the server restarts, so traffic for one
service never reaches another that came back at its address. A new container takes an address
no other container has used recently. This holds for the IPv4 address that `NAME.internal`
answers with. A container's IPv6 address can change when Docker or the server restarts, so don't
connect to one by it.

### Firewall

Every container on the private network reaches every other one, on its own server and across
servers. A port a service publishes on the server answers anyone who reaches the server,
including containers on other servers, so don't publish a database's port.

This needs Docker's default iptables firewall. With `"firewall-backend": "nftables"` or
`--iptables=false`, Ployz doesn't start its network; see
[Ployz stops because Docker uses its nftables firewall](../troubleshooting/servers.md#ployz-stops-because-docker-uses-its-nftables-firewall).

Run the same Ployz release on every server in a cluster. A server still on an older release can
drop traffic from containers on newer servers until you upgrade it.
On the 0.4 release line only, after upgrading from 0.4.0-beta.5 or earlier, run the
[one-time cleanup](../servers/manage-servers.md#upgrading-a-server-from-040-beta5-or-earlier)
on each server.

## Connect to another service

Reference the other service's address in a variable. Every service has a
`PLOYZ_PRIVATE_DOMAIN` variable that holds its `NAME.internal` address, and a `PORT`:

```sh
DATABASE_URL=${{ postgres.DATABASE_URL }}
WEB_URL=http://${{ web.PLOYZ_PRIVATE_DOMAIN }}:${{ web.PORT }}
```

A reference tells Ployz the two services are linked: `worker` starts after `web` on every
deploy, and in a [copy](../environments/environments.md) it reaches the copy's own `web`. The
canvas draws the link as an arrow from `worker` to `web`. Hover or click it to
see which of `web`'s variables `worker` reads. A typed `web.internal` reaches the same place, but
Ployz can't see the link. The databases Ployz creates connect this way. See
[Variables](variables.md).

- Use `http://`, not `https://`. Traffic between your servers is already encrypted.
- Any port works. You don't declare ports for private traffic.
- `localhost` is the service's own container, never another service.

A service's private name is in its **Settings → Networking**, in the **Private address** row.
**Servers → Private networking** lists every deployed service's short name and full address, with
a copy button beside each.
If a connection fails, see
[One service can't reach another](../troubleshooting/app-not-reachable.md#one-service-cant-reach-another).

![Settings → Networking: the service's private name in the Private address row](../images/service-settings-networking.png)

## Change a service's private name

The private name starts as the service's name, and renaming the service keeps it.

1. In **Settings → Networking**, type the new name in **Private address** and press Enter. Clear
   it to go back to the service's name.
2. Click **Deploy**.

References follow the new name. Services that typed the old one stop reaching it, so update
them in the same deploy.

## Name your cluster

A cluster's name gives every service a second private name that says which cluster it lives
in, `NAME.NAMESPACE.CLUSTER.ployz.internal`, such as `postgres.shop-production.acme.ployz.internal`.
The namespace is the project and environment, joined by a hyphen. It answers the same addresses as
`postgres.internal`, so the long name still works when a lookup reaches the cluster from outside it.

A cluster you add through Ployz Cloud is named after your organization's slug, cut to 63
characters. To rename it, owners and admins open **Servers → Private networking**, click **Edit**
beside the cluster's **Name**, click **Save**, and confirm. A spinner shows while your servers take
the new name. If none is online, it applies when one is back. `ployz cluster name acme` shows the addresses your servers answer now and asks
[yes or no](../account/organizations.md#destructive-actions-ask-first) first, since every
service's long address changes. An agent can't rename the cluster.

Without Ployz Cloud, name the cluster when you add its first server with `--cluster-name`. Rename
it at any time, with no approval, with:

```sh
ployz cluster name acme
```

`ployz cluster name` alone prints the current name. A name is up to 63 lowercase letters, digits
and hyphens, and starts and ends with a letter or digit. Renaming takes up to 30 seconds to reach
each server, and then the old name stops resolving. Until a cluster has a name, the long names
don't resolve.

## Connect from your laptop

Domains carry http and https only, so to reach a service like a database from your own
computer, forward a port with the CLI, as in
[Connect from your laptop](databases.md#connect-from-your-laptop). The [CLI](../cli/overview.md)
page shows how to point it at your project and environment.

### Reach the private network from Tailscale

Every server can join your tailnet as a subnet router. Any device on the tailnet then reaches
your services at their private addresses, on any port and protocol.

1. In the Tailscale admin console, open **Settings → Keys** and create a reusable auth key
   tagged `tag:ployz`.
2. In Ployz Cloud, open **Servers → Private networking**, click **Connect** under **Tailscale**
   and paste the key. Or run `ployz private-access on` and paste the key, or pipe it:

   ```sh
   ployz private-access on --auth-key-stdin < auth-key.txt
   ```

   The key is sealed to your cluster before it leaves your browser or device, and it's never
   printed. Sealing in the browser trusts the dashboard: a compromised Ployz Cloud could change
   the page or the key it seals to, and read your auth key. `ployz private-access on` doesn't
   trust Ployz Cloud for the key. It seals only to your cluster's key as
   [pinned on your computer](../servers/manage-servers.md#pin-your-clusters-key), so run
   `ployz device pin` once.
3. In the admin console, open **Machines**, then **ployz-router**, then **Edit route settings**,
   and approve the route. Do this once per server, unless your tailnet auto-approves the tag.
   A server keeps its router's identity across restarts and reboots, so the route stays
   approved and the key isn't needed again.
4. On a Linux device, run `tailscale up --accept-routes`. Other systems accept the route on
   their own.

**Private networking** lists each server's router. **Approve routes** links to the Tailscale admin
console, and the Linux command is there to copy. If Tailscale refuses the key, try another key,
or turn Private Access off, in **Private networking**.

`ployz cluster private-access off` turns Private Access off once you say
[yes](../account/organizations.md#destructive-actions-ask-first), and agents can ask for it too. Neither can turn it on, since that takes the auth key: use **Private networking** or
`ployz private-access on`. `ployz cluster show`, which agents can run too, says whether Private
Access is on and lists each server's router.

`ployz private-access` shows which servers run a router, meaning one whose node joined your
tailnet. A router Tailscale refused the key for isn't one, though its container keeps
restarting. A router placed before this check existed counts while its container runs, until
you run `on` again. A server added later runs one too,
and joins with the key, so keep the key reusable. If Tailscale refuses the key,
`ployz private-access on` names the server. Run it again with a new key. **Private networking**
marks that server **Key refused** and offers **Try another key**. A router that stopped
shows as **Stopped** until you try another key or turn Private Access off. A server that
didn't answer shows **No router**, and the card reads **Partly connected**. Click **Connect**
once it's back; the routers already running stay on. A server whose router
already joined keeps its identity when you run `on` again with another key; to join another
tailnet, turn Private Access off first.

A server runs a router only for a key your passkey or an approved device approved, so
**Connect** asks for your passkey. If Ployz Cloud doesn't answer, **Try again** sends the same
key without asking again. `ployz private-access on` from a device that isn't approved is
refused. Turning Private Access off needs no approval.

If the router a device uses stops, the device moves to another in about 16 seconds. It stays
there when the first one returns. Services see the router's private address as the client.
`ping` from a tailnet device to a service's private address gets no answer once the router
has been recreated. Check a service with
a TCP connection to its port instead.

Ployz doesn't set up Tailscale DNS, so use a service's private address.

To remove the routers and the key, click **Turn off** in **Private networking**, or run
`ployz private-access off`. Each server forgets its
router's identity too, so a later `on` registers new routers whose routes need approving
again. Remove the old routers from the Tailscale admin console. If a server couldn't remove
its router, the command names it and exits with a failure; that server starts no router again,
and running `off` again finishes the removal.

## Good to know

- **Names stay inside one environment.** In staging, `postgres.internal` is staging's
  `postgres`. A [pre-deploy command](../deploy/zero-downtime.md), such as a migration, reaches
  `postgres.internal` the same way. A container that has just started may wait up to 3 seconds
  for its first answer while its server learns which environment it belongs to.
- **A name finds only ready replicas.** A replica is ready once it runs, or once it passes its
  [healthcheck](settings.md#healthcheck) if it has one. One that passed stays even if its check
  fails later, and its service card shows an amber **⚠**. While no replica is ready, the name
  doesn't resolve. Check that service's **Logs**.
- **In the private 0.5 preview, every service needs a signature from its first deploy.**
  Private DNS lists only replicas from an approved deployment. Use a
  [passkey](../deploy/deployments.md#deploy-from-the-dashboard), an
  [approved device](../deploy/deployments.md#deploy-from-an-approved-device) or an
  [approved deploy rule](../deploy/github.md#approve-a-rule-for-deploys-on-push).
  Connecting over SSH or running the CLI on the server doesn't sign a deployment.
- **On 0.4, a name that ran signed stays signed.** Once a service runs from a deploy an
  [approved device](../deploy/deployments.md#deploy-from-an-approved-device) or your
  [passkey](../deploy/deployments.md#deploy-from-the-dashboard) signed, or from an
  automatic deploy rule, its name answers only with replicas deployed that way, even after
  you delete the service. A container started any other way under that name gets no answers,
  and your servers refuse to create one. Deploy it with your passkey or `ployz deploy`.
- **On 0.4, a deploy without an approved device doesn't protect a name.** A deploy
  with `--connect ssh://` or on the server itself that no approved device signs counts like any
  other unsigned container: its name doesn't stay signed, and once the name has run signed, your
  servers refuse it. Deploy with your passkey or from an
  [approved device](../servers/manage-servers.md#what-needs-an-approved-device) to protect the
  name.
- **After upgrading within 0.4 from beta.2 or earlier, deploy each environment once.** Upgrade every
  server first, then deploy with your passkey or `ployz deploy`. Until then, names from before
  the upgrade aren't kept signed. The deploy restarts each service once, including ones that
  hold a volume.
- **Names are scoped to an environment; addresses aren't.** Projects and environments on
  your servers share one private network. A container that knows another environment's
  private address can connect to it. Give databases a password (the ones Ployz creates have
  one). Run anything that must be walled off in its own organization, on its own servers.
- **Servers must reach each other on UDP port 51820.** Without it, services on different
  servers can't reach each other.
- **`ping` and raw sockets don't work inside a service,** even as root, and there's no setting
  to turn them back on. Healthchecks too: `ping -c1 db` never passes. To check that another
  service answers, connect to its port, for example with `curl` or `nc -z`. A service deployed
  before your servers upgraded keeps `ping` until its next deploy.
