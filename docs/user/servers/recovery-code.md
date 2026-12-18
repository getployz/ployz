---
title: Recovery code
description: The code that brings your sealed values back after you lose every server, and how to recover with it.
---

Your [sealed values](../services/variables.md#seal-a-secret) open only on your servers, with a
key your servers keep. The recovery code is the spare key: if you lose every server, it lets
the next one open your sealed values again. Ployz Cloud keeps a backup of the key that only
this code opens, so Ployz can't open it for you.

## Get your recovery code

When you add the first server of your organization with `ployz server add` in a terminal, it
prints a **Recovery code** once, then "Keep the recovery code safe; ployz recover needs it."
Keep it in your password manager, away from your servers. Adding more servers prints no new
code.

You don't get a code when the first server joins from the dashboard's install line, from
cloud-init or a script, or with `--json` unless you add `--show-recovery-code`. Make one now,
while a server still runs. From your computer, signed in with `ployz login`:

```sh
ployz recovery rotate --connect ssh://root@203.0.113.10
```

Give it a server that runs your services, not one marked **Needs access** or showing **Sealed values are locked**.
It prints a new code, and the backup in Ployz Cloud opens only with that code from then on. Run
it in a terminal: with no terminal to show the code, it refuses and changes nothing. Only an
owner or admin can rotate the code.

Rotate the code too if you lose it or think someone else has seen it. You need a running
server to do that.

## Recover with a passkey

Your passkeys can hold the key too. Once a server holds it and trusts your passkey,
**Security → Passkeys and devices** shows **Add recovery copy** on that passkey. Click it and
answer two passkey prompts. If your authenticator can't hold a copy, the dashboard says so.
Each passkey and computer that holds a copy is tagged **Recovery**.
[Starting over](#start-fresh) removes the old key's recovery copies from Ployz Cloud.

When a server waits in **Needs recovery**, **Sealed values are locked** on the **Servers** page
shows **Recover** to an owner or admin whose passkey holds a copy. Click it and answer the
passkey prompt. The server takes the key back, as with `ployz recover`.
If you suspect Ployz Cloud has been breached, recover with `ployz recover` on your computer instead.
The dashboard sends the key to the server Ployz Cloud names; your computer reaches the server itself.

## Recover from your computer

A computer signed in with `ployz login` holds a copy of the key too. The first command that
reaches your servers through Ployz Cloud after a server holds the key makes the copy, once for
each key, without asking. The copy opens only with this computer's device key, in
`~/.config/ployz/device.key`. Signing in again or `ployz logout` drops the copy, and the next
command makes a new one.

When you forget every server and add one again with `ployz server add ssh://root@HOST` from that
computer, it recovers the key at once and prints "Recovered your Sealing Key." There's no code to
type. When you add it with a line run on the server (`--command` or an install code), it can't:
run `ployz recover --connect` as below.
`ployz recover` on that computer also uses the copy before it asks for the code.

## Recover from your backup bucket

A [backup bucket](../services/backups.md) keeps its own copy of the key, locked with your
recovery code, so you can get the key back without Ployz Cloud. You need the code and the bucket's
access key. When the bucket's region isn't `auto`, pass `--bucket-region` to `ployz server add`,
`ployz recover` and `ployz backup adopt`.

Use the same release line that wrote the bucket. A 0.4 recovery code and
bucket work together on 0.4. The private 0.5 preview can't use them to start
a cluster or restore a volume.

In the preview, starting a cluster for recovery requires a direct,
full-access connection to the first server. Use SSH as shown below or run the
command on that server. A connection through Ployz Cloud can't start recovery.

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
your old code as well. It works only when Ployz Cloud knows your servers' key, so it
can't rotate the code of a cluster that runs without Ployz Cloud.

## When sealed values are locked

After you [forget every server](manage-servers.md#forget-servers-you-deleted) and add one again,
the new server doesn't have the key yet. Adding it says "This Server waits for your Sealing
Key." and names the `ployz recover --connect` line, the server's page says **Sealed values are locked**,
`ployz deploy` says the server "is waiting for the cluster's key" and names the
`ployz recover --connect` line for it, and
`ployz set --secret` says "Your server needs the Sealing Key back before it can take sealed
values." Owners and admins also see **Sealed values are locked** on the **Servers** page.

1. On that server, run `sudo ployz recover`, or from your computer
   `ployz recover --connect ssh://root@203.0.113.10`. A computer that holds a
   [copy](#recover-from-your-computer) recovers right away and skips the next step. If you added
   the server back with an install code, it doesn't trust that computer yet: run
   `ployz device approve --this-device --connect ssh://root@203.0.113.10` first, as
   `ployz recover` tells you.
2. Type your recovery code when it asks. The prompt doesn't show what you type, and it takes one
   line: a paste of more than one line is refused and nothing is kept, so paste the code alone.
   Ctrl-C, or Ctrl-D on an empty line, cancels. A script can pipe the code in with
   `--code-stdin` instead.
3. Deploy again.

Once it has the key back, you can add new sealed values too, even with only that server.
Ployz Cloud sees the recovered key a few seconds after `ployz recover` finishes. Until then,
`ployz set --secret` still refuses and says "If you just ran ployz recover, try again in a few
seconds."

Servers you add after that get the key from this one. If the code is wrong, `ployz recover`
says so and changes nothing, so you can try again.

Ployz Cloud reads the recovered key through the first server you added after forgetting the
others, so keep that server until Cloud has seen the key. If it's gone before then (removed,
forgotten, or no longer answering), `ployz set --secret` says "Sealed values need a server."
and the dashboard says "Add a server to set sealed values.", both before and after
`ployz recover`. Adding a server doesn't help. To get going again:

1. On each server that still runs, stop Ployz with `sudo systemctl stop ployz.socket ployz`,
   since Ployz won't forget a server that still answers.
2. [Forget your servers](manage-servers.md#forget-servers-you-deleted).
3. On the server you keep, start Ployz with `sudo systemctl start ployz.socket ployz` and add it
   again: run `ployz server add --command --reset`, then the line it prints at a terminal on the
   server, as in
   [The server is already initialised](../troubleshooting/servers.md#the-server-is-already-initialised).
4. Run `ployz recover` on it, then add the others.

## If you have no recovery code

If you lose every server, check whether you kept a recovery copy on a passkey or computer.
Without a copy or the recovery code, no one can open the values you sealed, Ployz included.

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
2. Stop Ployz on each old server and [forget the servers](manage-servers.md#forget-servers-you-deleted).
   Forgetting a server doesn't stop its containers. Keep old writers stopped before
   putting a replacement database in service.
3. Run the command on your computer. It includes `--abandon-sealing-key` and the
   **public** key to give up. Run the line it prints at the new server's terminal.
   If the server has used its first key, [confirm the device key](add-a-server.md#the-key-on-an-install-line)
   with `sudo ployz key add` at that terminal, then run the line again.
   Save the new recovery code. Using `--reset` alone still asks you to recover the old key.
4. Set the listed values again and make new recovery copies. If the CLI refuses
   to seal because it remembers the old key, [pin the new server’s key](manage-servers.md#pin-your-clusters-key)
   with `ployz device pin --connect ssh://root@203.0.113.10`, using your server's address.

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
  [forget your servers](manage-servers.md#forget-servers-you-deleted) once more and add one
  again. It starts with a new key and a new code, as above. To add the same server again, first
  start Ployz on it with `sudo systemctl start ployz.socket ployz`, then run the line
  `ployz server add --command --reset` prints, as in [The server is already initialised](../troubleshooting/servers.md#the-server-is-already-initialised).
- **You had a code but lost it.** Rotate the code while you still have a server that holds
  the key. If you've lost all your servers, try a passkey or computer recovery copy.
  See [Start fresh](#start-fresh) for what you can do on your release if you have no copy.

Next: [seal a secret](../services/variables.md#seal-a-secret).
