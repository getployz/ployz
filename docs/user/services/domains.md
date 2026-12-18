---
title: Domains
description: Give a service an https address, use your own domain, and choose the port it reaches.
---

A service is [private](private-networking.md) until it has a domain. Ployz gives each service a
free https address under your organization's domain, and you can add domains you own, also free.

## Generate a domain

1. Open your service and go to **Settings → Networking**.
2. Click **Generate domain**.
3. Leave **Port** blank to use `PORT`, or enter the port your app listens on. Click
   **Generate Domain**.
4. Click **Deploy**.

![Settings → Networking with a generated domain that uses PORT, and the private name](../images/service-settings-networking.png)

The address is the service's name under your organization's domain, like
`web.acme-x7q2.ployz.app`. It shows in full, with a copy button, as soon as you generate it, and
answers once you deploy. Generating your organization's first domain reserves its domain. A [copy](../environments/environments.md) adds its own name:
`web-staging.acme-x7q2.ployz.app`. Your cluster's domain never changes; it's under
**Domain** in **Servers → Public networking**, which also lists every public address in every
project and environment, with its status.

To change a service's subdomain, click the pencil on its domain, edit **Subdomain**, and click
**Save domain**.

### Add another generated domain

A service can have several generated domains, like `web` and `shop`, each with its own port.
Click **Generate Domain** again, edit **Subdomain**, which suggests a free one, like `web-2`,
and click **Generate Domain**. The pencil on each domain changes only that one.

From the CLI, name the subdomain: `ployz domain add web --prefix shop`. Without `--prefix`, a
service that has a generated domain keeps it, and the CLI suggests a free subdomain.
`ployz domain add` only adds: when its `--port` or `--login` would change a domain the service
already has, it refuses and names the `ployz domain set` command that does. To change one of
several, name it: `ployz domain set web store --domain shop`.
A full hostname can be at most 253 characters, so under a long cluster domain Ployz refuses a
subdomain that would make it longer, when you add or change it. A copy adds its name to each
subdomain it copies, such as `web-fix`, so Ployz also refuses a copy, or a sync into one, whose
name makes a copied hostname too long, or a copied subdomain longer than 63 characters. Choose a
shorter name. A pull request whose preview would hit this gets no preview.
`ployz get web` or `ployz get web.domains` lists a service's domains, and `ployz diff` shows a staged one by
its full hostname, `web.domains: added shop.acme.ployz.app`.

## Choose the port

A domain sends traffic to one port inside your service. Left blank, it uses `PORT`, which is
`8080` unless you set it.

If your app listens on a fixed port, like 3000, do one of these and deploy:

- add a `PORT` [variable](variables.md) set to `3000`, or
- click the pencil on the domain, set **Target port** to `3000`, and click **Save domain**.

Either way the healthcheck follows, since it checks the port your domains send traffic to unless
you give it a **Port** of its own.

The domain's row shows where traffic goes: **→ Uses PORT** or **→ Port 3000**. Ployz doesn't
send traffic to the port your image exposes, but the deployment warns when none of its domains
send to one: "web's image nginx exposes 80; its domains send to 8080. Set the domain port or
PORT." The deployment still goes ahead.

## Add a custom domain

Custom domains are free.

1. In **Settings → Networking**, click **Custom domain**.
2. Enter the **Domain**, like `app.example.com`, leave **Target port** blank to use `PORT`,
   and click **Save route**.
3. Create the DNS records below at your DNS provider.
4. Click **Deploy**.

Domains ignore case and surrounding whitespace. Ployz saves ` Acme.COM ` as `acme.com`,
so you see it in lowercase everywhere.

You can enter a domain with non-Latin letters, like `пример.рф`. Ployz saves it in the
`xn--` form DNS uses, `xn--e1afmkfd.xn--p1ai`, and shows that form everywhere, DNS records
included.

`ployz domain add web app.example.com.` trims one trailing root dot, since it names the
same domain as `app.example.com`.

