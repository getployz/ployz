---
title: Security
description: Your passkeys and devices, which servers trust each one, this browser's 15 minutes after a passkey, members' passkeys waiting for trust, where you're signed in, and your connected agents.
---

Security lists what can sign or act as you. Click your avatar at the bottom of the sidebar and
choose **Security**, or choose **Open Security** on [Account](account.md). Like Account, it's
the same in every organization, and the avatar stays highlighted while it's open.

Your servers decide what they trust, not Ployz Cloud. A passkey or device you add counts on a
server only once that server trusts it, and Ployz Cloud can't make a server trust anything.
Security asks each of your servers what it trusts while the page is open.

## Passkeys and devices

One list of what your servers accept as you: your passkeys first, then the computers you approved.
Each row says **Passkey** or **Computer** and shows which servers trust it.

Your servers check that someone was at your passkey, not who: if your passkey allows a plain click or
touch, that's enough to approve. Recovering the Sealing Key still asks your passkey to verify you.

Each passkey you added is listed by the code `ployz device ls` shows, with which servers trust it:

- **Trusted on every server**, or **Trusted on web-1** when you have one server.
- **Trusted on 2 of 3 servers**, with the servers that don't trust it named under it, or that
  didn't answer.
- **Not trusted yet** when no server trusts it.
- **No server answered** when Ployz Cloud couldn't read any of them. Trust shows once they answer.
- **No servers yet** before you add one. The first server you add from the dashboard trusts your
  passkey.

To add one, choose **Add passkey**. With none, the list says **No passkey yet** and offers
**Add a passkey**.

A passkey that some server doesn't trust yet shows how to approve it. When Security knows a device
of yours that your servers trust, it names that device and shows the command to run on it:

```sh
ployz device approve 3dcgu-crdnx-p3w7d-xa5re
```

If you don't have that device, choose **Don't have that device? Add it on each server instead** for
the `sudo ployz key add pk1_…` command to run on each server. When Security knows no trusted device
of yours, it shows both `sudo ployz key add pk1_…` and `ployz device approve` directly. See
[Add a passkey](../servers/manage-servers.md#add-a-passkey).

When an owner or admin has a passkey your servers already trust, you can also choose **Ask to be
trusted**. Your organization's owners and admins see your passkey on their Security page under
**Waiting for trust**, and the row says **Waiting for an owner or admin** until one of them trusts
it. A deploy or approval your servers refuse because they don't trust your passkey shows the same
steps.

## Waiting for trust

Owners and admins see each member's passkey that member asked to have trusted, with who asked and
when. If your servers don't trust any of your own passkeys yet, the section says so and **Trust** is
disabled. Your own asks stay hidden until you approve one of your passkeys from a trusted device or
on each server.

When your servers trust a passkey of yours, choose **Trust** on a row, confirm, and use a passkey
your servers trust. Each server checks your approval itself before it trusts that passkey, as it
does for `ployz device approve`. The row goes away once every server trusts it. If a server refuses,
the dialog says which server refused and why. If it refused because it doesn't trust your passkey,
the dialog links to Security and shows how to trust it. Trying again asks your passkey again.

The list checks again every few seconds until every server trusts each passkey.

Each computer you signed in with `ployz login` is listed by the first 10 characters of its device
code, with which servers trust it, as for passkeys. A trusted device has full access to your servers.

A computer shows here once its `ployz` has told Ployz Cloud its device, which a signed-in `ployz`
command does. To trust one, run `ployz login` on it and approve it with your passkey on the page
that opens. Or, from a device your servers already trust, run `ployz device approve` with the
full code that computer prints. See [Approve a device](../servers/manage-servers.md#approve-a-device).

Removing a passkey or a device from your servers takes `ployz device rm <code>` from a trusted
device or a server's own terminal. Ployz Cloud can't remove one.

### This browser

After you use your passkey once, that browser signs everything else in the dashboard without
asking again for 15 minutes: deploys, automatic deploy rules and picked commits, preview approvals,
removing or forgetting a server, signing in behind a Ployz login, the Trash, and volume restores,
mirrors and starts. Each server uses its own clock to enforce the 15 minutes.

For an automatic deploy rule to keep working after that, a server must have seen the signed
rule during those 15 minutes. A service version needs its own receipt from a server that
accepted that exact version in time. A preview alone earns no receipt for the version.
Other servers can check a saved receipt while the server that issued it is offline.
If you remove that server or the receipt is missing, you may need to approve the work again.

Changes to who and what your servers trust always ask for your passkey: adding servers, devices and
passkeys, removing a device or passkey, Private Access, backups and restores from a backup, and
recovery.

While it lasts, the list shows **This browser**. Choose **End** to end it early. Signing out ends it
too. Either way the browser deletes its key in every tab, and the next deploy asks for your passkey.
A server that doesn't answer the End keeps it until the 15 minutes are up.
A browser that can't keep a key asks every time.

## Sessions

Every place you're signed in, most recently active first: each browser, and each computer where you ran
`ployz login`. The browser you're using says **This device**.

To sign a browser or a computer's CLI out, click **Sign out** on its row. It's signed out at once,
and the row goes away. A CLI signed out this way also loses the access to your servers that its
sign-in gave it, as `ployz logout` takes it away. Its device stays trusted until you remove it with
`ployz device rm`. Your agents that no remaining signed-in browser
[connected](connect-an-agent.md#disconnect) are disconnected too.

From the CLI, `ployz account session ls` lists them, and `ployz account session rm ID` signs one
out. To sign out the computer you're on, run `ployz logout`.

## Connected agents

The agents you [connected](connect-an-agent.md) to Ployz Cloud that can still use it, newest first,
each with the organization you picked and when you allowed it. With none, it says **No agents
connected**. An agent holds no key, so a deploy it asks for waits for your passkey.

To disconnect an agent, click **Disconnect** on its row. It stops at once, and the row goes away.

Ployz support, visiting an organization it doesn't belong to, sees only Sessions and Connected
agents there.
