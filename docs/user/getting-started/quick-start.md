---
title: Quick start
description: Deploy an example app to your own server and open it at an https address.
---

This page puts a small web server, the `nginx` image, online at an https address on your own
server.

You need a GitHub account and a server: Ubuntu LTS, Debian 12–13 or Amazon Linux 2023 with a
public IP address and a main disk of 8 GB or more (30 GiB gives room to grow), that you can reach as root over SSH. A small VPS from any provider, like Hetzner or DigitalOcean, is plenty to
start.

## Sign in

1. Go to [ployz.dev](https://ployz.dev) and click **Deploy**.
2. GitHub opens. Approve Ployz there.
3. On **Add a passkey**, choose **Add passkey** and answer your browser's prompt. Your passkey
   approves changes to your servers, so Ployz asks for it before anything else. You add it once,
   and it works in every organization you join.

Visitors reach your apps on public ports 80 and 443. To serve them through Cloudflare instead, see
[Cloudflare Tunnel](../services/cloudflare-tunnel.md).

## Add a server

Open **Servers**. Under **Add your first server**, the card shows a line to run on your server.

1. Copy the line.
2. Connect to your server with `ssh root@203.0.113.10` (your server's IP), paste the line and
   press Enter.
3. Wait until the server shows on the **Servers** page. Not on Ubuntu, Debian or Amazon Linux?
   See [Start without ZFS](../servers/add-a-server.md#start-without-zfs).

The command installs Ployz and adds the server to your organization. If your provider puts a
firewall in front of it, open [these ports](../servers/add-a-server.md#open-the-firewall).
Prefer the terminal? `ployz server add --command` prints the same kind of line.

## Add the app

1. Open **Projects**, click **New project**, name it `hello` and click **Create project**.
2. Click **Connect to your servers** and approve this browser with your passkey.
3. Click **Add service**, name it `web`, enter the image `nginx:1.29-alpine` and click
   **Stage service**.
4. Open `web`, then under its domains click **Generate domain**, with **Container port** `80`.

Nothing runs yet: the service reads **New** until you deploy.

## Deploy

1. In the bottom bar, click **Deploy**.
2. Read what your passkey signs, then approve it.

Your server pulls the image and starts it, and the address goes live, like
`web-production-hello.acme-x7q2.ployz.app`. Open it in your browser.

If the page doesn't load, see [My app isn't reachable](../troubleshooting/app-not-reachable.md).

**Next:** [run your own image](../deploy/docker-image.md).