New custom domains must be hostnames you own. Ployz refuses IP addresses, names whose
last label is all digits, invalid punycode `xn--` labels, `ployz.app` and its subdomains,
and names in your organization's Cluster Domain zone. Use generated domains for Ployz's
reserved zones. Older stored domains remain readable and removable. You can re-add one
on the same service and environment to change its port. Names in your organization's Cluster Domain zone still require generated domains, unless your servers are
[behind a Cloudflare Tunnel](#behind-a-cloudflare-tunnel): the zone is then your own.

For an invalid hostname, `ployz domain add` names the reason and exits with code 2.
Drop any URL scheme, port or path. A hostname cannot contain underscores or wildcards.
Use at most 63 ASCII characters per label and 253 for the whole hostname after conversion
to punycode.

A service can have any number of custom domains next to its generated domains, each with its
own port.

## Point DNS at your servers

| Your domain | Type | Name | Value |
| --- | --- | --- | --- |
| A subdomain, like `app.example.com` | CNAME | `app` | your organization's domain, like `acme-x7q2.ployz.app` |
| The root, like `example.com` | A (AAAA for IPv6) | `@` | the public IP of each server that takes web traffic, one record each |

**Show DNS records** on the domain's row lists the exact records. From the CLI,
`ployz domain add web app.example.com` prints the same records, like
`Add DNS for app.example.com: CNAME app acme-x7q2.ployz.app`, and `ployz domain ls` and
`ployz domain check` print them until the domain is live. Delete any old A or AAAA
records for the same name, like your previous host's.

A CNAME follows your servers as you add and remove them. A records don't, so update them when
your servers change. If your DNS provider supports ALIAS records or CNAME flattening, point the
root at your organization's domain instead.

### Behind a Cloudflare Tunnel

With a [Cloudflare Tunnel](cloudflare-tunnel.md), no visitor reaches your servers' addresses, so
**Show DNS records** lists a CNAME to your tunnel instead, like
`CNAME shop 0a1b2c.cfargotunnel.com`.

| Your domain | What to do |
| --- | --- |
| In your Cloudflare zone, like `shop.example.com` | Nothing, unless the name has a record of its own. Then replace that record with the CNAME. |
| Elsewhere, like `shop.example.org` | Create the CNAME, with **Proxied** on. Delete any other A, AAAA or CNAME record for the name. |

The row turns live once the name reaches your tunnel. Ployz checks every custom domain the same way, by asking it for a page only your servers answer, so it works behind Cloudflare's
proxy. A name two levels under your zone, like `a.shop.example.com`, shows
**The free certificate covers one level under example.com**. Use `shop-a.example.com`.

A name in your zone can't be both a custom domain and a generated address. `shop.example.com` as a
custom domain refuses the generated prefix `shop` for every service, and the other way round.

## Use https

Every domain serves https, and Ployz gets and renews its certificates for you. A custom
domain gets its certificate once it's deployed and its DNS points at your servers.

Keep ports 80 and 443 open on the servers that take web traffic: they use port 80 to get
certificates. Once a domain has its certificate, `http://` links redirect to `https://` with the
same path. Until then, plain http shows **Nothing is deployed here**.

Servers that can't open ports can serve every domain through a
[Cloudflare Tunnel](cloudflare-tunnel.md) instead. Cloudflare then holds the certificate, and the
DNS records point at the tunnel rather than at your servers. Switching from **Servers → Public networking**
also moves your generated addresses from your organization's domain to your Cloudflare zone, one
level below it, like `web-prod.example.com`.

## Require a Ployz login

Put a domain behind your organization's sign-in, for an admin tool like Grafana or an internal
dashboard that shouldn't be open to the internet.

1. Click the edit icon on the domain.
2. Turn on **Require Ployz login**.
3. Optionally, open **Login options** to set **Open paths** or a **User header**.
4. Click **Save domain** (**Save route** on a custom domain), then **Deploy**.

Visitors who aren't signed in see a sign-in page. **Continue with Ployz** takes them to Ployz
Cloud, where they **Authenticate**, and back to the page they asked for. Members of your
organization whose keys your servers trust get in, and stay signed in for 24 hours. Removing a
member's keys locks them out on their next request.

- **Open paths** stay reachable without signing in, like `/webhook/*` for a service that calls
  your app. A path ending in `/*` covers everything under it. Check **Require login only on
  these paths** to flip it: the list becomes **Login paths**, and only those ask for the login,
  like `/ghost/*` for a blog's admin.
- **User header** sends the email of who signed in to your app in a header you name, like
  `X-WEBAUTH-USER` for Grafana's auth proxy. Your app also always gets it as `Ployz-User`.
  Other services on your servers can still reach the app directly and send this header
  themselves, so the app should trust it only if you trust everything else you run.

Behind the login, a browser can send a change, like a form post, a `DELETE` or a WebSocket
connection, only from the app's own pages. The same request sent from any other address, another
of your own domains included, gets **This request came from another site**. Requests from
scripts and API clients, which send no `Origin`, and open paths are unaffected. If your sign-in
provider posts back to your app from another domain, list that callback as an open path.

It works the same behind a [Cloudflare Tunnel](cloudflare-tunnel.md).

### New domains start behind the login

A new domain on a service that already has a domain behind the login starts with that login:
**Require Ployz login** is on when you add it. Turn it off to make the new domain public.
`ployz domain add web app.example.com` copies it too and says from which domain; add
`--login=off` for a public one.

A new public domain on such a service, or a domain whose login you turn off, shows
**Public, without Ployz login** in **Details** and when you approve the deploy, and
`ployz deploy --plan` prints `! app.example.com will be public, without Ployz login`.

To sign in from a computer you approved with `ployz login`, without a browser session, on a
domain with no user header:

```sh
ployz open grafana.example.com
```

## Check a domain's status

Each domain's row shows its status after the port, like **→ Uses PORT · Issuing certificate**.
A live domain shows no status.

| Status | What to do |
| --- | --- |
| **Live after your next deploy** | Click **Deploy**. |
| **Deploying**, **Setting up**, **Issuing certificate** | Nothing. It goes live on its own. |
| **Waiting for DNS**, **DNS doesn't point here yet**, **DNS points to another server** | [Fix your DNS records](../troubleshooting/app-not-reachable.md#my-custom-domain-is-waiting-for-dns). |
| **Port 80 is closed on …** (shown only when no server takes the traffic) | [Open port 80](../troubleshooting/app-not-reachable.md#port-80-is-closed) in that server's firewall, for example `ufw allow 80/tcp`. |
| **Something else answers on port 80 of …** (shown only when no server takes the traffic) | [Free port 80](../troubleshooting/app-not-reachable.md#something-else-answers-on-port-80) on that server. |
| **Ingress isn't running on …** (shown only when no server takes the traffic) | [Deploy](../troubleshooting/app-not-reachable.md#ingress-isnt-running) to bring it back. |
| **Not reaching your tunnel**, **No answer over HTTPS** | [Point the name at your tunnel](../troubleshooting/app-not-reachable.md#my-custom-domain-isnt-reaching-my-cloudflare-tunnel). |
| **The free certificate covers one level under …** | Use a name one level under that zone, like `shop-a.example.com`. |
| **Checking DNS** | Nothing. The page asks again within half a minute. **Check** asks now. |
| **No Server receives traffic** | [Add a server](../servers/add-a-server.md). |
| **via proxy** | Nothing. It works behind a proxy like Cloudflare. |
| **via tunnel** | Nothing. It's served through your [Cloudflare Tunnel](cloudflare-tunnel.md). |

`ployz cluster show` shows your organization's domain and why it needs attention, as **Domain** in
**Organization → Network** does. Add `--check true` to check again first, as **Check again** does.

For any other status, see [My app isn't reachable](../troubleshooting/app-not-reachable.md).

## Remove a domain

Click the trash icon on the domain. It shows **Removed on your next deploy** and keeps serving
until you deploy. To keep it, discard the change in **Details** before you deploy.

## Move a domain to another service

Remove the domain from the service that has it, add it to the other service, and deploy both
services at once. Ployz starts the new service first and moves the domain over once it's
healthy. Visitors get an error for a few seconds while the old service stops.

Ployz refuses the move in one deployment when the two services swap domains, or when the new
service depends on the old one. Move it in two deployments instead: remove the domain and
deploy, then add it to the other service and deploy again. The domain is down between the two.

## Move a domain to another environment

Remove the domain from the environment that has it and deploy. Then add it in the other
environment and deploy. Ployz refuses a domain another environment still serves. The domain is
down between the two deploys.

## Good to know

- **A signed service keeps its domains.** While a service deployed from a
  [signed deploy](../deploy/deployments.md#deploy-from-an-approved-device) or an automatic
  deploy rule serves a domain, no container started any other way gets
  its traffic, even one that claims the domain first. A signed deploy can claim a domain that
  only such containers serve. Once no signed service serves it, the domain is free again.
- **No wildcards.** Ployz doesn't support domains like `*.example.com`. Add each hostname.
- **No variable holds your public address.** If your app needs it, add one, like
  `APP_URL=https://app.example.com`.
- **Domains like `app.example.co.uk`.** **Show DNS records** assumes your domain ends in one
  part, like `.com`. Here, use `app` as the name.
- **Behind Cloudflare?** Set **SSL/TLS** to **Full (strict)**. See
  [My domain is behind Cloudflare](../troubleshooting/app-not-reachable.md#my-domain-is-behind-cloudflare). Your apps
  see the visitor's address, not Cloudflare's.
