---
title: Your account
description: Your profile, where you're signed in, and which emails you get.
---

Your account is you, not your organization. It's the same in every organization you belong to.
Click your avatar at the bottom of the sidebar and choose **Account** to open it. While it's
open, the avatar stays highlighted. The page has three sections.

From the CLI, `ployz account` does the same after `ployz login`. A CI key, an agent login or a
connected agent can't use it.

## Profile

Your name, email and avatar, with each way you sign in, such as **GitHub**, and when you linked
it. They come from GitHub, so you can't edit them here.

If an agent made a sandbox for you, open its claim link and sign in to keep it. You become its
owner. An unclaimed link more than 24 hours old says the sandbox expired. See
[Try Ployz without an account](try-without-an-account.md).

## Sessions

Every place you're signed in, most recently active first: each browser, and each computer where you ran
`ployz login`. The browser you're using says **This device**.

To sign a browser or a computer's CLI out, click **Sign out** on its row. It's signed out at once,
and the row goes away. A CLI signed out this way also loses its access to your servers, as
`ployz logout` takes it away. Your agents that no remaining signed-in browser
[connected](connect-an-agent.md#disconnect) are disconnected too.

From the CLI, `ployz account session ls` lists them, and `ployz account session rm ID` signs one
out. To sign out the computer you're on, run `ployz logout`.

## Connected agents

The agents you [connected](connect-an-agent.md) to Ployz Cloud that can still use it, newest first,
each with the organization you picked and when you allowed it. The section shows once you've
connected one.

To disconnect an agent, click **Disconnect** on its row. It stops at once, and the row goes away.
From the CLI, `ployz account agent ls` lists them and `ployz account agent rm ID` disconnects one.

## Notifications

Which emails you get. See [Notifications](notifications.md).
