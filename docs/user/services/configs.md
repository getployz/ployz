---
title: Configs
description: Give a service text files, like an app's settings, without rebuilding its image.
---

A config file is a text file Ployz mounts read-only into a service. Use one for an app's
settings, a web server's configuration, or a startup script, without rebuilding its image.

## Add a config file

1. Open the service on the canvas.
2. Under **Config files**, click **Add config file**.
3. Enter its **Name**, such as `app.toml`, its **Content**, and where it's **Mounted at**, an
   absolute path such as `/etc/app.toml`. Click **Stage file**.
4. Click **Deploy** in the bottom bar.

The file reads **Staged** until you deploy, and your running service keeps its current files.
**Edit** changes a file's content or path, and **Remove** takes it off the service, both staged
the same way.

## Review the files before you deploy

**Deploy** shows every file it ships, whole, before your passkey signs, with each file's size and
the host of every URL in it. Check that a URL goes where you expect: a file that looks right at a
glance can still point your app elsewhere. `ployz diff` and `ployz deploy` show the same.

## Good to know

- **Each file is the service's own.** To give two services the same file, add it to each.
- **Changing a file restarts the service** on the next deploy. Services without it keep running.
- **Keep secrets in variables.** A config file is plain text that anyone who can stage changes
  reads. Seal secrets as [variables](variables.md) instead.

Next, [deploy your changes](../deploy/deployments.md).
