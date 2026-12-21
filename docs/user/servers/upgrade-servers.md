---
title: Upgrade servers
description: Keep Ployz up to date on your servers with ployz server upgrade.
---

Each server's page shows the Ployz release it runs. You upgrade servers from the CLI, one at a time
while your apps keep running, and a server whose upgrade fails goes back to the release it ran
before. Nothing upgrades your servers for you, and Ployz Cloud has no upgrade button.

## Upgrade your servers

```sh
ployz server upgrade stable web-1 web-2
```

This upgrades the servers you name, in that order, to the newest stable release on their line, and
stops at the first one that fails. To get prereleases like `0.4.7-beta.1`, name `beta`. Ctrl-C stops
the command, not the upgrade: `ployz server show web-1` says how it ended.

An upgrade also brings a `ployz` CLI installed on the server up to the server's new release. A
replica whose volume couldn't mount while the upgrade ran starts again once it's over; if one still
won't start, the upgrade reports it as failed and names the `ployz service start` command for each
service still down.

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
again. Once one server runs the new release, upgrade the rest with `ployz server upgrade`.

A server on 0.3 upgrades to 0.4 the same way, with `ployz server upgrade stable web-1`. Run it with a
0.4 CLI: an older CLI upgrades the server but leaves ports 80 and 443 closed, so your apps stop
answering. To open them again, run `ployz ingress use public --connect ssh://root@203.0.113.10` with
a 0.4 CLI.

## New release lines

Upgrades stay on your servers' release line, such as `0.4.x`, since each 0.x line can break what
came before. Nothing installs a new line for you.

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
- **Keep your CLI on your servers' line.** Others can't talk to them; see
  [Use the server's release line](../troubleshooting/servers.md#the-cli-says-to-use-a-cli-from-the-servers-release-line).
- **An older web server can stay.** An upgrade doesn't always replace the web server Ployz runs on
  each server, and one an earlier release made can hang a request for about 15 minutes when a server
  running one of your replicas powers off. See
  [This app didn't respond](../troubleshooting/app-not-reachable.md#this-app-didnt-respond).
