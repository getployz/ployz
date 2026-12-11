---
title: Quick start
description: Deploy an example app to your own server and open it at an https address.
---

This page puts a small example app,
[render-examples/express-hello-world](https://github.com/render-examples/express-hello-world),
online at an https address on your own server.

You need a GitHub account and a server: Ubuntu LTS, Debian 12–13 or Amazon Linux 2023 with a
public IP address and a main disk of 8 GB or more (30 GiB gives room to grow), that you can reach as root over SSH. A small VPS from any provider, like Hetzner or DigitalOcean, is plenty to
start. Builds run on it too, so give it 2 GB of memory or more.

## Sign in

1. Go to [ployz.dev](https://ployz.dev) and click **Deploy**.
2. GitHub opens. Approve Ployz there.
3. On **Add a passkey**, choose **Add passkey** and answer your browser's prompt. Your passkey
   approves changes to your servers, so Ployz asks for it before anything else. You add it once,
   and it works in every organization you join.

Ployz creates your organization and asks **What are you deploying?** Until your first deploy
goes live, every page of the organization opens this card. Visitors reach your apps on public
ports 80 and 443 unless you pick a Cloudflare Tunnel under **Options** on the install line; see
[Cloudflare Tunnel](../services/cloudflare-tunnel.md).

A **Deploy** link for a template, such as one on [ployz.dev/templates](https://ployz.dev/templates),
skips this question: the template is already on the canvas when you arrive. A password the
template asks for stays in your browser tab until you deploy, then is sealed to your server. If you
reload or switch devices first, **Go live** asks for it again above **Deploy**. A Docker
image link does the same, and an image that says which port it serves gets a generated domain
on it. People you invite to an organization skip all of this and open its projects directly.

## Add the example app

1. Under **Pick what to deploy**, choose **GitHub repository**.
2. Paste `https://github.com/render-examples/express-hello-world` into the search box.
3. Under **Public repository**, click **Deploy render-examples/express-hello-world**.

![The GitHub Repository picker with the example's URL pasted](../images/service-source-github.png)

Ployz creates a project named `express-hello-world` (with a short suffix if that name is taken), and the app appears on its canvas as the
service `express-hello-world`, with the card **express-hello-world is ready to deploy** over it.
Nothing runs yet. **Configure** tucks the card away so you can change the app; **Resume** brings
it back.

**Using your own app?** Click **Connect GitHub** instead and install the Ployz app on your
repository, so every push deploys it; see [Deploy from GitHub](../deploy/github.md). Your app
must listen on the `PORT` variable, or you enter its port in the next step; see
[Choose the port](../services/domains.md#choose-the-port).

## Give it an address

1. Choose **Configure** on the card, click the `express-hello-world` card, then **Settings**, then
   **Generate domain** under **Networking**.
2. Leave **Port** blank. The example listens on `PORT`.
3. Click **Generate Domain**, then **Resume**.

![The Generate Service Domain dialog](../images/generate-domain-dialog.png)

The address goes live on your first deploy.

## Add a server

Under **Connect a server**, the card shows a line to run on your server.

1. Copy the line.
2. Connect to your server with `ssh root@203.0.113.10` (your server's IP), paste the line and
   press Enter.
3. The card follows the server live, from **Waiting for your server** through **Installing
   Ployz** and **Starting your cluster** to **Online**. Not on Ubuntu, Debian or Amazon Linux?
   See [Start without ZFS](../servers/add-a-server.md#start-without-zfs).

The command installs Ployz and adds the server to your organization. If your provider puts a
firewall in front of it, open [these ports](../servers/add-a-server.md#open-the-firewall).
**Options** names the Cluster and can start your first server behind a Cloudflare Tunnel with
ports 80 and 443 closed; see
[Add a server from the dashboard](../servers/add-a-server.md#add-a-server-from-the-dashboard).
Starting the server from cloud-init user data? Choose **Use cloud-init**. Prefer the terminal?
`ployz server add --command` prints the same kind of line.

## Deploy

Once the server is online, the card shows **Deploy express-hello-world**.

1. Click it and answer your browser's passkey prompt.
2. Ployz builds the app, then starts it on your server. The first build takes a minute or two.
3. When the address serves HTTPS, the card reads **express-hello-world is live**, with the
   address and **Open express-hello-world**.

If the deployment stops, the card says so, with **Try again** and **See what happened**; see
[Troubleshooting deployments](../troubleshooting/deployments.md). **Go to project** or **Open**
ends onboarding, and every page of the organization opens as usual. **Skip for now** ends it
early; the bottom bar then shows **Add server** until your first server joins.

## Open your app

The service's card turns **Online** and shows the address, like
`express-hello-world.acme-x7q2.ployz.app`. Open it from **Settings → Networking**.

![The canvas with express-hello-world Online and its address on its card](../images/canvas-online.png)

If the page doesn't load, see [My app isn't reachable](../troubleshooting/app-not-reachable.md).

**Next:** [deploy your own app from GitHub](../deploy/github.md). Connecting GitHub also turns on
deploy on push, and lets you turn on preview environments.
