---
title: Upgrade servers
description: Keep Ployz up to date on your servers, by hand or automatically, on Stable or Beta releases.
---

Each server's page shows the Ployz release it runs. Ployz upgrades your servers one at a time while
your apps keep running, and a server whose upgrade fails goes back to the release it ran before.

## Upgrade every server

When a newer release is out on your organization's channel and a server is behind, the top of the
**Servers** page offers **Upgrade to `0.4.6`**. Click it to upgrade every server that's behind, one
at a time in name order. Each server it takes reads **Queued**, the one upgrading reads
**Upgrading**, and the top of the page reads **Upgrading web-2 · 2 of 4**.

Only owners and admins, or [Ployz support](../account/organizations.md#let-ployz-support-in), can
upgrade servers, and only while they're online and not building. One upgrade runs at a time in an
organization.

An upgrade also brings a `ployz` CLI installed on the server up to the server's new release. A
replica whose volume couldn't mount while the upgrade ran starts again once it's over; if one still
won't start, the upgrade reports it as failed and names the `ployz service start` command for each
service still down. After an upgrade from a release that didn't sign deploys,
[deploy each unsigned service once](../deploy/deployments.md#after-a-server-upgrade-deploy-each-unsigned-service-once).

## Upgrade one server

Open the server: its **Ployz** section reads **`0.4.6` is out**. Click **Upgrade**.

## Turn on automatic upgrades

Automatic upgrades are off until you turn them on. Click the **Upgrade settings** icon at the top of
the **Servers** page and turn on **Upgrade automatically**. Ployz starts upgrading at once, then
checks every hour. Turn it off to go back to upgrading by hand.

Automatic upgrades wait until a release has been out for 3 days. To take a release sooner, upgrade
by hand. A server that's offline or building upgrades at a later check; an offline one reads
**Upgrades to `0.4.6` when it's back** on its page.

## Choose Stable or Beta releases

In **Upgrade settings**, set **Releases** to **Stable**, the default, or **Beta**, which gets fixes
early as prereleases like `0.4.7-beta.1`. It applies to every upgrade, automatic or by hand, and the
**Servers** page then offers the newest release on that channel. From the CLI, use
`ployz server upgrade-policy show` and `ployz server upgrade-policy set`.

Switching back to Stable never downgrades a server. A server on a beta ahead of Stable reads as
current and waits until Stable catches up.

## When an upgrade fails

**Upgrade failed** means a server's upgrade didn't install and went back to the release before,
stopped partway, or ended where Ployz Cloud couldn't see how, so the server may already run the new
release; `ployz server show` says which. The servers after it wait. On its page, **Show details** has the error to copy, and
**Try again** retries. Automatic upgrades skip that release until a newer one is out or an upgrade
of it succeeds.

A server that was busy with another install, went offline or couldn't be reached when its turn came
reads **Didn't upgrade**, and its page says why. Nothing changed on it, and the other servers carry
on.

Each of these puts one notification per server in your [Inbox](../account/notifications.md), and a
later upgrade that succeeds clears it. An upgrade that failed, went back or stopped reporting for 20
minutes also emails every member, except those who set **Failed upgrades** to **None**.

## Upgrade from the CLI

`ployz server upgrade --all` does what **Upgrade to** does. `ployz server upgrade stable web-1
web-2` upgrades the servers you name, in that order, and stops at the first one that fails.
Signed in, Ployz Cloud runs the upgrade along your organization's channel, so naming the other
channel fails with `channel_mismatch`. A server that's offline, building or already upgrading is
skipped and named, and the command exits 3. Ctrl-C stops the command, not the upgrade:
`ployz server show web-1` says how it ended.

Only SSH, the server itself or an [approved device](devices-and-keys.md#approve-a-device) can name
an exact version, on the same release line as the CLI and the server:

```sh
ployz server upgrade 0.4.3 web-1 --connect ssh://root@203.0.113.10
```

A version older than the server runs is a downgrade, and Ployz asks first. In a script, or with
`--json`, it refuses unless you pass `--allow-downgrade`. A newer Ployz Cloud or CLI may need
something the older release lacks.

## When Ployz Cloud can't reach a server

When Ployz Cloud and the CLI can't reach a server through the others, for example because its
release is too old for them, upgrade it over SSH with the newest CLI:

```sh
curl -fsSL https://ployz.sh | sh
ployz server upgrade stable web-1 --connect ssh://root@203.0.113.10
```

With no SSH from your computer, for example with only your provider's console, run this on the
server. It replaces Ployz and leaves Docker, packages and storage as they are:

```sh
sudo ployzd install --version stable --software-only
```

If the upgrade fails, the server goes back to the release it ran before and keeps running; run it
again. Once one server runs the new release, upgrade the rest from the **Servers** page.

A server on 0.3 upgrades to 0.4 the same way, with `ployz server upgrade stable web-1`. Run it with a
0.4 CLI: an older CLI upgrades the server but leaves ports 80 and 443 closed, so your apps stop
answering. To open them again, run `ployz ingress use public --connect ssh://root@203.0.113.10` with
a 0.4 CLI.

## New release lines

Upgrades stay on your servers' release line, such as `0.4.x`, since each 0.x line can break what
came before. When a new line is published, the top of the **Servers** page links **Ployz 0.5 is
out** to its release notes. Nothing installs the new line for you.

> [!WARNING]
> The private 0.5 preview needs fresh servers. Its installer refuses a 0.4 installation, 0.4 and
> 0.5 servers can't join the same cluster, and there's no migration. Keep existing servers and their
> data on 0.4. The preview also refuses a storage pool left on a disk by 0.4 or earlier.

Use the preview CLI with preview servers: an older CLI can install a 0.4 release over a preview
server and stop it. If that happens, leave the server's data and storage as they are. Check the
signed 0.5 release archive against its checksums, then run
`sudo ./ployzd install --version <0.5 version>` from it, with the exact version.

## Servers on different versions

Ployz Cloud and the CLI keep working with servers on older 0.4 releases; the 0.5 preview accepts
only 0.5 servers. When a server's release can't
do something, the feature names the server to upgrade: logs read **Upgrade web-2 to see its logs**,
a volume move or resize names the servers it needs, and a deploy through Ployz Cloud stops before it
runs anything with `Deploys need a newer Ployz on web-1. Upgrade it, then deploy again.` In the
CLI, the command says `Server web-2 needs a newer Ployz.` with what it can't do. Upgrade that
server, then try again.

### After upgrading from 0.4.0-beta.5 or earlier

On the 0.4 line, servers that once ran 0.4.0-beta.5 or earlier keep a firewall fence, build
containers, a build cache and unnamed images that Ployz no longer removes. The fence can block
traffic between containers. Once the server runs the new release, run this as root on it. It
removes only what Ployz made, and it's safe to run again.

<details>
<summary>Cleanup script</summary>

```sh
rm -f /etc/systemd/system/ployz-fence.service /etc/systemd/system/docker.service.d/ployz-fence.conf
systemctl daemon-reload
while iptables -w -D DOCKER-USER -o ployz -j PLOYZ-FENCE 2>/dev/null; do :; done
while iptables -w -D DOCKER-USER -i ployz -o ployz-wg -j PLOYZ-FENCE 2>/dev/null; do :; done
for chain in $(iptables -w -S | awk '$1 == "-N" && $2 ~ /^PLOYZ-(FENCE|PREVIEW|PV-)/ {print $2}'); do
  iptables -w -F "$chain" || true
done
for chain in $(iptables -w -S | awk '$1 == "-N" && $2 ~ /^PLOYZ-(FENCE|PREVIEW|PV-)/ {print $2}'); do
  iptables -w -X "$chain" || true
done
while ip6tables -w -D DOCKER-USER -i ployz -o ployz -j DROP 2>/dev/null; do :; done
rm -f /var/lib/ployz/fence.rules
for builder in $(docker buildx ls --format '{{.Name}}' 2>/dev/null | grep -E '^ployz-free-[0-9]+(-[0-9]+)?$'); do
  docker buildx rm --keep-daemon --keep-state "$builder" 2>/dev/null || true
done
for name in $(docker ps -a --format '{{.Names}}' | grep -E '^(buildx_buildkit_ployz-free-[0-9]+(-[0-9]+)?0|ployz-free-[0-9]+(-[0-9]+)?-(railpack|prepare|assemble))$'); do
  if docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$name" | grep -q '^PLOYZ_BUILD_OWNER='; then
    docker stop --time 20 "$name" >/dev/null 2>&1
    docker rm --force "$name" || true
  fi
done
docker volume ls -q --filter label=ployz.build.owner | grep -E '^buildx_buildkit_ployz-free-[0-9]+(-[0-9]+)?0_state$' | xargs -r docker volume rm || true
docker image prune --force --filter label=ployz.build.free=true || true
```

</details>

## Good to know

- **Releases are signed.** A server checks a release's signature before it installs it, and refuses
  one Ployz didn't sign or that claims a different version.
- **Upgrade your CLI too.** A CLI older than the server can't deploy through it; see
  [The CLI says it's older than the server](../troubleshooting/servers.md#the-cli-says-its-older-than-the-server).
- **An older web server can stay.** An upgrade doesn't always replace the web server Ployz runs on
  each server, and one an earlier release made can hang a request for about 15 minutes when a server
  running one of your replicas powers off. See
  [This app didn't respond](../troubleshooting/app-not-reachable.md#this-app-didnt-respond).
