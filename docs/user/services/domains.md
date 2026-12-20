---
title: Domains
description: Give a service an https address, use your own domain, and choose the port it reaches.
---

A service is [private](private-networking.md) until it has a domain. Ployz gives each service a
free https address under your organization's domain, and you can add domains you own, also free.
A domain is part of the service's settings, so it's staged like any change and goes live when you
deploy.

## Generate a domain

1. Open the service on the canvas.
2. Under its domains, enter the **Container port** your app listens on, like `80` for nginx.
3. Click **Generate domain**, then **Deploy** in the bottom bar.

The address is the service, environment and project under your organization's domain, like
`web-production-shop.acme-x7q2.ployz.app`. The first one reserves your organization's domain.

## Choose the port

A domain sends traffic to its **Container port** inside your service. Left blank, it uses `PORT`,
which is `8080` unless you set it. If your app listens on a fixed port, like 3000, set the
domain's **Container port** to `3000`, or add a `PORT` [variable](variables.md) set to `3000`, and
deploy. The healthcheck checks the port your domains send traffic to.

## Add a custom domain

Custom domains are free.

1. Under the service's domains, enter the **Domain**, like `app.example.com`, and its
   **Container port**.
2. Click **Add domain**.
3. Create the DNS records below at your DNS provider.
4. Click **Deploy** in the bottom bar.

A hostname can't hold a URL scheme, a port, a path, underscores or wildcards. Use your
organization's generated domains for names under `ployz.app`.

## Point DNS at your servers

| Your domain | Type | Name | Value |
| --- | --- | --- | --- |
| A subdomain, like `app.example.com` | CNAME | `app` | your organization's domain, like `acme-x7q2.ployz.app` |
| The root, like `example.com` | A (AAAA for IPv6) | `@` | the public IP of each server that takes web traffic, one record each |

Delete any old A or AAAA records for the same name, like your previous host's.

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
same path. Until then, plain http shows **Nothing is deployed here**.

Servers that can't open ports can serve every domain through a
[Cloudflare Tunnel](cloudflare-tunnel.md) instead. Cloudflare then holds the certificate, and the
DNS records point at the tunnel rather than at your servers.

## Remove a domain

Click **Remove** on the domain, then deploy. It keeps serving until you deploy. To keep it,
discard the service's changes before you deploy.

## Move a domain to another service

Remove the domain from the service that has it, add it to the other service, and deploy both
services at once. Ployz starts the new service first and moves the domain over once it's
healthy. Visitors get an error for a few seconds while the old service stops.

Ployz refuses the move in one deployment when the two services swap domains, or when the new
service depends on the old one. Move it in two deployments instead: remove the domain and
deploy, then add it to the other service and deploy again. The domain is down between the two.

## Good to know

- **A signed service keeps its domains.** While a service from a signed deploy serves a domain,
  no container started any other way gets its traffic, even one that claims the domain first.
- **No wildcards.** Ployz doesn't support domains like `*.example.com`. Add each hostname.
- **No variable holds your public address.** If your app needs it, add one, like
  `APP_URL=https://app.example.com`.
- **No login in front of a domain yet.** Requiring a Ployz login for a domain isn't available in
  this release.
- **Behind Cloudflare?** Set **SSL/TLS** to **Full (strict)**. See
  [My domain is behind Cloudflare](../troubleshooting/app-not-reachable.md#my-domain-is-behind-cloudflare). Your apps
  see the visitor's address, not Cloudflare's.

Next: [give your app its variables](variables.md).
