---
title: Variables
description: Give a service its settings and secrets as environment variables.
---

Variables are environment variables your service reads when it starts, like `DATABASE_URL` or
`LOG_LEVEL`. Each service has its own, in each environment. A secret is one only your servers can
read.

## Add a variable

1. Open your service on the canvas.
2. Under **Variables**, enter the variable's name, like `LOG_LEVEL`, and its value.
3. Leave **Secret** ticked, or untick it for a plain value anyone in your organization can read.
   `PORT` is always plain. Untick it for an empty value or one containing `${{`, which can't be
   secret.
4. Click **Set variable**, then **Deploy** in the bottom bar.

**Unset** on a variable removes it on your next deploy. From the CLI:

```sh
ployz set web.env.LOG_LEVEL=info
ployz unset web.env.LOG_LEVEL
```

Variables reach your service exactly as you typed them. A plain value like
`${{ postgres.DATABASE_URL }}` is passed as that text: references to another service's variables and generated values aren't
available in this release.

Ployz adds two variables of its own: `PLOYZ_MACHINE_ID`, the ID of the server a container runs on,
in every container, and `PLOYZ_HOOK_PRE_DEPLOY=true` in a pre-deploy command's container. A service
a push rule builds also gets `PORT=8080` unless you set it.

## Seal a secret

A secret is sealed on your device, in the browser or the `ployz` CLI. The dashboard never shows it
again: it reads **secret** in the list, and setting the variable again replaces it.

To seal a plain variable, click **Make secret** on it, then **Deploy**. Earlier versions still show
the old value, so replace it if it was private.

In the CLI, add `--secret`:

```sh
ployz set web.env.STRIPE_KEY --secret
```

The CLI prompts for the value, or reads it from stdin.

- A new secret needs a server in your organization first. If your server's page says
  **Sealed values are locked**, run `sudo ployz recover` on it instead
  ([recovery code](../servers/recovery-code.md#when-sealed-values-are-locked)).
- The browser seals only to a key that every server it reads from proves it holds, over its own
  connection. The CLI seals only to your cluster's key as
  [pinned on your computer](../servers/devices-and-keys.md#pin-your-clusters-key), so run
  `ployz device pin` before you seal with the CLI.
- Each computer running `ployz` and each trusted passkey can keep a
  [copy of the key](../servers/recovery-code.md) to open your secrets again.
- A review before you deploy shows a secret as `(secret)`, and one this computer didn't
  seal as `(secret, not sealed on this computer)`.
- Rolling back a service brings back the secrets that version ran, so set a rotated secret again
  after you roll back.

## Good to know

- **A variable holds up to 128 KiB, name included.** Linux won't start a program with a longer
  one. Put a large value in a [config file](configs.md) instead.
- **A service's variables should total at most 2 MiB.** Linux passes a program its variables and
  arguments together in a quarter of its stack limit, which is 2 MiB with Docker's default. Move
  bulk settings into a [config file](configs.md).
- **The CLI reads at most 32 MiB of a `--secret` on stdin.** A wrong path such as `/dev/zero`
  fails at once with `invalid_argument`.

Next: [add a database](databases.md).
