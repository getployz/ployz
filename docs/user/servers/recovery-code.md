---
title: Recovery code
description: How every holder keeps a copy of the key that opens your sealed values, the optional recovery code, and how to recover after you lose every server.
---

Your [sealed values](../services/variables.md#seal-a-secret) and backups open only with a key
your servers keep. Every computer you run `ployz` on and every passkey you trust keeps its own
copy of that key, made without asking, and any one copy brings it back after you lose every
server. Each copy opens only with that computer's device key or that passkey, so Ployz can't
open it for you. You lose the key only if every server, computer and passkey is gone at once.

`ployz status` says who holds the key, for example `sealing key = held by 2 servers and 3 copies`.
When only your servers hold it, `ployz status` and every dashboard page warn: "Only your
servers hold the Sealing Key. If they're lost, every secret and backup is lost." Run `ployz`
on a second computer or trust a passkey to add a copy.

## Keep a copy on your computer

The first command that reaches your servers from a computer whose device they trust, signed in
or not, keeps a copy in `~/.config/ployz/sealing-key-copies.json`, beside its device key, and
signed in also gives it to Ployz Cloud. A CI or agent key never gets a copy.

When you forget every server and add one again with `ployz server add ssh://root@HOST` from that
computer, it recovers the key at once and prints "Recovered your Sealing Key."
Added with a line run on the server (`--command` or an install code), it can't: run `ployz recover --connect` as below.
`ployz recover` on that computer also uses the copy before it asks for a code.

## Keep a copy on your passkey

Once a server holds the key and trusts your passkey, the dashboard asks you to keep a copy on
it: **Keep a copy on your passkey** on every page while only your servers hold the key, and
**Keep a copy** beside the passkey in **Security → Passkeys and devices**. Click it and answer
two passkey prompts. A synced passkey takes its copy to your other devices. If your passkey can't hold a copy, the dashboard
says so: add a passkey from one of those, or print a recovery code. Each passkey and computer
that holds a copy is tagged **Recovery**.
[Starting over](#start-fresh) removes the old key's copies from Ployz Cloud.

When a server waits in **Needs recovery**, **Sealed values are locked** on the **Servers** page
shows **Recover** to an owner or admin whose passkey holds a copy. Click it and answer the
passkey prompt. The server takes the key back, as with `ployz recover`.
If you suspect Ployz Cloud has been breached, recover with `ployz recover` on your computer instead.
The dashboard sends the key to the server Ployz Cloud names; your computer reaches the server itself.

## Print a recovery code

A recovery code is a spare you can keep on paper. Ployz Cloud keeps a backup of the key that
only this code opens. Founding a cluster prints none unless you add `--show-recovery-code` to
`ployz server add`. Print one any time while a server still runs:

```sh
ployz recovery rotate --connect ssh://root@203.0.113.10
```

Give it a server that runs your services, not one marked **Needs access** or showing **Sealed values are locked**.
It prints a new code; from then on only that code opens Ployz Cloud's backup, or signed out,
the [bucket's copy](#recover-from-your-backup-bucket). Run it in a terminal: with no terminal to show the code, it refuses and changes nothing.
Keep it away from your servers, and rotate it if someone may have seen it.

## Recover from your backup bucket

A [backup bucket](../services/backups.md) keeps copies of the key beside your backups: one
under `ployz/sealing-key-copies/` for each computer and passkey that holds one, written each
time backups run, and one locked with your recovery code. Recovering from the bucket without
Ployz Cloud takes the code and the bucket's access key. When the bucket's region isn't `auto`, pass `--bucket-region` to `ployz server add`,
`ployz recover` and `ployz backup adopt`.

Use the same release line that wrote the bucket. A 0.4 recovery code and
bucket work together on 0.4. The private 0.5 preview can't use them to start
a cluster or restore a volume.

In the preview, start recovery over SSH as shown below or on the first server;
a connection through Ployz Cloud can't.

1. Add a new server that waits for the key in the bucket. It asks for the access key ID and the
   secret access key.

   ```sh
   ployz server add ssh://root@HOST --standalone --bucket https://<endpoint>/<bucket> --context recovered
   ```

2. Give it the key. It asks for the access key again, then the code.

   ```sh
   ployz recover --bucket https://<endpoint>/<bucket>
   ```

3. Use the bucket from this cluster, and see what it holds.

   ```sh
   ployz backup adopt https://<endpoint>/<bucket> --context recovered
   ployz backup list --context recovered
   ```

Restoring a volume needs Ployz Cloud: sign in with `ployz login`, then
[restore](../services/backups.md#restore-a-backup) each volume you need into an environment on
the new server:

```sh
ployz volume restore --backup <digest> --into data-restored --context recovered
```

`ployz recovery rotate` moves the bucket's copy to the new code too. If it can't, it says to keep
your old code as well. Signed out, it leaves Ployz Cloud's backup on the old code.

## When sealed values are locked

After you [forget every server](remove-a-server.md#forget-servers-you-deleted) and add one again,
the new server doesn't have the key yet. Adding it says "This Server waits for your Sealing
Key." and names the `ployz recover --connect` line, the server's page says **Sealed values are locked**,
`ployz deploy` says the server "is waiting for the cluster's key" and names the
`ployz recover --connect` line for it, and
`ployz set --secret` says "Your server needs the Sealing Key back before it can take sealed
values." Owners and admins also see **Sealed values are locked** on the **Servers** page.

1. On that server, run `sudo ployz recover`, or from your computer
   `ployz recover --connect ssh://root@203.0.113.10`. A computer that holds a
   [copy](#keep-a-copy-on-your-computer) recovers right away and skips the next step. If you added
   the server back with an install code, it doesn't trust that computer yet: run
   `ployz device approve --this-device --connect ssh://root@203.0.113.10` first, as
   `ployz recover` tells you.
2. Type your recovery code when it asks. The prompt doesn't show what you type and takes one
   line, so paste the code alone. Ctrl-C cancels. A script can pipe the code in with
   `--code-stdin` instead.
3. Deploy again.

Once it has the key back, you can add new sealed values too, even with only that server.
Ployz Cloud sees the recovered key a few seconds after `ployz recover` finishes. Until then,
`ployz set --secret` still refuses and says "If you just ran ployz recover, try again in a few
seconds."

Servers you add after that get the key from this one. If the code is wrong, `ployz recover`
says so and changes nothing; try again.

Ployz Cloud reads the recovered key through the first server you added after forgetting the
others, so keep that server until Cloud has seen the key. If it's gone before then (removed,
forgotten, or no longer answering), `ployz set --secret` says "Sealed values need a server."
and the dashboard says "Add a server to set sealed values.", both before and after
`ployz recover`. Adding a server doesn't help. To get going again:

1. On each server that still runs, stop Ployz with `sudo systemctl stop ployz.socket ployz`,
   since Ployz won't forget a server that still answers.
2. [Forget your servers](remove-a-server.md#forget-servers-you-deleted).
3. On the server you keep, start Ployz with `sudo systemctl start ployz.socket ployz` and add it
   again: run `ployz server add --command --reset`, then the line it prints at a terminal on the
   server, as in
   [The server is already initialised](../troubleshooting/servers.md#the-server-is-already-initialised).
4. Run `ployz recover` on it, then add the others.

## If you have no recovery code

If you lose every server, use a computer or passkey that holds a copy.
Without a copy or a recovery code, no one can open the values you sealed, Ployz included.

On 0.4, if your organization has no sealed values when you add a server after forgetting
the others, the new server makes a new key and prints a new recovery code. In the private
0.5 preview, the server waits for the old key whenever Cloud still has a backup or recovery
copy. Even an organization with no sealed values can have a database backup that needs it.

### Start fresh

> [!WARNING]
> A new installation can't open the old sealed values or restore backups encrypted
> with the old key. If any server still holds that key, keep it and make a recovery
> copy. Try the code, a passkey or a computer copy before you give up the key.

#### Private 0.5 preview

1. As an owner or admin, choose **Servers → Sealed values are locked → Start over**.
   Opening the dialog changes nothing. Save the list of values to set again and
   copy the command **before** forgetting the servers. If the servers and Cloud
   disagree about the key, Ployz can't give you a command.
2. Stop Ployz on each old server and [forget the servers](remove-a-server.md#forget-servers-you-deleted).
   Forgetting a server doesn't stop its containers. Keep old writers stopped before
   putting a replacement database in service.
3. Run the command on your computer. It includes `--abandon-sealing-key` and the
   **public** key to give up. Run the line it prints at the new server's terminal.
   If the server has used its first key, [confirm the device key](add-a-server.md#the-key-on-an-install-line)
   with `sudo ployz key add` at that terminal, then run the line again.
   Save the new recovery code. Using `--reset` alone still asks you to recover the old key.
4. Set the listed values again and make new recovery copies. If the CLI refuses
   to seal because it remembers the old key, [pin the new server’s key](devices-and-keys.md#pin-your-clusters-key)
   with `ployz device pin --connect ssh://root@203.0.113.10`.

Cloud keeps the old recovery copies until the new server finishes enrollment
with a different key and a new backup. It then removes the backup and recovery
copies for the old key. Files in an existing backup bucket stay there. Keep the
old recovery code and bucket credentials if you might need those backups.

If the connection dropped before you saw the code, check **Servers**. If
the new server has already started the cluster, run `ployz recovery rotate`
on it and save the code it prints. Leave the server enrolled. If enrollment
is still pending, retry the same line on that server without `--reset`.

#### 0.4

On the **Servers** page, **Sealed values are locked** has a **Start fresh** button. Only an owner
or admin can use it.

1. Click **Start fresh**. Ployz lists every sealed value as project / environment / service and
   variable name. These are the values to set again.
2. Type your organization's name and click **Start fresh**.

Your servers make a new key, and Ployz forgets the old key, its backup in Ployz Cloud and your
recovery copies. A [backup bucket](../services/backups.md)'s copy stays, and still opens with
your old code for anyone who also has the bucket's keys. To stop the old code opening it, delete
`ployz/sealing-key` from that bucket for good, with every version of it if the bucket keeps
versions. A new bucket only keeps future backups away from the old
code. The list stays open: set each value again with its value, then deploy. Until you do, a
deploy that needs one fails with "does not open with this Cluster's Sealing Key".

After that:

- Run `ployz recovery rotate` to get a new code. Your passkeys are asked for copies of the new
  key.
- The CLI still has the old key pinned, so it refuses to seal. Pin the new key with
  `ployz device pin --connect ssh://root@203.0.113.10`.

Start fresh refuses unless your servers are waiting for recovery. If it fails partway, click it
again.

### Other cases

- **Your organization never had a code.** The next first server makes a new key, and gives you
  a new code as above. Values sealed with the old key fail to deploy, and the error names the variable
  and says it "does not open with this Cluster's Sealing Key". Delete each one and add it
  again with its value.
- **A server's sealed values stay locked, and `ployz recover` finds no backup to recover from.**
  Your servers were added before Ployz Cloud stopped expecting a key it had no backup of. Stop
  Ployz on the waiting server with `sudo systemctl stop ployz.socket ployz`, since Ployz won't
  forget a server that still answers. Then
  [forget your servers](remove-a-server.md#forget-servers-you-deleted) once more and add one
  again. It starts with a new key and a new code, as above. To add the same server again, first
  start Ployz on it with `sudo systemctl start ployz.socket ployz`, then run the line
  `ployz server add --command --reset` prints, as in [The server is already initialised](../troubleshooting/servers.md#the-server-is-already-initialised).
- **You had a code but lost it.** Rotate it while a server still holds the key. With no
  server left, use a passkey or computer copy, or [start fresh](#start-fresh).

Next: [seal a secret](../services/variables.md#seal-a-secret).
