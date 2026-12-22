---
title: Domains
description: Give a service an https address, use your own domain, and choose the port it reaches.
---

A service is [private](private-networking.md) until it has a domain. Ployz gives each service a
free https address under your organization's domain, and you can add domains you own, also free.
A domain goes live when you deploy.

## Generate a domain

1. Open the service on the canvas.
2. Under its domains, enter the **Container port** your app listens on, like `80` for nginx.
3. Click **Generate domain**, then **Deploy** in the bottom bar.

The address is the service, environment and project under your organization's domain, like
`web-production-shop.acme-x7q2.ployz.app`. The first one reserves your organization's domain.

## Choose the port

A domain sends traffic to its **Container port** inside your service, `80` unless you change it.
If your app listens on another port, enter it before you add the domain. To change it later,
re-add the domain or run `ployz domain set app.example.com --port 3000`, then deploy.

## Add a custom domain

1. Under the service's domains, enter the **Domain**, like `app.example.com`, and its
   **Container port**.
2. Click **Add domain**.
3. Create the DNS records below at your DNS provider.
4. Click **Deploy** in the bottom bar.

A domain is a bare hostname: no scheme, port, path or underscore. Names under
`ployz.app` are generated only.

## Point DNS at your servers

| Your domain | Type | Name | Value |
| --- | --- | --- | --- |
| A subdomain, like `app.example.com` | CNAME | `app` | your organization's domain, like `acme-x7q2.ployz.app` |
| The root, like `example.com` | A (AAAA for IPv6) | `@` | the public IP of each server that takes web traffic, one record each |

Delete any other A or AAAA records for that name.
`ployz domain check app.example.com` checks it reaches your servers.

A CNAME follows your servers as you add and remove them. A records don't, so update them when
your servers change. If your DNS provider supports ALIAS records or CNAME flattening, point the
root at your organization's domain instead.

### Behind a Cloudflare Tunnel

With a [Cloudflare Tunnel](cloudflare-tunnel.md), no visitor reaches your servers' addresses, so
point the name at your tunnel instead, with a CNAME like `CNAME shop 0a1b2c.cfargotunnel.com`.

| Your domain | What to do |
| --- | --- |
| In your Cloudflare zone, like `shop.example.com` | Nothing, unless the name has a record of its own. Then replace that record with the CNAME. |
| Elsewhere, like `shop.example.org` | Create the CNAME, with **Proxied** on. Delete any other A, AAAA or CNAME record for the name. |

Cloudflare's free certificate covers one level under your zone: use `shop-a.example.com`, not
`a.shop.example.com`.

## Use https

Every domain serves https, and Ployz gets and renews its certificates for you. A custom
domain gets its certificate once it's deployed and its DNS points at your servers.

Keep ports 80 and 443 open on the servers that take web traffic: they use port 80 to get
certificates. Once a domain has its certificate, `http://` links redirect to `https://` with the
same path. Until then, plain http shows **Nothing is deployed here**. Servers that can't open
ports can use a [Cloudflare Tunnel](cloudflare-tunnel.md) instead.

## Require a Ployz login

Under **Who can open** a service, pick **Your organization** and deploy; every domain follows
it. In `ployz.ts`, a domain takes `login: true`, `false` or `{ open: ["/healthz"] }`; a new one
that gives none takes its service's. Visitors tap a passkey your servers trust and stay signed
in a day.

**Edit** leaves paths you list open to anyone, like `/webhook/*`. **Tell your app who signed
in** puts the visitor's email in a header you name, like `X-WEBAUTH-USER`. Your other services
can send it too, so trust it no more than them. `ployz open <domain>` works on a domain that
sends no header.

## Remove a domain

Click **Remove** on the domain, then deploy.

## Move a domain to another service

Remove the domain from the service that has it, add it to the other service, and deploy both
services at once. Ployz starts the new service first and moves the domain over once it's
healthy. Visitors get an error for a few seconds while the old service stops.

If the two services swap domains, or the new one depends on the old one, move it in two
deployments: remove it and deploy, then add it and deploy. It's down in between.

## Good to know

- **A signed service keeps its domains.** While a service from a signed deploy serves a domain,
  no container started any other way gets its traffic, even one that claims the domain first.
- **No wildcards** like `*.example.com`. Add each hostname.
- **No variable holds your public address.** Add one if your app needs it, like
  `APP_URL=https://app.example.com`.
- **Behind Cloudflare?** Set **SSL/TLS** to **Full (strict)**. See
  [My domain is behind Cloudflare](../troubleshooting/app-not-reachable.md#my-domain-is-behind-cloudflare). Your apps
  see the visitor's address, not Cloudflare's.

Next: [give your app its variables](variables.md).
